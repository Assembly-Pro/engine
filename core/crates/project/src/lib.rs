//! The Assembly Pro Engine document model.
//!
//! A [`Project`] owns a tree of bins and a flat map of [`ProjectItem`]s (media clips, sequences,
//! synthetic items). A [`Sequence`] has video and audio [`Track`]s holding [`TrackItem`]s (clip
//! instances) and [`Transition`]s. Everything is plain serde data; the engine wraps the project in an
//! `Arc` and edits copy-on-write, so undo snapshots and background readers are free.
//!
//! Time: timeline positions are sequence ticks; `source_in` is media time.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable))]

pub mod caption;
pub mod caption_look;
pub mod caption_words;
pub mod effect;
pub mod essential;
pub mod find;
pub mod graphic;
pub mod graphic_design;
pub mod gtemplate;
pub mod keyframe;
pub mod mask;
pub mod mixer;
pub mod multicam;
pub mod renamed;
pub mod review_plan;
pub mod revision;
pub mod safe_zone;
pub mod scene3d;
mod scene3d_controls;
pub mod scene_alt;
pub mod timeline_stack;
pub mod transcript;
pub mod vtransition;

use std::collections::BTreeMap;

use assembly_geom::Vec2;
use assembly_media::{Generator, MediaInfo};
use assembly_time::{FrameRate, TICKS_PER_SECOND, Tick, TimeRange};
use serde::{Deserialize, Serialize};

pub use caption::{
    Caption, CaptionAlign, CaptionAnchor, CaptionFormat, CaptionReserve, CaptionStyle, CaptionStyleOverride, CaptionTrack, Markup, plain_text, styled_text,
};
pub use caption_look::{
    CaptionAnimation, CaptionBoxMode, CaptionCase, CaptionGlow, CaptionGradient, CaptionGrouping, CaptionMotion, CaptionMotionKind, CaptionMotionSlot,
    CaptionMotionUnit, CaptionWordBox, CaptionWordStyle, WordState, merge_look,
};
pub use caption_words::CaptionWord;
pub use effect::{EffectDef, EffectInstance, EffectKind, ParamDef, ParamKind, effect_defs, find_effect};
pub use essential::{AudioType, SoundCleanup};
pub use find::{FindOp, FindQuery, FindRow, SearchBin};
pub use graphic_design::{CharStyle, GraphicMeta, LayerExtra, Pin, PinTarget, Roll, RollMode, SourceGraphic, StyleRun};
pub use keyframe::{Interpolation, Keyframe, Param, ParamValue};
pub use mask::{Mask, MaskMode, MaskPath, MaskVertex, TrackMethod};
pub use mixer::{AutomationMode, InputMap, MixerStrip, TrackSend};
pub use multicam::{Camera, MergedClip, MulticamAudio, MulticamSel, MulticamSource};
pub use review_plan::{PlanItem, PlanKind, PlanOption, ReviewPlan, ReviewRule, RoundChange, RuleReach};
pub use revision::{
    Attachment, AttachmentKind, Board, FlagState, Mark, NoteSource, NoteStatus, NoteTarget, Proposal, Reach, Reply, ReviewFlag, RevisionNote, Shape,
};
pub use scene_alt::{OptionCaptions, OptionTrack, SceneAlternatives, SceneOption};
pub use scene3d::{REMOVED_EDITABLE_3D, SCENE3D_MAX_FRAMES, SCENE3D_VERSION, Scene3d, SceneControl, SceneSource, migrate_v1_to_v2 as migrate_scene3d_v1_to_v2};
pub use timeline_stack::{StackMember, TimelineStack};
pub use transcript::{Speaker, Transcript, Word};

macro_rules! id_type {
    ($name:ident) => {
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
        #[serde(transparent)]
        pub struct $name(pub u64);
    };
}
id_type!(ItemId);
id_type!(BinId);
id_type!(TrackId);
id_type!(ClipId);
id_type!(TransitionId);
id_type!(MarkerId);

/// industry-standard label colours (names from the Label menu; values are our own).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum Label {
    Violet,
    Iris,
    Caribbean,
    Lavender,
    Cerulean,
    Forest,
    Rose,
    Mango,
    Purple,
    Blue,
    Teal,
    Magenta,
    Tan,
    Green,
    Brown,
    Yellow,
}

impl Label {
    pub const ALL: [Label; 16] = [
        Label::Violet,
        Label::Iris,
        Label::Caribbean,
        Label::Lavender,
        Label::Cerulean,
        Label::Forest,
        Label::Rose,
        Label::Mango,
        Label::Purple,
        Label::Blue,
        Label::Teal,
        Label::Magenta,
        Label::Tan,
        Label::Green,
        Label::Brown,
        Label::Yellow,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Label::Violet => "Violet",
            Label::Iris => "Iris",
            Label::Caribbean => "Caribbean",
            Label::Lavender => "Lavender",
            Label::Cerulean => "Cerulean",
            Label::Forest => "Forest",
            Label::Rose => "Rose",
            Label::Mango => "Mango",
            Label::Purple => "Purple",
            Label::Blue => "Blue",
            Label::Teal => "Teal",
            Label::Magenta => "Magenta",
            Label::Tan => "Tan",
            Label::Green => "Green",
            Label::Brown => "Brown",
            Label::Yellow => "Yellow",
        }
    }
    /// Label colours (the reference editor 26 Spectrum defaults, measured; see plan/premiere/02-ui-ux.md §1.5).
    pub fn rgb(self) -> [u8; 3] {
        match self {
            Label::Violet => [0x38, 0x0e, 0xa7],
            Label::Iris => [0x1d, 0x4a, 0x64],
            Label::Caribbean => [0x35, 0x54, 0x18],
            Label::Lavender => [0x6b, 0x1c, 0x82],
            Label::Cerulean => [0x23, 0x53, 0x5a],
            Label::Forest => [0x40, 0x4a, 0x11],
            Label::Rose => [0x80, 0x18, 0x36],
            Label::Mango => [0x80, 0x3f, 0x17],
            Label::Purple => [0x59, 0x0d, 0xb0],
            Label::Blue => [0x19, 0x2d, 0x94],
            Label::Teal => [0x1f, 0x4d, 0x45],
            Label::Magenta => [0x79, 0x1c, 0x56],
            Label::Tan => [0x6c, 0x5b, 0x47],
            Label::Green => [0x29, 0x5c, 0x2d],
            Label::Brown => [0x58, 0x3d, 0x14],
            Label::Yellow => [0x6e, 0x66, 0x28],
        }
    }
    /// Marker colours (Markers panel chips).
    pub fn marker_rgb(self) -> [u8; 3] {
        match self {
            Label::Rose | Label::Magenta => [0xc1, 0x3c, 0x3d],
            Label::Purple | Label::Violet | Label::Lavender => [0xa9, 0x8c, 0xaf],
            Label::Mango | Label::Brown | Label::Tan => [0xda, 0x76, 0x39],
            Label::Yellow => [0xc9, 0xa3, 0x44],
            Label::Blue | Label::Iris | Label::Cerulean => [0x56, 0x8b, 0xf4],
            Label::Teal | Label::Caribbean => [0x72, 0xf0, 0xd7],
            _ => [0x75, 0x85, 0x42],
        }
    }
    pub fn from_name(s: &str) -> Option<Label> {
        Self::ALL.iter().copied().find(|l| l.name().eq_ignore_ascii_case(s))
    }
}

/// Where an item's pixels/samples come from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum MediaRef {
    /// A file on disk (native) or a named blob (web).
    File { path: String },
    /// A synthetic generator (Bars and Tone, Color Matte, demo footage…).
    Generator(Generator),
}

/// Overrides applied when interpreting footage (Modify ▸ Interpret Footage).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Interpretation {
    pub frame_rate: Option<FrameRate>,
    pub par: Option<(u32, u32)>,
    pub ignore_alpha: bool,
    pub invert_alpha: bool,
    /// Color Management ▸ override the colour space detected from the file's metadata.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_space: Option<assembly_color::ColorSpace>,
    /// Modify ▸ Audio Channels: how the source channels map to the audio clips made when the item
    /// is edited into a sequence. None = one stereo clip of the first two channels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_channels: Option<AudioChannelMap>,
    /// Audio Gain applied to the item in the Project panel (dB): audio clips edited from it later
    /// start with this clip gain. Existing clips keep theirs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_gain_db: Option<f64>,
    /// Interlaced footage shows deinterlaced in progressive sequences (the first field kept, the
    /// other interpolated). Set when media is added to a project (from 2026-11-18); media in older
    /// projects keep showing their woven fields as they always did.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deinterlace: bool,
}

impl Interpretation {
    /// What media added to a project takes from its file: a non-square pixel aspect (DVD 16:9 is
    /// 32:27) and deinterlacing for interlaced footage. Only for new media: clips already in a
    /// project were placed (Motion anchors, scale) on the square, woven picture, and keep it.
    pub fn adopt_file(&mut self, info: &assembly_media::MediaInfo) {
        let Some(v) = info.video.as_ref() else { return };
        if self.par.is_none() && v.par.0 > 0 && v.par.1 > 0 && v.par.0 != v.par.1 {
            self.par = Some(v.par);
        }
        self.deinterlace = v.field_order().is_some();
    }
}

/// Modify ▸ Audio Channels: the clip channel format and, per audio clip, the source channels it
/// plays (0-based). A mono clip has one channel (played on both sides); a stereo clip two.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct AudioChannelMap {
    pub format: AudioChannels,
    pub clips: Vec<Vec<u16>>,
}

impl AudioChannelMap {
    /// The default mapping of a source with `channels` channels in `format`: mono = one clip per
    /// channel, stereo = channel pairs, 5.1 / adaptive = one clip with every channel.
    pub fn for_format(format: AudioChannels, channels: u16) -> Self {
        let n = channels.max(1);
        let clips = match format {
            AudioChannels::Mono => (0..n).map(|c| vec![c]).collect(),
            AudioChannels::Stereo => (0..n).step_by(2).map(|c| if c + 1 < n { vec![c, c + 1] } else { vec![c] }).collect(),
            AudioChannels::Surround51 | AudioChannels::Adaptive => vec![(0..n).collect()],
        };
        Self { format, clips }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct MediaClip {
    pub media: MediaRef,
    pub info: MediaInfo,
    pub interpret: Interpretation,
    /// Source in/out marks (media time).
    pub mark_in: Option<Tick>,
    pub mark_out: Option<Tick>,
    pub markers: Vec<Marker>,
    /// Made offline on purpose (Make Offline / Offline All): renders the offline slate even if
    /// the file exists. Files that are merely missing are detected at run time instead (the
    /// engine's media pool), so a project whose media comes back needs no change.
    pub offline: bool,
    /// Proxy media, if attached.
    pub proxy: Option<MediaRef>,
    /// Size and content fingerprint of the file when it was imported (or last linked); relinking
    /// checks a candidate against it. None for generators and projects from older builds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<MediaIdentity>,
}

/// What a media file looked like when it was linked: its size plus a fast content fingerprint
/// (a 64-bit hash of the size, the first MiB and the last MiB). Cheap to compute on any file and
/// enough to tell a moved original from a different file with the same name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct MediaIdentity {
    pub size: u64,
    /// Hex-encoded in JSON (`"9f3c…"`), so the value survives JavaScript readers.
    #[serde(with = "hex_u64")]
    #[cfg_attr(feature = "schema", schemars(with = "String"))]
    pub fingerprint: u64,
}

mod hex_u64 {
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(v: &u64, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&format!("{v:016x}"))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
        let s = String::deserialize(d)?;
        u64::from_str_radix(&s, 16).map_err(serde::de::Error::custom)
    }
}

impl MediaClip {
    pub fn frame_rate(&self) -> FrameRate {
        self.interpret.frame_rate.unwrap_or_else(|| self.info.frame_rate())
    }
    /// Media duration on the interpreted clock (see [`MediaClip::conform`]).
    pub fn duration(&self) -> Tick {
        match self.conform() {
            Some((n, d)) => scale_tick(self.info.duration, d, n),
            None => self.info.duration,
        }
    }
    /// Frame size as displayed: the width stretched by Interpret Footage ▸ Pixel Aspect Ratio
    /// (`par` = pixel width / height; square when unset). Media added to a project take the
    /// file's pixel aspect there ([`Interpretation::adopt_file`]).
    pub fn display_size(&self) -> Option<(u32, u32)> {
        let v = self.info.video.as_ref()?;
        Some(match self.interpret.par.filter(|(n, d)| *n > 0 && *d > 0 && n != d) {
            Some((n, d)) => (((v.width as u64 * n as u64 + d as u64 / 2) / d as u64).clamp(1, 65_536) as u32, v.height),
            None => (v.width, v.height),
        })
    }
    /// Interpret Footage ▸ Assume this frame rate: file time per media time as `(num, den)`, when
    /// the footage is interpreted at a rate other than its own (not for stills). Media time —
    /// clip In/Out, track items' source in, durations — is then on the interpreted clock (frame n
    /// at n / interpreted rate); file time = media time × num / den.
    pub fn conform(&self) -> Option<(i64, i64)> {
        let r = self.interpret.frame_rate?;
        let f = self.info.video.as_ref()?.frame_rate;
        if matches!(self.info.kind, assembly_media::MediaKind::Still) || r.num <= 0 || r.den <= 0 || f.num <= 0 || f.den <= 0 {
            return None;
        }
        let (n, d) = (r.num.checked_mul(f.den)?, r.den.checked_mul(f.num)?);
        (n != d).then_some((n, d))
    }
}

/// `t × num / den` in exact integer maths (saturating; `den` ≤ 0 counts as 1).
pub fn scale_tick(t: Tick, num: i64, den: i64) -> Tick {
    Tick((t.0 as i128 * num as i128 / den.max(1) as i128).clamp(i64::MIN as i128, i64::MAX as i128) as i64)
}

/// A sequence shared between undo snapshots: cloning a project (every edit's undo step) copies a
/// pointer, and a sequence is copied only when an edit changes it (`DerefMut` is
/// [`Arc::make_mut`](std::sync::Arc::make_mut)). Saved exactly like the sequence itself.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SharedSequence(std::sync::Arc<Sequence>);

/// The same object is equal without comparing it field by field (an edit's "did anything
/// change" check stays cheap on projects with many long sequences).
impl PartialEq for SharedSequence {
    fn eq(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0) || *self.0 == *other.0
    }
}

/// The format schema sees the sequence itself (the sharing is in memory only).
#[cfg(feature = "schema")]
impl schemars::JsonSchema for SharedSequence {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        <Sequence as schemars::JsonSchema>::schema_name()
    }
    fn schema_id() -> std::borrow::Cow<'static, str> {
        <Sequence as schemars::JsonSchema>::schema_id()
    }
    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        <Sequence as schemars::JsonSchema>::json_schema(generator)
    }
}

impl SharedSequence {
    pub fn new(s: Sequence) -> Self {
        Self(std::sync::Arc::new(s))
    }
}

impl SharedSequence {
    /// The same sequence object (not only equal): an edit that left it alone still shares it.
    pub fn is_same(&self, other: &SharedSequence) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0)
    }
}

impl From<Sequence> for SharedSequence {
    fn from(s: Sequence) -> Self {
        Self::new(s)
    }
}

impl std::ops::Deref for SharedSequence {
    type Target = Sequence;
    fn deref(&self) -> &Sequence {
        &self.0
    }
}

impl std::ops::DerefMut for SharedSequence {
    fn deref_mut(&mut self) -> &mut Sequence {
        std::sync::Arc::make_mut(&mut self.0)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[allow(clippy::large_enum_variant)]
pub enum ItemKind {
    Media(MediaClip),
    Sequence(SharedSequence),
    /// A subclip: a media item restricted to a range.
    Subclip {
        parent: ItemId,
        range: TimeRange,
        /// Make Subclip ▸ Restrict Trims To Subclip Boundaries: clips of the subclip can't be
        /// trimmed past its end (otherwise the parent's media is the limit).
        #[serde(default)]
        restrict_trims: bool,
    },
    AdjustmentLayer {
        width: u32,
        height: u32,
        rate: FrameRate,
        duration: Tick,
    },
    /// The source of graphic clips: a transparent canvas of the sequence frame size. The clip's
    /// text and shape layers are effect instances on the track item (see [`graphic`]). Not shown
    /// in the Project panel; unlimited duration.
    Graphic {
        width: u32,
        height: u32,
        rate: FrameRate,
    },
    /// A 3D scene clip: a Three.js script rendered by the scene helper (see [`scene3d`]).
    Scene3d(Box<Scene3d>),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ProjectItem {
    pub id: ItemId,
    pub name: String,
    pub label: Label,
    pub kind: ItemKind,
    /// Free-form metadata (Description, Scene, Shot, Log Note…).
    #[serde(default)]
    pub metadata: BTreeMap<String, String>,
    /// Import time counter (for "Date Created"/sorting), not wall clock.
    #[serde(default)]
    pub created: u64,
    /// Split In/Out points set in the Source monitor (Markers ▸ Mark Split); they override the
    /// item's In/Out for one channel (J- and L-cuts).
    #[serde(default, skip_serializing_if = "SplitMarks::is_empty")]
    pub split: SplitMarks,
    /// Master clip effects (Effect Controls ▸ Source tab): standard video effects applied to
    /// every use of this media, ahead of each clip's own effects.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<EffectInstance>,
}

impl ProjectItem {
    pub fn as_media(&self) -> Option<&MediaClip> {
        match &self.kind {
            ItemKind::Media(m) => Some(m),
            _ => None,
        }
    }
    pub fn as_media_mut(&mut self) -> Option<&mut MediaClip> {
        match &mut self.kind {
            ItemKind::Media(m) => Some(m),
            _ => None,
        }
    }
    pub fn as_sequence(&self) -> Option<&Sequence> {
        match &self.kind {
            ItemKind::Sequence(s) => Some(s),
            _ => None,
        }
    }
    pub fn as_sequence_mut(&mut self) -> Option<&mut Sequence> {
        match &mut self.kind {
            ItemKind::Sequence(s) => Some(s),
            _ => None,
        }
    }
    pub fn has_video(&self) -> bool {
        match &self.kind {
            ItemKind::Media(m) => m.info.has_video(),
            ItemKind::Sequence(_) | ItemKind::AdjustmentLayer { .. } | ItemKind::Graphic { .. } | ItemKind::Scene3d(_) => true,
            ItemKind::Subclip { .. } => true,
        }
    }
    pub fn has_audio(&self) -> bool {
        match &self.kind {
            ItemKind::Media(m) => m.info.has_audio(),
            ItemKind::Sequence(s) => !s.audio_tracks.is_empty(),
            _ => false,
        }
    }
    pub fn duration(&self) -> Tick {
        match &self.kind {
            ItemKind::Media(m) => m.duration(),
            ItemKind::Sequence(s) => s.duration(),
            ItemKind::Subclip { range, .. } => range.duration,
            ItemKind::AdjustmentLayer { duration, .. } => *duration,
            ItemKind::Graphic { .. } => Tick(3600 * TICKS_PER_SECOND),
            ItemKind::Scene3d(s) => s.duration(),
        }
    }
    pub fn frame_rate(&self) -> FrameRate {
        match &self.kind {
            ItemKind::Media(m) => m.frame_rate(),
            ItemKind::Sequence(s) => s.settings.frame_rate,
            ItemKind::AdjustmentLayer { rate, .. } | ItemKind::Graphic { rate, .. } => *rate,
            ItemKind::Scene3d(s) => s.rate,
            ItemKind::Subclip { .. } => FrameRate::default(),
        }
    }
    /// Human-readable media type for the Project panel "Media Type" column.
    pub fn type_label(&self) -> &'static str {
        match &self.kind {
            ItemKind::Media(m) => match m.info.kind {
                assembly_media::MediaKind::Movie => "Movie",
                assembly_media::MediaKind::AudioOnly => "Audio",
                assembly_media::MediaKind::Still => "Still Image",
                assembly_media::MediaKind::ImageSequence => "Image Sequence",
                assembly_media::MediaKind::Synthetic => "Synthetic",
            },
            ItemKind::Sequence(s) if s.multicam.is_some() => "Multi-Camera Source Sequence",
            ItemKind::Sequence(s) if s.merged.is_some() => "Merged Clip",
            ItemKind::Sequence(_) => "Sequence",
            ItemKind::Subclip { .. } => "Subclip",
            ItemKind::AdjustmentLayer { .. } => "Adjustment Layer",
            ItemKind::Graphic { .. } => "Graphic",
            ItemKind::Scene3d(_) => "3D Scene",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum BinEntry {
    Item(ItemId),
    Bin(Bin),
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Bin {
    pub id: BinId,
    pub name: String,
    pub children: Vec<BinEntry>,
}

impl Bin {
    pub fn find_bin_mut(&mut self, id: BinId) -> Option<&mut Bin> {
        if self.id == id {
            return Some(self);
        }
        for c in &mut self.children {
            if let BinEntry::Bin(b) = c
                && let Some(f) = b.find_bin_mut(id)
            {
                return Some(f);
            }
        }
        None
    }
    pub fn find_bin(&self, id: BinId) -> Option<&Bin> {
        if self.id == id {
            return Some(self);
        }
        self.children.iter().find_map(|c| if let BinEntry::Bin(b) = c { b.find_bin(id) } else { None })
    }
    /// Detach a sub-bin anywhere in the tree (never this bin itself).
    pub fn remove_bin(&mut self, id: BinId) -> Option<Bin> {
        if let Some(i) = self.children.iter().position(|c| matches!(c, BinEntry::Bin(b) if b.id == id)) {
            return match self.children.remove(i) {
                BinEntry::Bin(b) => Some(b),
                BinEntry::Item(_) => None,
            };
        }
        self.children.iter_mut().find_map(|c| if let BinEntry::Bin(b) = c { b.remove_bin(id) } else { None })
    }
    /// Remove an item anywhere in the tree.
    pub fn remove_item(&mut self, id: ItemId) -> bool {
        let before = self.children.len();
        self.children.retain(|c| !matches!(c, BinEntry::Item(i) if *i == id));
        if self.children.len() != before {
            return true;
        }
        self.children.iter_mut().any(|c| if let BinEntry::Bin(b) = c { b.remove_item(id) } else { false })
    }
    /// All items in this bin and sub-bins.
    pub fn all_items(&self, out: &mut Vec<ItemId>) {
        for c in &self.children {
            match c {
                BinEntry::Item(i) => out.push(*i),
                BinEntry::Bin(b) => b.all_items(out),
            }
        }
    }
    /// The bin containing an item.
    pub fn parent_of(&self, id: ItemId) -> Option<BinId> {
        for c in &self.children {
            match c {
                BinEntry::Item(i) if *i == id => return Some(self.id),
                BinEntry::Bin(b) => {
                    if let Some(p) = b.parent_of(id) {
                        return Some(p);
                    }
                }
                _ => {}
            }
        }
        None
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum MarkerKind {
    #[default]
    Comment,
    Chapter,
    Segmentation,
    WebLink,
    /// Markers ▸ Add Flash Cue Marker… (a cue point for interactive / Flash-style playback; kept
    /// for interchange). Schema v11.
    FlashCue,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Marker {
    pub id: MarkerId,
    pub start: Tick,
    pub duration: Tick,
    pub name: String,
    pub comment: String,
    pub kind: MarkerKind,
    pub color: Label,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum TrackKind {
    #[default]
    Video,
    Audio,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum AudioChannels {
    Mono,
    #[default]
    Stereo,
    Surround51,
    Adaptive,
}

fn tick_is_zero(t: &Tick) -> bool {
    *t == Tick::ZERO
}

/// A clip instance on a track.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct TrackItem {
    pub id: ClipId,
    pub item: ItemId,
    pub name: String,
    pub label: Label,
    /// Timeline position (sequence ticks).
    pub start: Tick,
    /// Duration on the timeline.
    pub duration: Tick,
    /// Media time of the first frame shown.
    pub source_in: Tick,
    /// Playback speed (1.0 = 100%). Negative = reverse.
    pub speed: f64,
    #[serde(default)]
    pub reverse: bool,
    /// Speed/Duration ▸ Maintain Audio Pitch: a speed-changed clip's audio keeps its pitch.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub maintain_pitch: bool,
    pub enabled: bool,
    /// Linked partner items (video ↔ audio of the same source).
    #[serde(default)]
    pub link: Option<u64>,
    #[serde(default)]
    pub group: Option<u64>,
    pub effects: Vec<EffectInstance>,
    #[serde(default)]
    pub markers: Vec<Marker>,
    /// Clip gain in dB (Audio Gain dialog), separate from the Volume effect.
    #[serde(default)]
    pub gain_db: f64,
    /// Frame hold: media time frozen (Frame Hold Options).
    #[serde(default)]
    pub frame_hold: Option<Tick>,
    /// Scale to frame size (Set to Frame Size / Scale to Frame Size).
    #[serde(default)]
    pub scale_to_frame: bool,
    /// Sound cleanup audio type and settings (audio clips).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub essential: Option<SoundCleanup>,
    /// Multi-camera clip (a nested multi-camera source sequence): enabled flag and angle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub multicam: Option<MulticamSel>,
    /// Video Options ▸ Time Interpolation: how frames are made when the clip's speed is changed.
    #[serde(default, skip_serializing_if = "TimeInterpolation::is_default")]
    pub time_interpolation: TimeInterpolation,
    /// Frame Hold Options ▸ Hold Filters: effects are evaluated at the held frame's time instead
    /// of animating through the hold.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hold_filters: bool,
    /// Time Remapping: linear clip time the speed integral had already reached at this item's
    /// start, minus that start (non-zero on the right piece of a razored remapped clip, so both
    /// pieces keep showing the frames the uncut clip showed).
    #[serde(default, skip_serializing_if = "tick_is_zero")]
    pub remap_carry: Tick,
    /// Video Options ▸ Field Options… (stored; Assembly Pro Engine renders progressive frames).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field_options: Option<FieldOptions>,
    /// Audio clips: the source channels this clip plays (0-based; one = mono on both sides, two =
    /// left/right). Empty = the first two channels (mono sources on both sides).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub source_channels: Vec<u16>,
    /// Graphic clips: roll / crawl, responsive time and the template the graphic came from
    /// ([`GraphicMeta`]). Schema v12.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graphic: Option<Box<GraphicMeta>>,
}

/// Time interpolation for speed-changed clips (Clip ▸ Video Options ▸ Time Interpolation).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum TimeInterpolation {
    /// Show the nearest earlier source frame (repeats or drops frames).
    #[default]
    FrameSampling,
    /// Cross-fade the two source frames around the exact media time.
    FrameBlending,
    /// Motion-compensated in-between frames. Rendered as frame blending for now.
    OpticalFlow,
}

impl TimeInterpolation {
    pub const ALL: [TimeInterpolation; 3] = [TimeInterpolation::FrameSampling, TimeInterpolation::FrameBlending, TimeInterpolation::OpticalFlow];
    pub fn is_default(&self) -> bool {
        *self == TimeInterpolation::FrameSampling
    }
    pub fn name(self) -> &'static str {
        match self {
            TimeInterpolation::FrameSampling => "frameSampling",
            TimeInterpolation::FrameBlending => "frameBlending",
            TimeInterpolation::OpticalFlow => "opticalFlow",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            TimeInterpolation::FrameSampling => "Frame Sampling",
            TimeInterpolation::FrameBlending => "Frame Blending",
            TimeInterpolation::OpticalFlow => "Optical Flow",
        }
    }
    pub fn from_name(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.name().eq_ignore_ascii_case(s) || t.label().eq_ignore_ascii_case(s))
    }
}

/// Field Options… (stored with the clip).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct FieldOptions {
    pub reverse_field_dominance: bool,
    pub processing: FieldProcessing,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum FieldProcessing {
    #[default]
    None,
    AlwaysDeinterlace,
    FlickerRemoval,
}

impl TrackItem {
    pub fn end(&self) -> Tick {
        self.start + self.duration
    }
    pub fn range(&self) -> TimeRange {
        TimeRange::new(self.start, self.duration)
    }
    /// Media time displayed at timeline time `t` (ignores time remapping keyframes).
    pub fn source_time_at(&self, t: Tick) -> Tick {
        if let Some(h) = self.frame_hold {
            return h;
        }
        self.moving_source_time_at(t)
    }
    /// Media time at which effects and intrinsic attributes are evaluated at timeline time `t`: a
    /// frame hold freezes them only with Hold Filters on; otherwise they animate through the hold.
    pub fn effect_time_at(&self, t: Tick) -> Tick {
        match self.frame_hold {
            Some(h) if self.hold_filters => h,
            Some(_) => self.moving_source_time_at(t),
            None => self.source_time_at(t),
        }
    }
    /// Media time at timeline time `t` ignoring any frame hold.
    pub fn moving_source_time_at(&self, t: Tick) -> Tick {
        let rel = t - self.start;
        let scaled = Tick((rel.0 as f64 * self.speed.abs()).round() as i64);
        if self.reverse {
            self.source_in + Tick((self.duration.0 as f64 * self.speed.abs()).round() as i64) - scaled - Tick(1)
        } else {
            self.source_in + scaled
        }
    }
    /// Media time of the frame shown at timeline time `t`: [`TrackItem::source_time_at`] plus
    /// Time Remapping. Speed keyframes sit at the clip's linear media time (where Effect
    /// Controls keys them), so they never move with the remap; the shown time integrates the
    /// speed from the clip start (negative speed plays backwards). Effects and other parameters
    /// keep using `source_time_at` / `effect_time_at`, as in the reference editor (keyframes stay put).
    pub fn frame_time_at(&self, t: Tick) -> Tick {
        let base = self.source_time_at(t);
        if self.active_remap().is_none() {
            return base;
        }
        let shown = self.moving_source_time_at(self.start + self.remap_offset((t - self.start).max(Tick::ZERO)));
        shown.max(Tick::ZERO)
    }
    /// The Speed parameter when Time Remapping changes anything (on, not 100 % flat, no frame hold).
    pub fn active_remap(&self) -> Option<&Param> {
        let s = self.speed.abs();
        let r = self.effect("time_remap").filter(|e| e.enabled).and_then(|e| e.param("speed"))?;
        let flat = !r.is_animated() && (r.f64_at(self.source_in) - 100.0).abs() < 1e-9;
        (self.frame_hold.is_none() && s.is_finite() && s >= 1e-9 && !flat).then_some(r)
    }
    /// Remap speed (1 = 100 %) at `u` ticks of linear clip time.
    fn remap_rate(&self, r: &Param, u: f64) -> f64 {
        r.f64_at(self.moving_source_time_at(self.start + Tick(u.round() as i64))) / 100.0
    }
    /// Linear clip time the Time Remapping speed integral has reached after `rel` of the clip
    /// (`rel` itself without an active remap); [`TrackItem::frame_time_at`] shows that media.
    pub fn remap_offset(&self, rel: Tick) -> Tick {
        let Some(r) = self.active_remap() else { return rel };
        let acc = self.remap_integral(r, rel.0.max(0) as f64);
        Tick((self.remap_carry.0 as f64 + acc).round() as i64)
    }
    /// The remap speed integrated over linear clip time 0..`rel` (negative `rel`: before the
    /// clip start, counted negative).
    fn remap_integral(&self, r: &Param, rel: f64) -> f64 {
        let s = self.speed.abs();
        let (lo, hi) = if rel < 0.0 { (rel, 0.0) } else { (0.0, rel) };
        // keyframe media time -> timeline offset (inverse of `moving_source_time_at`)
        let span = self.duration.0 as f64 * s;
        let to_rel = |k: Tick| if self.reverse { (self.source_in.0 as f64 + span - 1.0 - k.0 as f64) / s } else { (k.0 - self.source_in.0) as f64 / s };
        let mut cuts: Vec<f64> = r.keyframes.iter().map(|k| to_rel(k.time)).filter(|u| *u > lo && *u < hi).collect();
        cuts.push(lo);
        cuts.push(hi);
        cuts.sort_by(f64::total_cmp);
        // ponytail: 8-point midpoint rule per keyframe segment: exact for Linear and Hold, close for
        // Bezier; per-frame cost grows with the keyframe count, fine for hand-made ramps
        let mut acc = 0.0;
        for w in cuts.windows(2) {
            let (a, b) = (w[0], w[1]);
            let h = (b - a) / 8.0;
            acc += (0..8).map(|i| self.remap_rate(r, a + h * (i as f64 + 0.5)) * h).sum::<f64>();
        }
        if rel < 0.0 { -acc } else { acc }
    }
    /// [`TrackItem::remap_carry`] for the right piece when this item is cut `cut` after its start.
    pub fn remap_carry_after(&self, cut: Tick) -> Tick {
        if self.active_remap().is_some() { self.remap_offset(cut) - cut } else { self.remap_carry }
    }
    /// [`TrackItem::remap_carry`] once the head moves by `d` (positive = trimmed in, negative =
    /// extended) while the rest of the clip keeps its media (trims, rolls, slides): every frame
    /// still on the timeline shows what it showed before. Call before changing the item.
    pub fn remap_carry_after_head(&self, d: Tick) -> Tick {
        let Some(r) = self.active_remap() else { return self.remap_carry };
        Tick((self.remap_carry.0 as f64 + self.remap_integral(r, d.0 as f64)).round() as i64 - d.0)
    }
    /// The clip length whose remap integral reaches `want` (the reference editor: speeding up shortens the
    /// clip, slowing down lengthens it, so it still shows the same media), at most `cap`.
    pub fn remap_duration_for(&self, want: Tick, cap: Tick) -> Tick {
        let Some(r) = self.active_remap() else { return want.min(cap) };
        // ponytail: forward steps of cap/20000 (at least 1 tick); a frame is ~10000x finer than needed
        let step = (cap.0 / 20_000).max(1);
        let (want, mut acc, mut u) = ((want - self.remap_carry).0 as f64, 0.0, 0i64);
        while u < cap.0 {
            let h = step.min(cap.0 - u);
            let v = self.remap_rate(r, u as f64 + h as f64 / 2.0);
            if v > 0.0 && acc + v * h as f64 >= want {
                return Tick(u + ((want - acc) / v).round() as i64).min(cap);
            }
            acc += v * h as f64;
            u += h;
        }
        cap
    }
    /// Media time consumed by the item (the source out point).
    pub fn source_out(&self) -> Tick {
        self.source_in + Tick((self.duration.0 as f64 * self.speed.abs()).round() as i64)
    }
    pub fn effect(&self, id: &str) -> Option<&EffectInstance> {
        self.effects.iter().find(|e| e.effect == id)
    }
    pub fn effect_mut(&mut self, id: &str) -> Option<&mut EffectInstance> {
        self.effects.iter_mut().find(|e| e.effect == id)
    }
    /// Standard (non-intrinsic) effects applied, for the fx badge.
    /// The Opacity effect has masks (the layer is cut out before Motion).
    pub fn has_opacity_masks(&self) -> bool {
        self.effect("opacity").is_some_and(|e| e.enabled && e.masks.iter().any(|m| m.mode != mask::MaskMode::None))
    }
    pub fn has_standard_effects(&self) -> bool {
        self.effects.iter().any(|e| e.def().is_some_and(|d| !d.intrinsic) && !graphic::is_layer(e))
    }
    /// The graphic layers (text / shape) of a graphic clip, in paint order (first = back).
    pub fn graphic_layers(&self) -> impl Iterator<Item = &EffectInstance> {
        self.effects.iter().filter(|e| graphic::is_layer(e))
    }
    pub fn has_modified_intrinsics(&self) -> bool {
        self.effects.iter().any(|e| {
            e.def().is_some_and(|d| d.intrinsic)
                && (e.is_animated()
                    || !e.masks.is_empty()
                    || e.def().is_some_and(|d| d.params.iter().any(|p| e.params.get(p.id).is_some_and(|v| !param_eq_default(&v.value, &p.default)))))
        })
    }
}

fn param_eq_default(v: &ParamValue, d: &ParamValue) -> bool {
    match (v, d) {
        (ParamValue::Vec2(_), ParamValue::Vec2(dd)) if dd.x.is_nan() => true,
        _ => v == d,
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum TransitionAlign {
    #[default]
    CenterAtCut,
    StartAtCut,
    EndAtCut,
    /// Dragged off-centre in the timeline: the transition keeps its own start (relative to the
    /// cut it follows), so `start()` falls back to centring and callers keep the stored start.
    CustomStart,
}

impl TransitionAlign {
    /// Timeline start of a transition of `dur` placed at `cut` with this alignment.
    pub fn start(self, cut: Tick, dur: Tick) -> Tick {
        match self {
            Self::CenterAtCut | Self::CustomStart => cut - dur.mul_ratio(1, 2),
            Self::StartAtCut => cut,
            Self::EndAtCut => cut - dur,
        }
    }
    /// Command / UI spelling: `center`, `start`, `end` (or the reference editor's menu labels).
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "center" | "centre" | "center at cut" | "centeratcut" => Some(Self::CenterAtCut),
            "start" | "start at cut" | "startatcut" => Some(Self::StartAtCut),
            "end" | "end at cut" | "endatcut" => Some(Self::EndAtCut),
            _ => None,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::CenterAtCut => "Center at Cut",
            Self::StartAtCut => "Start at Cut",
            Self::EndAtCut => "End at Cut",
            Self::CustomStart => "Custom Start",
        }
    }
}

/// A transition on a track. `at` is the cut point (or clip edge for single-sided transitions).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Transition {
    pub id: TransitionId,
    pub effect: EffectInstance,
    /// Timeline range covered by the transition.
    pub start: Tick,
    pub duration: Tick,
    /// Outgoing clip (left) and incoming clip (right); one may be None (fade from/to nothing).
    pub from: Option<ClipId>,
    pub to: Option<ClipId>,
    pub align: TransitionAlign,
    #[serde(default)]
    pub reverse: bool,
}

impl Transition {
    pub fn end(&self) -> Tick {
        self.start + self.duration
    }
    pub fn range(&self) -> TimeRange {
        TimeRange::new(self.start, self.duration)
    }
    /// Progress 0..1 at timeline `t`: linear from the Start to the End slider (video transitions;
    /// 0 % and 100 % without them).
    pub fn progress(&self, t: Tick) -> f64 {
        let pct = |id: &str, d: f64| match self.effect.params.get(id).map(|p| &p.value) {
            Some(ParamValue::Float(f)) if f.is_finite() => (f / 100.0).clamp(0.0, 1.0),
            _ => d,
        };
        let (a, b) = (pct(vtransition::START_PERCENT, 0.0), pct(vtransition::END_PERCENT, 1.0));
        if self.duration.0 <= 0 {
            return b;
        }
        a + (b - a) * (((t - self.start).0 as f64) / self.duration.0 as f64).clamp(0.0, 1.0)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Track {
    pub id: TrackId,
    pub kind: TrackKind,
    pub name: String,
    pub items: Vec<TrackItem>,
    pub transitions: Vec<Transition>,
    pub locked: bool,
    pub sync_lock: bool,
    /// Video: eye (output) toggle. Audio: not muted.
    pub enabled: bool,
    pub muted: bool,
    pub solo: bool,
    /// Audio track channel format.
    pub channels: AudioChannels,
    /// Audio track volume (dB) and pan (-100..100) for the Track Mixer.
    pub volume_db: f64,
    pub pan: f64,
    /// Track-level audio effects (mixer inserts, slots 1–5; `EffectInstance::post_fader` picks the side).
    #[serde(default)]
    pub effects: Vec<EffectInstance>,
    /// Audio Track Mixer state: automation mode and lanes, sends, output, record arm.
    #[serde(default)]
    pub mixer: MixerStrip,
}

impl Track {
    pub fn new(id: TrackId, kind: TrackKind, name: String) -> Self {
        Self {
            id,
            kind,
            name,
            items: Vec::new(),
            transitions: Vec::new(),
            locked: false,
            sync_lock: true,
            enabled: true,
            muted: false,
            solo: false,
            channels: AudioChannels::Stereo,
            volume_db: 0.0,
            pan: 0.0,
            effects: Vec::new(),
            mixer: MixerStrip::default(),
        }
    }
    pub fn end(&self) -> Tick {
        self.items.iter().map(|i| i.end()).max().unwrap_or(Tick::ZERO)
    }
    /// Item covering time `t`.
    pub fn item_at(&self, t: Tick) -> Option<&TrackItem> {
        // items are sorted by start
        let idx = self.items.partition_point(|i| i.start <= t);
        idx.checked_sub(1).map(|i| &self.items[i]).filter(|i| t < i.end())
    }
    pub fn item(&self, id: ClipId) -> Option<&TrackItem> {
        self.items.iter().find(|i| i.id == id)
    }
    pub fn item_mut(&mut self, id: ClipId) -> Option<&mut TrackItem> {
        self.items.iter_mut().find(|i| i.id == id)
    }
    pub fn sort(&mut self) {
        self.items.sort_by_key(|i| i.start);
        self.transitions.sort_by_key(|t| t.start);
    }
    /// Invariant check: items do not overlap.
    pub fn check(&self) -> Result<(), String> {
        for w in self.items.windows(2) {
            if w[0].end() > w[1].start {
                return Err(format!("{}: items {:?} and {:?} overlap", self.name, w[0].id, w[1].id));
            }
        }
        for i in &self.items {
            if i.duration.0 <= 0 {
                return Err(format!("{}: item {:?} has non-positive duration", self.name, i.id));
            }
        }
        Ok(())
    }
}

/// Sequence field order: No Fields (Progressive Scan), Upper Field First, Lower Field First.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum FieldOrder {
    #[default]
    Progressive,
    UpperFirst,
    LowerFirst,
}

impl FieldOrder {
    pub fn name(self) -> &'static str {
        match self {
            FieldOrder::Progressive => "progressive",
            FieldOrder::UpperFirst => "upper",
            FieldOrder::LowerFirst => "lower",
        }
    }
    pub fn from_name(s: &str) -> Option<Self> {
        [FieldOrder::Progressive, FieldOrder::UpperFirst, FieldOrder::LowerFirst].into_iter().find(|f| f.name() == s)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct SequenceSettings {
    pub width: u32,
    pub height: u32,
    pub frame_rate: FrameRate,
    pub par: (u32, u32),
    pub sample_rate: u32,
    pub drop_frame: bool,
    /// Editing mode / preset name shown in the settings dialog.
    pub preset: String,
    pub audio_master: AudioChannels,
    /// Preview file codec name.
    pub preview_codec: String,
    pub max_bit_depth: bool,
    pub max_render_quality: bool,
    /// Sequence Settings ▸ Composite in Linear Color (EXP-057): Normal-mode layers, opacity and
    /// transitions mix in linear light (on, the default) or on display-encoded values (off, the
    /// look of older editors). SDR Rec. 709 sequences only.
    #[serde(default = "composite_linear_default")]
    pub composite_linear: bool,
    /// Float SDR effects (CLR-076, the reference editor's 32-bit pipeline): effects and colour grade keep values
    /// above white (super-whites) for the next effect instead of clipping them at 1; only the
    /// display clips. New sequences get it; sequences saved before it existed load
    /// without it (missing = off), so old projects keep their clipped look exactly.
    #[serde(default)]
    pub unclamped_sdr: bool,
    /// Sequence Settings ▸ Fields (stored; the renderer is progressive).
    #[serde(default)]
    pub fields: FieldOrder,
    /// Working colour space (display label; [`SequenceSettings::color`] is authoritative).
    pub working_space: String,
    /// Colour pipeline: working space (Rec. 709 / Rec. 2100 PQ / HLG), wide-gamut compositing,
    /// Auto Tone Map Media.
    #[serde(default = "default_color_pipeline")]
    pub color: assembly_color::ColorPipeline,
    /// Sequence Settings ▸ Display Format, per sequence (the reference editor). None = the project's Video
    /// Display Format (sequences from before it was per sequence).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_display: Option<assembly_time::TimeDisplay>,
}

fn composite_linear_default() -> bool {
    true
}

fn default_color_pipeline() -> assembly_color::ColorPipeline {
    assembly_color::ColorPipeline::REC709
}

impl Default for SequenceSettings {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
            frame_rate: FrameRate::FPS_23_976,
            par: (1, 1),
            sample_rate: 48_000,
            drop_frame: false,
            preset: "HD 1080p 23.976".into(),
            audio_master: AudioChannels::Stereo,
            preview_codec: "ProRes 422".into(),
            max_bit_depth: false,
            max_render_quality: false,
            composite_linear: true,
            unclamped_sdr: true,
            fields: FieldOrder::Progressive,
            working_space: "Rec. 709".into(),
            color: assembly_color::ColorPipeline::REC709,
            video_display: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Sequence {
    /// Organizational stacks reference clips in place; they never change rendering.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stacks: Vec<TimelineStack>,
    pub settings: SequenceSettings,
    pub video_tracks: Vec<Track>,
    pub audio_tracks: Vec<Track>,
    pub markers: Vec<Marker>,
    pub mark_in: Option<Tick>,
    pub mark_out: Option<Tick>,
    /// Work area bar (optional; the reference editor hides it by default now).
    pub work_area: Option<TimeRange>,
    /// Timecode of the first frame (frames), "Start Time" in Sequence settings.
    pub start_timecode: i64,
    /// Master audio volume (dB).
    #[serde(default)]
    pub master_volume_db: f64,
    /// Mix track inserts (`EffectInstance::post_fader` picks the side).
    #[serde(default)]
    pub master_effects: Vec<EffectInstance>,
    /// Mix track automation (`volume` lane) and mode.
    #[serde(default)]
    pub master_mixer: MixerStrip,
    /// Audio submix tracks (no clips); tracks and sends route into them, they route to the Mix
    /// or to a submix after them.
    #[serde(default)]
    pub submix_tracks: Vec<Track>,
    /// Caption tracks (drawn above the video tracks; first = top). Older files have none (serde default).
    #[serde(default)]
    pub caption_tracks: Vec<CaptionTrack>,
    /// Set on multi-camera source sequences (cameras, audio mode).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub multicam: Option<MulticamSource>,
    /// Set on merged clips (the merged video and audio items).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merged: Option<MergedClip>,
    /// Split In/Out points (Markers ▸ Mark Split): per-channel overrides of `mark_in`/`mark_out`.
    #[serde(default, skip_serializing_if = "SplitMarks::is_empty")]
    pub split: SplitMarks,
    /// Revision notes drawn on the preview (`revision.rs`). Older files have none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<RevisionNote>,
    /// What the AI checked before review (`revision.rs` `ReviewFlag`). Older files have none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flags: Vec<ReviewFlag>,
    /// The plan for the next round, one per review round (`review_plan.rs`). Older files have none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plans: Vec<ReviewPlan>,
    /// What the review round that made this version changed (`review_plan.rs` `RoundChange`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<RoundChange>,
    /// Scene alternatives: stretches carrying options A/B/… (`scene_alt.rs`). Older files have none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub alternatives: Vec<SceneAlternatives>,
}

/// Split edit points: separate video and audio In/Out points (Markers ▸ Mark Split). `None` means
/// the channel uses the ordinary In/Out point.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(default, rename_all = "camelCase")]
pub struct SplitMarks {
    pub video_in: Option<Tick>,
    pub video_out: Option<Tick>,
    pub audio_in: Option<Tick>,
    pub audio_out: Option<Tick>,
}

impl SplitMarks {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
    /// The video In point given the ordinary In point.
    pub fn video_in_or(&self, mark_in: Option<Tick>) -> Option<Tick> {
        self.video_in.or(mark_in)
    }
    pub fn video_out_or(&self, mark_out: Option<Tick>) -> Option<Tick> {
        self.video_out.or(mark_out)
    }
    pub fn audio_in_or(&self, mark_in: Option<Tick>) -> Option<Tick> {
        self.audio_in.or(mark_in)
    }
    pub fn audio_out_or(&self, mark_out: Option<Tick>) -> Option<Tick> {
        self.audio_out.or(mark_out)
    }
}

impl Sequence {
    pub fn duration(&self) -> Tick {
        let media = self.video_tracks.iter().chain(&self.audio_tracks).map(Track::end).max().unwrap_or(Tick::ZERO);
        media.max(self.caption_tracks.iter().map(CaptionTrack::end).max().unwrap_or(Tick::ZERO))
    }
    pub fn caption_track(&self, id: TrackId) -> Option<&CaptionTrack> {
        self.caption_tracks.iter().find(|t| t.id == id)
    }
    pub fn caption_track_mut(&mut self, id: TrackId) -> Option<&mut CaptionTrack> {
        self.caption_tracks.iter_mut().find(|t| t.id == id)
    }
    /// Find a caption anywhere: (caption track id, caption).
    pub fn find_caption(&self, id: ClipId) -> Option<(TrackId, &Caption)> {
        self.caption_tracks.iter().find_map(|t| t.caption(id).map(|c| (t.id, c)))
    }
    pub fn tracks(&self, kind: TrackKind) -> &Vec<Track> {
        match kind {
            TrackKind::Video => &self.video_tracks,
            TrackKind::Audio => &self.audio_tracks,
        }
    }
    pub fn tracks_mut(&mut self, kind: TrackKind) -> &mut Vec<Track> {
        match kind {
            TrackKind::Video => &mut self.video_tracks,
            TrackKind::Audio => &mut self.audio_tracks,
        }
    }
    pub fn all_tracks(&self) -> impl Iterator<Item = &Track> {
        self.video_tracks.iter().chain(self.audio_tracks.iter())
    }
    pub fn all_tracks_mut(&mut self) -> impl Iterator<Item = &mut Track> {
        self.video_tracks.iter_mut().chain(self.audio_tracks.iter_mut())
    }
    pub fn track(&self, id: TrackId) -> Option<&Track> {
        self.all_tracks().find(|t| t.id == id)
    }
    pub fn track_mut(&mut self, id: TrackId) -> Option<&mut Track> {
        self.all_tracks_mut().find(|t| t.id == id)
    }
    /// Find a track item anywhere: (track id, item).
    pub fn find_item(&self, id: ClipId) -> Option<(TrackId, &TrackItem)> {
        self.all_tracks().find_map(|t| t.item(id).map(|i| (t.id, i)))
    }
    pub fn find_item_mut(&mut self, id: ClipId) -> Option<(TrackId, &mut TrackItem)> {
        self.all_tracks_mut().find_map(|t| {
            let tid = t.id;
            t.item_mut(id).map(|i| (tid, i))
        })
    }
    pub fn frame_rate(&self) -> FrameRate {
        self.settings.frame_rate
    }
    /// Sorted, de-duplicated edit points (clip boundaries) on all tracks.
    pub fn edit_points(&self) -> Vec<Tick> {
        let mut v: Vec<Tick> = self.all_tracks().flat_map(|t| t.items.iter().flat_map(|i| [i.start, i.end()])).collect();
        v.sort_unstable();
        v.dedup();
        v
    }
    pub fn check(&self) -> Result<(), String> {
        for t in self.all_tracks() {
            t.check()?;
        }
        for t in &self.caption_tracks {
            t.check()?;
        }
        self.check_stacks()?;
        Ok(())
    }
}

/// Project-level settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ProjectSettings {
    pub renderer: String,
    pub video_display: assembly_time::TimeDisplay,
    pub audio_display_samples: bool,
    /// Kept for file compatibility; the editor uses Settings ▸ Timeline (user preferences) for
    /// still and transition default durations, as the reference editor does.
    pub default_still_duration: Tick,
    pub default_transition_duration_frames: i64,
    pub default_audio_transition_duration: Tick,
    /// Project Settings ▸ Ingest Settings: what happens to media on import.
    #[serde(default)]
    pub ingest: IngestSettings,
    /// Project Settings ▸ General ▸ Action and Title Safe Areas: (horizontal, vertical) percent.
    #[serde(default = "title_safe_default")]
    pub title_safe: (f64, f64),
    #[serde(default = "action_safe_default")]
    pub action_safe: (f64, f64),
    /// Project Settings ▸ General ▸ Capture Format (`DV` or `HDV`; informational, Assembly Pro Engine has no
    /// tape capture). Schema v11.
    #[serde(default = "capture_format_default")]
    pub capture_format: String,
    /// Project Settings ▸ Scratch Disks. Schema v11.
    #[serde(default)]
    pub scratch: ScratchDisks,
}

fn title_safe_default() -> (f64, f64) {
    (20.0, 20.0)
}
fn action_safe_default() -> (f64, f64) {
    (10.0, 10.0)
}
fn capture_format_default() -> String {
    "DV".into()
}

/// Project Settings ▸ Scratch Disks: where generated files go. `None` = Same as Project (next to
/// the project file; the data directory for an unsaved project).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(default, rename_all = "camelCase")]
pub struct ScratchDisks {
    /// Captured and Generated media: proxies (when no ingest destination is set), Extract Audio.
    pub captured: Option<String>,
    /// Video and audio render previews (`<dir>/<project name>`).
    pub video_previews: Option<String>,
    pub audio_previews: Option<String>,
    /// Project Auto Save versions.
    pub auto_save: Option<String>,
}

/// Ingest on import (Project Settings ▸ Ingest Settings).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(default, rename_all = "camelCase")]
pub struct IngestSettings {
    pub enabled: bool,
    pub action: IngestAction,
    /// Destination folder for copies, transcodes and proxies (None = next to the media:
    /// `<media dir>/Proxies` for proxies, `<media dir>/Ingest` for copies and transcodes).
    pub destination: Option<String>,
    /// Proxy / transcode preset id (the engine's `proxies::PRESETS`); empty = the default.
    pub preset: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum IngestAction {
    /// Copy the files to the destination (verified), then use the copies.
    Copy,
    /// Transcode to the preset's format, then use the transcodes.
    Transcode,
    /// Create proxies (in the background) and attach them.
    #[default]
    CreateProxies,
    /// Copy, then create proxies of the copies.
    CopyAndCreateProxies,
}

impl Default for ProjectSettings {
    fn default() -> Self {
        Self {
            renderer: "Assembly Pro Engine GPU Acceleration (wgpu)".into(),
            video_display: assembly_time::TimeDisplay::Timecode,
            audio_display_samples: true,
            default_still_duration: Tick(5 * TICKS_PER_SECOND),
            default_transition_duration_frames: 24,
            default_audio_transition_duration: Tick(TICKS_PER_SECOND),
            ingest: IngestSettings::default(),
            title_safe: title_safe_default(),
            action_safe: action_safe_default(),
            capture_format: capture_format_default(),
            scratch: ScratchDisks::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Project {
    pub name: String,
    pub settings: ProjectSettings,
    pub root: Bin,
    pub items: BTreeMap<ItemId, ProjectItem>,
    /// Monotonic id source for all id types.
    pub next_id: u64,
    /// The project's LUT library (colour grade Input LUT / Creative Look "Browse…"). LUT files are
    /// embedded, so projects render without the original files.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub luts: Vec<ProjectLut>,
    /// Transcripts of media items (Text panel ▸ Transcript), keyed by the media item; word times
    /// are media time. Shared (`Arc`) so undo snapshots don't copy them.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub transcripts: BTreeMap<ItemId, std::sync::Arc<Transcript>>,
    /// Search bins (File ▸ New ▸ Search Bin): saved Find queries listed in the Project panel.
    /// Schema v11.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub search_bins: Vec<SearchBin>,
    /// Source graphics (Graphics and Titles ▸ Upgrade to Source Graphic): shared layers by
    /// project item. Schema v12.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub source_graphics: BTreeMap<ItemId, SourceGraphic>,
    /// Embedded the motion engine compositions. Part of the project snapshot and undo history.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub podcast_graphics: BTreeMap<ItemId, PodcastGraphic>,
    /// Original Assembly Pro episode records, attached to their imported source sequence.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub podcast_episodes: BTreeMap<ItemId, PodcastEpisode>,
    /// Timeline to restore when reopening this project. Schema v17. Read leniently: it is only a
    /// hint, and an October 2026 workflow host wrote it as a string (`"330"`), which made those
    /// projects refuse to open.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "lenient_item_id")]
    #[cfg_attr(feature = "schema", schemars(with = "Option<ItemId>"))]
    pub last_active_sequence: Option<ItemId>,
    /// Stabilizer analyses (FX-038, the reference editor keeps them in the project), keyed by
    /// `assembly_render::vfx::stabilizer_key`: a reopened project stabilizes without analysing
    /// again. Only clips that still carry a Stabilizer keep theirs (bounded by the clips).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub stabilizer: BTreeMap<u64, std::sync::Arc<StabilizerAnalysis>>,
    /// Rules made from repeated review answers (`review_plan.rs` `ReviewRule`): visible settings the plan follows.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub review_rules: Vec<ReviewRule>,
    /// Notes an AI agent leaves for the next session (`project.notes.set`, read back by
    /// `project.summary`): which item is the lower third, where the cuts came from. Plain text.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent_notes: String,
    /// The last `file.exportStills` requests per sequence (a JSON array of their params, one per
    /// output folder), so a later session redoes the same deliverables with `file.exportStills {again: true}`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub agent_stills: BTreeMap<ItemId, String>,
    /// One working example per command an agent ran on this project (command id -> its last
    /// successful `["id", {params}]` line, shortened), for the project note a later session reads first.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub agent_calls: BTreeMap<String, String>,
    /// The last `run` calls that worked on this project (`--save run /abs/fix1.jsonl`, newest last), so the
    /// project note can say how the outputs were made.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agent_runs: Vec<String>,
    /// Clips placed on narration markers (`at` / `until: "marker:<ref>"`), keyed by clip: the
    /// references `timeline.reflow` resolves again after the markers move.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub cue_links: BTreeMap<ClipId, CueLink>,
}

/// Where a clip was placed: marker references as given (`"marker:c3"`, `"marker:s14:end"`), the
/// start offset in seconds, and the end reference (sets the clip's length).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct CueLink {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub offset: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<String>,
}

fn is_zero_f64(x: &f64) -> bool {
    *x == 0.0
}

/// A Stabilizer analysis: the camera's step from each frame to the next (a similarity
/// transform `[a, b, c, d, e, f]` in analysis pixels, `w` × `h`), at `fps`.
/// `Project::last_active_sequence`: a number, a numeric string, or (anything else) no remembered timeline.
fn lenient_item_id<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<ItemId>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Hint {
        Id(u64),
        Text(String),
        Other(serde::de::IgnoredAny),
    }
    Ok(match Option::<Hint>::deserialize(d)? {
        Some(Hint::Id(n)) => Some(ItemId(n)),
        Some(Hint::Text(s)) => s.trim().parse().ok().map(ItemId),
        Some(Hint::Other(_)) | None => None,
    })
}

/// A Stabilizer analysis: the camera's step from each frame to the next (a similarity
/// transform `[a, b, c, d, e, f]` in analysis pixels, `w` × `h`), at `fps`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct StabilizerAnalysis {
    pub w: u32,
    pub h: u32,
    pub fps: f64,
    pub steps: Vec<[f64; 6]>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PodcastEpisode {
    pub package_path: String,
    pub media_path: String,
    /// Verbatim JSON: preserve decisions and unconverted features across save/undo.
    pub documents: BTreeMap<String, std::sync::Arc<str>>,
    pub warnings: Vec<String>,
    /// Native review overrides; original package documents stay immutable.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub cut_review: BTreeMap<String, PodcastCutStatus>,
    /// Present on a derived sequence; never apply source-time cuts to it again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_sequence: Option<ItemId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub applied_cuts: Vec<TimeRange>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<PodcastSource>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub applied_decisions: Vec<String>,
}

/// A source's media time maps to the episode clock by adding `offset`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PodcastSource {
    pub id: String,
    pub item: ItemId,
    pub offset: Tick,
    pub video_track: Option<TrackId>,
    pub audio_track: Option<TrackId>,
    pub sync_method: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum PodcastCutStatus {
    Approved,
    Skipped,
    Pending,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PodcastGraphic {
    pub project: std::sync::Arc<str>,
    pub comp: u64,
    pub title: u64,
    pub subtitle: u64,
}

/// A LUT imported into the project (`lut.import`). Colour grade refers to it as `lib:<id>`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ProjectLut {
    pub id: String,
    pub name: String,
    /// Where it was imported from (informational).
    #[serde(default)]
    pub source_path: Option<String>,
    /// `cube` or `3dl`.
    pub format: String,
    /// The file's text.
    pub text: std::sync::Arc<str>,
}

impl Default for Project {
    fn default() -> Self {
        Self::new("Untitled")
    }
}

impl Project {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.into(),
            settings: ProjectSettings::default(),
            root: Bin { id: BinId(0), name: name.into(), children: Vec::new() },
            items: BTreeMap::new(),
            next_id: 1,
            luts: Vec::new(),
            transcripts: BTreeMap::new(),
            search_bins: Vec::new(),
            source_graphics: BTreeMap::new(),
            podcast_graphics: BTreeMap::new(),
            podcast_episodes: BTreeMap::new(),
            last_active_sequence: None,
            stabilizer: BTreeMap::new(),
            review_rules: Vec::new(),
            agent_notes: String::new(),
            agent_stills: BTreeMap::new(),
            agent_calls: BTreeMap::new(),
            agent_runs: Vec::new(),
            cue_links: BTreeMap::new(),
        }
    }

    pub fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    /// Add an item to a bin (root when None / not found).
    pub fn add_item(&mut self, name: &str, label: Label, mut kind: ItemKind, bin: Option<BinId>) -> ItemId {
        if let ItemKind::Media(m) = &mut kind {
            m.interpret.adopt_file(&m.info);
        }
        let id = ItemId(self.alloc_id());
        let created = id.0;
        self.items.insert(
            id,
            ProjectItem { id, name: name.into(), label, kind, metadata: BTreeMap::new(), created, split: SplitMarks::default(), effects: Vec::new() },
        );
        if let Some(b) = bin.and_then(|b| self.root.find_bin_mut(b)) {
            b.children.push(BinEntry::Item(id));
        } else {
            self.root.children.push(BinEntry::Item(id));
        }
        id
    }

    pub fn add_bin(&mut self, name: &str, parent: Option<BinId>) -> BinId {
        let id = BinId(self.alloc_id());
        let bin = Bin { id, name: name.into(), children: Vec::new() };
        match parent.and_then(|p| self.root.find_bin_mut(p)) {
            Some(p) => p.children.push(BinEntry::Bin(bin)),
            None => self.root.children.push(BinEntry::Bin(bin)),
        }
        id
    }

    /// Move items into a bin (the root when `bin` is None). Returns how many moved; unknown items
    /// are skipped. Fails (returns None) when the bin does not exist.
    pub fn move_to_bin(&mut self, items: &[ItemId], bin: Option<BinId>) -> Option<usize> {
        let target = bin.unwrap_or(self.root.id);
        self.root.find_bin(target)?;
        let mut moved = 0;
        for &id in items {
            if !self.items.contains_key(&id) || !self.root.remove_item(id) {
                continue;
            }
            if let Some(b) = self.root.find_bin_mut(target) {
                b.children.push(BinEntry::Item(id));
                moved += 1;
            }
        }
        Some(moved)
    }

    pub fn item(&self, id: ItemId) -> Option<&ProjectItem> {
        self.items.get(&id)
    }
    pub fn item_mut(&mut self, id: ItemId) -> Option<&mut ProjectItem> {
        self.items.get_mut(&id)
    }
    /// How a sequence's times are shown: its own Display Format, else the project's.
    pub fn video_display(&self, seq: Option<ItemId>) -> assembly_time::TimeDisplay {
        seq.and_then(|q| self.sequence(q)).and_then(|q| q.settings.video_display).unwrap_or(self.settings.video_display)
    }
    pub fn sequence(&self, id: ItemId) -> Option<&Sequence> {
        self.items.get(&id).and_then(ProjectItem::as_sequence)
    }
    pub fn sequence_mut(&mut self, id: ItemId) -> Option<&mut Sequence> {
        self.items.get_mut(&id).and_then(ProjectItem::as_sequence_mut)
    }
    pub fn sequences(&self) -> impl Iterator<Item = &ProjectItem> {
        self.items.values().filter(|i| matches!(i.kind, ItemKind::Sequence(_)))
    }

    /// Create an empty sequence with `v` video and `a` audio tracks.
    pub fn new_sequence(&mut self, name: &str, settings: SequenceSettings, v: usize, a: usize, bin: Option<BinId>) -> ItemId {
        let mut seq = Sequence {
            stacks: Vec::new(),
            settings,
            video_tracks: Vec::new(),
            audio_tracks: Vec::new(),
            markers: Vec::new(),
            mark_in: None,
            mark_out: None,
            work_area: None,
            start_timecode: 0,
            master_volume_db: 0.0,
            master_effects: Vec::new(),
            master_mixer: MixerStrip::default(),
            submix_tracks: Vec::new(),
            caption_tracks: Vec::new(),
            multicam: None,
            merged: None,
            split: SplitMarks::default(),
            notes: Vec::new(),
            flags: Vec::new(),
            plans: Vec::new(),
            changes: Vec::new(),
            alternatives: Vec::new(),
        };
        for i in 0..v {
            let id = TrackId(self.alloc_id());
            seq.video_tracks.push(Track::new(id, TrackKind::Video, format!("Video {}", i + 1)));
        }
        for i in 0..a {
            let id = TrackId(self.alloc_id());
            seq.audio_tracks.push(Track::new(id, TrackKind::Audio, format!("Audio {}", i + 1)));
        }
        self.add_item(name, Label::Forest, ItemKind::Sequence(SharedSequence::new(seq)), bin)
    }

    /// Re-base an item's media time: whatever was at media time `t` is at `t - delta` afterwards
    /// (a relink with Align Timecode, a consolidated file that starts later). Moves the source
    /// in-points, frame holds and keyframes of every track item that shows the item or one of its
    /// subclips, the subclip ranges, and the clip's own marks and markers.
    pub fn shift_media_time(&mut self, item: ItemId, delta: Tick) {
        if delta == Tick::ZERO {
            return;
        }
        let mut users = vec![item];
        for it in self.items.values_mut() {
            if let ItemKind::Subclip { parent, range, .. } = &mut it.kind
                && *parent == item
            {
                range.start -= delta;
                users.push(it.id);
            }
        }
        for it in self.items.values_mut() {
            if let ItemKind::Sequence(seq) = &mut it.kind {
                let seq = &mut **seq;
                for ti in seq
                    .video_tracks
                    .iter_mut()
                    .chain(&mut seq.audio_tracks)
                    .flat_map(|track| &mut track.items)
                    .chain(seq.caption_tracks.iter_mut().flat_map(|track| &mut track.captions).flat_map(|caption| &mut caption.media))
                    .filter(|ti| users.contains(&ti.item))
                {
                    ti.source_in -= delta;
                    if let Some(h) = &mut ti.frame_hold {
                        *h -= delta;
                    }
                    for e in &mut ti.effects {
                        for p in e.params.values_mut() {
                            for k in &mut p.keyframes {
                                k.time -= delta;
                            }
                        }
                    }
                }
            }
        }
        if let Some(m) = self.item_mut(item).and_then(|i| i.as_media_mut()) {
            m.mark_in = m.mark_in.map(|t| t - delta);
            m.mark_out = m.mark_out.map(|t| t - delta);
            m.markers.iter_mut().for_each(|mk| mk.start -= delta);
        }
    }

    /// Re-time an item's media time by `num / den` (Interpret Footage changed its frame rate): the
    /// same file frames stay at the In points of its clips, subclips and marks. Track items keep
    /// their timeline length, cut to the media's new end.
    pub fn rescale_media_time(&mut self, item: ItemId, num: i64, den: i64) {
        if num == den || num <= 0 || den <= 0 {
            return;
        }
        let sc = |t: Tick| scale_tick(t, num, den);
        let end = self.item(item).and_then(|i| i.as_media()).map(MediaClip::duration);
        let mut users = vec![item];
        for it in self.items.values_mut() {
            if let ItemKind::Subclip { parent, range, .. } = &mut it.kind
                && *parent == item
            {
                *range = TimeRange::from_bounds(sc(range.start), sc(range.end()));
                users.push(it.id);
            }
        }
        for it in self.items.values_mut() {
            if let ItemKind::Sequence(seq) = &mut it.kind {
                let seq = &mut **seq;
                for ti in seq.video_tracks.iter_mut().chain(&mut seq.audio_tracks).flat_map(|track| &mut track.items).filter(|ti| users.contains(&ti.item)) {
                    ti.source_in = sc(ti.source_in);
                    if let Some(h) = &mut ti.frame_hold {
                        *h = sc(*h);
                    }
                    for e in &mut ti.effects {
                        for p in e.params.values_mut() {
                            for k in &mut p.keyframes {
                                k.time = sc(k.time);
                            }
                        }
                    }
                    if let Some(end) = end
                        && !ti.reverse
                        && ti.speed.is_finite()
                        && ti.speed > 0.0
                        && ti.source_out() > end
                    {
                        let room = Tick(((end - ti.source_in).0.max(0) as f64 / ti.speed).floor() as i64);
                        ti.duration = ti.duration.min(room).max(Tick(1));
                    }
                }
            }
        }
        if let Some(m) = self.item_mut(item).and_then(|i| i.as_media_mut()) {
            m.mark_in = m.mark_in.map(sc);
            m.mark_out = m.mark_out.map(sc);
            m.markers.iter_mut().for_each(|mk| mk.start = sc(mk.start));
        }
    }

    /// Build a track item for `item` placed at `start` covering `source` range (media time).
    pub fn make_track_item(&mut self, item: ItemId, kind: TrackKind, start: Tick, source: TimeRange, seq_rate: FrameRate) -> Option<TrackItem> {
        let it = self.items.get(&item)?;
        let name = it.name.clone();
        let label = it.label;
        let mut effects = match kind {
            TrackKind::Video => effect::intrinsic_video(),
            TrackKind::Audio => effect::intrinsic_audio(),
        };
        // a source graphic edits in with its shared layers and settings
        let source_graphic = self.source_graphics.get(&item).filter(|_| kind == TrackKind::Video).cloned();
        if let Some(sg) = &source_graphic {
            effects.extend(sg.layers.iter().cloned());
        }
        // a multi-camera source sequence edits in as a multi-camera clip showing its first angle
        let multicam =
            it.as_sequence().and_then(|q| q.multicam.as_ref()).map(|m| MulticamSel { enabled: true, angle: m.first_video_angle().unwrap_or(0) as u32 });
        let gain_db = match (kind, &it.kind) {
            (TrackKind::Audio, ItemKind::Media(m)) => m.interpret.audio_gain_db.filter(|g| g.is_finite()).unwrap_or(0.0),
            _ => 0.0,
        };
        let source_channels = match (kind, &it.kind) {
            (TrackKind::Audio, ItemKind::Media(m)) => m.interpret.audio_channels.as_ref().and_then(|a| a.clips.first().cloned()).unwrap_or_default(),
            _ => Vec::new(),
        };
        // Audio-only sources can have sample-accurate cuts between video frames.
        // Linked video/audio retains the shared frame-rounded duration.
        let audio_only = kind == TrackKind::Audio && !it.has_video();
        let id = ClipId(self.alloc_id());
        let dur =
            if audio_only && source.duration > Tick::ZERO { source.duration } else { seq_rate.snap_nearest(source.duration).max(seq_rate.frame_duration()) };
        Some(TrackItem {
            id,
            item,
            name,
            label,
            start,
            duration: dur,
            source_in: source.start,
            speed: 1.0,
            reverse: false,
            maintain_pitch: false,
            enabled: true,
            link: None,
            group: None,
            effects,
            markers: Vec::new(),
            gain_db,
            frame_hold: None,
            scale_to_frame: false,
            essential: None,
            multicam,
            time_interpolation: TimeInterpolation::default(),
            hold_filters: false,
            remap_carry: Tick::ZERO,
            field_options: None,
            source_channels,
            graphic: source_graphic.and_then(|sg| sg.meta.map(Box::new)),
        })
    }

    /// The bare model as JSON. Project *files* add a schema-versioned envelope; read and write them
    /// with `assembly-format`, not with these.
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }
    pub fn from_json(s: &str) -> Result<Project, String> {
        serde_json::from_str(s).map_err(|e| e.to_string())
    }
}

/// Resolve NaN "auto" point defaults (frame centre / source centre) in an effect instance.
pub fn resolve_auto_points(e: &mut EffectInstance, frame: (u32, u32), source: (u32, u32)) {
    for (k, p) in e.params.iter_mut() {
        if let ParamValue::Vec2(v) = &mut p.value {
            let (w, h) = if k == "anchor" { source } else { frame };
            if let Some((fx, fy)) = effect::auto_point(&e.effect, k) {
                if v.x.is_nan() {
                    v.x = w as f64 * fx;
                }
                if v.y.is_nan() {
                    v.y = h as f64 * fy;
                }
            }
            if v.x.is_nan() {
                v.x = w as f64 / 2.0;
            }
            if v.y.is_nan() {
                v.y = if k == "end" { h as f64 } else { h as f64 / 2.0 };
            }
        }
    }
    let _ = Vec2::ZERO;
}

#[cfg(test)]
mod tests {
    use super::*;
    use assembly_media::{DemoScene, MediaSource};

    /// An undo step (a clone of the project) shares every sequence; an edit copies only the
    /// sequence it changes, and the file is the same as before sequences were shared.
    #[test]
    fn undo_snapshots_share_sequences_an_edit_does_not_change() {
        let mut p = Project::new("p");
        let a = p.new_sequence("A", SequenceSettings::default(), 1, 1, None);
        let b = p.new_sequence("B", SequenceSettings::default(), 1, 1, None);
        let snapshot = p.clone();
        p.sequence_mut(a).unwrap().mark_in = Some(Tick(5));
        let shared = |id| match (&p.item(id).unwrap().kind, &snapshot.item(id).unwrap().kind) {
            (ItemKind::Sequence(x), ItemKind::Sequence(y)) => std::ptr::eq::<Sequence>(&**x, &**y),
            _ => unreachable!(),
        };
        assert!(!shared(a), "the edited sequence is a copy");
        assert!(shared(b), "the untouched sequence is shared with the undo step");
        assert_eq!(snapshot.sequence(a).unwrap().mark_in, None, "the undo step keeps the old value");
        let item = serde_json::to_value(&p.item(b).unwrap().kind).unwrap();
        assert!(item["Sequence"]["video_tracks"].is_array(), "saved as the sequence itself: {item}");
    }

    /// An unresolved "auto" point (NaN) is written as null; reading the file back gives NaN again, not a damaged file.
    #[test]
    fn auto_points_saved_as_null_load_back() {
        let mut e = crate::effect::find_effect("motion").unwrap().instance();
        let json = serde_json::to_string(&e).unwrap();
        assert!(json.contains("null"), "{json}");
        let back: EffectInstance = serde_json::from_str(&json).unwrap();
        let ParamValue::Vec2(v) = back.param("anchor").unwrap().value else { panic!() };
        assert!(v.x.is_nan() && v.y.is_nan());
        resolve_auto_points(&mut e, (1920, 1080), (1280, 720));
        let back: EffectInstance = serde_json::from_str(&serde_json::to_string(&e).unwrap()).unwrap();
        let ParamValue::Vec2(v) = back.param("anchor").unwrap().value else { panic!() };
        assert_eq!((v.x, v.y), (640.0, 360.0));
    }

    /// Media already in a project (saved before 2026-11-18) keep the square, woven picture their
    /// clips were placed on, whatever pixel aspect / field order the file reports; media added
    /// now take the file's pixel aspect and are deinterlaced in progressive sequences.
    #[test]
    fn file_pixel_aspect_and_fields_apply_only_to_media_added_now() {
        let src = assembly_media::generators::GeneratorSource::demo(DemoScene::OceanSunset);
        let mut info = src.info().clone();
        if let Some(v) = info.video.as_mut() {
            (v.width, v.height, v.par) = (720, 480, (32, 27));
            v.pixel_format = "YUV 4:2:0 8-bit, interlaced (lower field first)".into();
        }
        let clip = |interpret| MediaClip {
            media: MediaRef::Generator(src.generator.clone()),
            info: info.clone(),
            interpret,
            mark_in: None,
            mark_out: None,
            markers: vec![],
            offline: false,
            proxy: None,
            identity: None,
        };
        // an older project: the media as saved, loaded back
        let mut old = Project::new("old");
        let id = old.add_item("dvd", Label::Iris, ItemKind::Media(clip(Interpretation::default())), None);
        old.item_mut(id).and_then(|i| i.as_media_mut()).unwrap().interpret = Interpretation::default();
        let old = Project::from_json(&old.to_json()).unwrap();
        let m = old.item(id).and_then(|i| i.as_media()).unwrap();
        assert_eq!((m.display_size(), m.interpret.par, m.interpret.deinterlace), (Some((720, 480)), None, false));
        // imported now
        let mut p = Project::new("new");
        let id = p.add_item("dvd", Label::Iris, ItemKind::Media(clip(Interpretation::default())), None);
        let m = p.item(id).and_then(|i| i.as_media()).unwrap();
        assert_eq!((m.display_size(), m.interpret.par, m.interpret.deinterlace), (Some((853, 480)), Some((32, 27)), true));
        // and that survives saving
        let p = Project::from_json(&p.to_json()).unwrap();
        assert!(p.item(id).and_then(|i| i.as_media()).unwrap().interpret.deinterlace);
        // an explicit Interpret Footage choice is kept
        let mut q = Project::new("q");
        let id = q.add_item("dvd", Label::Iris, ItemKind::Media(clip(Interpretation { par: Some((1, 1)), ..Default::default() })), None);
        assert_eq!(q.item(id).and_then(|i| i.as_media()).unwrap().display_size(), Some((720, 480)));
    }

    fn demo_project() -> (Project, ItemId, ItemId) {
        let mut p = Project::new("Test");
        let src = assembly_media::generators::GeneratorSource::demo(DemoScene::OceanSunset);
        let info = src.info().clone();
        let clip = p.add_item(
            "Ocean_Sunset.mp4",
            Label::Iris,
            ItemKind::Media(MediaClip {
                media: MediaRef::Generator(Generator::Demo(DemoScene::OceanSunset)),
                info,
                interpret: Default::default(),
                mark_in: None,
                mark_out: None,
                markers: vec![],
                offline: false,
                proxy: None,
                identity: None,
            }),
            None,
        );
        let seq = p.new_sequence("Sequence 01", SequenceSettings::default(), 3, 3, None);
        (p, clip, seq)
    }

    #[test]
    fn audio_only_placement_preserves_subframe_duration() {
        let (mut p, clip, _) = demo_project();
        let rate = FrameRate::FPS_30;
        let range = TimeRange::new(Tick::from_seconds_f64(1.475), Tick::from_seconds_f64(2.765));
        let linked = p.make_track_item(clip, TrackKind::Audio, Tick::ZERO, range, rate).unwrap();
        assert_eq!(linked.duration, rate.snap_nearest(range.duration));
        if let ItemKind::Media(m) = &mut p.items.get_mut(&clip).unwrap().kind {
            m.info.video = None;
        }
        let audio = p.make_track_item(clip, TrackKind::Audio, Tick::ZERO, range, rate).unwrap();
        assert_eq!(audio.duration, range.duration);
        assert_eq!(audio.source_in, range.start);
        let short = TimeRange::new(Tick::ZERO, Tick::from_seconds_f64(0.003));
        let audio = p.make_track_item(clip, TrackKind::Audio, Tick::ZERO, short, rate).unwrap();
        assert_eq!(audio.duration, short.duration);
    }

    #[test]
    fn json_roundtrip() {
        let (mut p, clip, seq) = demo_project();
        let rate = p.sequence(seq).unwrap().settings.frame_rate;
        let mut ti = p.make_track_item(clip, TrackKind::Video, Tick::ZERO, TimeRange::new(Tick::ZERO, Tick(5 * TICKS_PER_SECOND)), rate).unwrap();
        for e in &mut ti.effects {
            resolve_auto_points(e, (1920, 1080), (1920, 1080));
        }
        p.sequence_mut(seq).unwrap().video_tracks[0].items.push(ti);
        let s = p.to_json();
        let q = Project::from_json(&s).unwrap();
        assert_eq!(p, q);
        assert!(q.sequence(seq).unwrap().check().is_ok());
    }

    #[test]
    fn item_at_and_source_time() {
        let (mut p, clip, seq) = demo_project();
        let rate = FrameRate::FPS_24;
        let mut a = p.make_track_item(clip, TrackKind::Video, Tick(0), TimeRange::new(Tick(1000), rate.tick_of(48)), rate).unwrap();
        a.speed = 2.0;
        let t = &mut p.sequence_mut(seq).unwrap().video_tracks[0];
        t.items.push(a.clone());
        assert_eq!(t.item_at(rate.tick_of(10)).unwrap().id, a.id);
        assert!(t.item_at(rate.tick_of(48)).is_none());
        assert_eq!(a.source_time_at(rate.tick_of(10)), Tick(1000) + rate.tick_of(20));
    }

    #[test]
    fn time_remapping_ramps_the_shown_frame() {
        let (mut p, clip, _) = demo_project();
        let rate = FrameRate::FPS_24;
        let mut a = p.make_track_item(clip, TrackKind::Video, Tick(0), TimeRange::new(Tick(1000), rate.tick_of(96)), rate).unwrap();
        let f = |a: &TrackItem, frame: i64| a.frame_time_at(rate.tick_of(frame));
        // untouched Time Remapping = linear
        assert_eq!(f(&a, 30), a.source_time_at(rate.tick_of(30)));
        // static 200 % plays twice as fast
        fn speed(a: &mut TrackItem) -> &mut Param {
            a.effect_mut("time_remap").unwrap().params.get_mut("speed").unwrap()
        }
        speed(&mut a).value = ParamValue::Float(200.0);
        assert_eq!(f(&a, 12), Tick(1000) + rate.tick_of(24));
        // a ramp keyed in clip time: 100 % at frame 0 -> 300 % at frame 48 (linear)
        speed(&mut a).value = ParamValue::Float(100.0);
        speed(&mut a).keyframes = vec![
            keyframe::Keyframe::new(Tick(1000), ParamValue::Float(100.0)),
            keyframe::Keyframe::new(Tick(1000) + rate.tick_of(48), ParamValue::Float(300.0)),
        ];
        // average speed over the first 48 frames is 200 % -> 96 frames of media
        let at48 = f(&a, 48) - Tick(1000);
        assert!((at48.0 - rate.tick_of(96).0).abs() < 1000, "{at48:?}");
        // after the last keyframe the speed holds at 300 %
        let at60 = f(&a, 60) - Tick(1000);
        assert!((at60.0 - rate.tick_of(96 + 36).0).abs() < 1000, "{at60:?}");
        // disabled Time Remapping = linear again; negative speed plays backwards (clamped at 0)
        a.effect_mut("time_remap").unwrap().enabled = false;
        assert_eq!(f(&a, 60), a.source_time_at(rate.tick_of(60)));
        a.effect_mut("time_remap").unwrap().enabled = true;
        speed(&mut a).keyframes.clear();
        speed(&mut a).value = ParamValue::Float(-100.0);
        assert_eq!(f(&a, 1), Tick::ZERO.max(Tick(1000) - rate.tick_of(1)));
        // a frame hold wins
        a.frame_hold = Some(Tick(5000));
        assert_eq!(f(&a, 40), Tick(5000));
    }

    #[test]
    fn projects_without_caption_tracks_load() {
        let (p, _, seq) = demo_project();
        let mut v: serde_json::Value = serde_json::from_str(&p.to_json()).unwrap();
        // a v1 file has no `caption_tracks` key
        let items = v["items"].as_object_mut().unwrap();
        for it in items.values_mut() {
            if let Some(s) = it["kind"].get_mut("Sequence") {
                s.as_object_mut().unwrap().remove("caption_tracks");
            }
        }
        let q = Project::from_json(&v.to_string()).unwrap();
        assert!(q.sequence(seq).unwrap().caption_tracks.is_empty());
    }

    #[test]
    fn caption_tracks_roundtrip() {
        let (mut p, _, seq) = demo_project();
        let id = TrackId(p.alloc_id());
        let mut ct = CaptionTrack::new(id, "Subtitle".into(), CaptionFormat::Cea608);
        ct.captions.push(Caption {
            id: ClipId(p.alloc_id()),
            start: Tick(10),
            duration: Tick(TICKS_PER_SECOND),
            text: "Hello\n<i>world</i>".into(),
            speaker: Some("Ann".into()),
            cue_id: Some("1".into()),
            settings: "line:90%".into(),
            media: Vec::new(),
            style: Default::default(),
            words: Vec::new(),
            untimed: false,
        });
        p.sequence_mut(seq).unwrap().caption_tracks.push(ct);
        let q = Project::from_json(&p.to_json()).unwrap();
        assert_eq!(p, q);
        assert_eq!(q.sequence(seq).unwrap().duration(), Tick(10 + TICKS_PER_SECOND));
    }

    #[test]
    fn bins() {
        let mut p = Project::new("x");
        let b = p.add_bin("Footage", None);
        let i = p.add_item("a", Label::Iris, ItemKind::AdjustmentLayer { width: 10, height: 10, rate: FrameRate::FPS_24, duration: Tick(1) }, Some(b));
        assert_eq!(p.root.parent_of(i), Some(b));
        assert!(p.root.remove_item(i));
        assert_eq!(p.root.parent_of(i), None);
    }
}
