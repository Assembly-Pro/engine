//! Caption tracks.
//!
//! The reference editor keeps captions in their own track area above the video tracks. A [`CaptionTrack`] has a
//! format (Subtitle, CEA-608, CEA-708, Teletext), a track style (font, size, colour, background box,
//! position) and a list of [`Caption`] blocks with exact in/out times in sequence ticks. Captions on
//! one track never overlap (like track items); [`CaptionTrack::check`] verifies it.
//!
//! Caption text is kept as written (lines separated by `\n`, inline `<i>`/`<b>`/`<u>` tags and
//! WebVTT cue settings preserved) so files round-trip; renderers strip markup for display.

use assembly_time::{Tick, TimeRange};
use serde::{Deserialize, Serialize};

use crate::{ClipId, TrackId, TrackItem};

/// Caption stream format of a track (the reference editor's "Caption Format" choices).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum CaptionFormat {
    /// Open/sidecar subtitles (SRT, WebVTT).
    #[default]
    Subtitle,
    /// CEA-608 (line 21) closed captions.
    Cea608,
    /// CEA-708 (DTVCC) closed captions.
    Cea708,
    /// EBU Teletext subtitles.
    Teletext,
}

impl CaptionFormat {
    pub const ALL: [CaptionFormat; 4] = [CaptionFormat::Subtitle, CaptionFormat::Cea608, CaptionFormat::Cea708, CaptionFormat::Teletext];
    pub fn label(self) -> &'static str {
        match self {
            CaptionFormat::Subtitle => "Subtitle",
            CaptionFormat::Cea608 => "CEA-608",
            CaptionFormat::Cea708 => "CEA-708",
            CaptionFormat::Teletext => "Teletext",
        }
    }
    pub fn from_name(s: &str) -> Option<CaptionFormat> {
        let n = s.to_ascii_lowercase().replace(['-', ' ', '_'], "");
        Self::ALL.iter().copied().find(|f| f.label().to_ascii_lowercase().replace(['-', ' '], "") == n)
    }
    /// Characters per line limit used when wrapping (608 is fixed at 32 columns).
    pub fn max_columns(self) -> Option<usize> {
        match self {
            CaptionFormat::Cea608 => Some(32),
            CaptionFormat::Teletext => Some(40),
            CaptionFormat::Cea708 => Some(42),
            CaptionFormat::Subtitle => None,
        }
    }
}

/// Horizontal text alignment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum CaptionAlign {
    #[serde(alias = "left")]
    Left,
    #[default]
    #[serde(alias = "center")]
    Center,
    #[serde(alias = "right")]
    Right,
}

/// Vertical placement of the caption block in the frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum CaptionAnchor {
    #[serde(alias = "top")]
    Top,
    #[serde(alias = "middle")]
    Middle,
    #[default]
    #[serde(alias = "bottom")]
    Bottom,
}

/// Track-level caption style (the reference editor's caption track style / Essential Graphics text settings).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(default)]
pub struct CaptionStyle {
    /// Font family name (bundled or installed; drawn SemiBold). Unknown names fall back to Inter.
    pub font: String,
    /// Font size in pixels for a 1080-line frame (scaled with the frame height).
    pub size: f32,
    /// Text colour, sRGB + alpha.
    pub color: [u8; 4],
    /// Draw a background box behind each line.
    pub background: bool,
    /// Background box colour, sRGB + alpha.
    pub background_color: [u8; 4],
    pub align: CaptionAlign,
    pub anchor: CaptionAnchor,
    /// Distance from the anchored frame edge, as a fraction of the frame height.
    pub margin: f32,
    /// Line height as a multiple of the font size.
    pub line_spacing: f32,
    /// Text outline width in pixels at 1080 lines (0 = none).
    pub outline: f32,
    pub outline_color: [u8; 4],
    /// Drop-shadow distance in pixels at 1080 lines, down and to the right (0 = none).
    pub shadow: f32,
    pub shadow_color: [u8; 4],
    /// Frame edges other graphics own (a sidebar, a top banner): captions are laid out in what is left.
    #[serde(skip_serializing_if = "CaptionReserve::is_none")]
    pub reserve: CaptionReserve,
    /// Centre of the caption block as a share of the frame height (0.67 = two-thirds down), in place of
    /// `anchor` and `margin`. A caption's own `anchor` override puts it back on `anchor`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub y: Option<f32>,
    /// Draw the text in capitals (the caption text itself is kept as written, for sidecar files and editing).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub uppercase: bool,
    /// Colour of the `<b>` words (word-by-word highlight captions, `transcript.createCaptions`
    /// `highlight`); None draws them bold in the text colour.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub highlight: Option<[u8; 4]>,
    // ---- the look recipe (spec 097 item 4; see `caption_look` and docs/captions-lanes/look.md) ----
    /// Font weight 100..900 (600 = SemiBold, the classic caption weight).
    #[serde(skip_serializing_if = "crate::caption_look::is_600")]
    pub weight: u16,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub italic: bool,
    /// Drawn case (wins over `uppercase` unless `none`).
    #[serde(skip_serializing_if = "is_default")]
    pub case: crate::CaptionCase,
    /// Extra space after every letter, in em (0.05 = 5 % of the font size).
    #[serde(skip_serializing_if = "crate::caption_look::is_zero")]
    pub letter_spacing: f32,
    /// Gradient text fill over the caption block (wins over `color`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gradient: Option<crate::CaptionGradient>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub glow: Option<crate::CaptionGlow>,
    /// Shadow softness: blur radius in pixels at 1080 lines.
    #[serde(skip_serializing_if = "crate::caption_look::is_zero")]
    pub shadow_blur: f32,
    /// Shadow offset `[x, y]` in pixels at 1080 lines (wins over `shadow`, the distance at 135 degrees).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shadow_offset: Option<[f32; 2]>,
    /// What the background box covers: each line, each word, or the whole caption.
    #[serde(skip_serializing_if = "is_default")]
    pub background_mode: crate::CaptionBoxMode,
    /// Background padding `[x, y]` in em. Unset: line boxes span the line height with 0.3 em at the sides.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background_pad: Option<[f32; 2]>,
    /// Background corner radius as a fraction of the box height (0.5 = pill).
    #[serde(skip_serializing_if = "crate::caption_look::is_zero")]
    pub background_radius: f32,
    /// Words not spoken yet.
    #[serde(skip_serializing_if = "crate::CaptionWordStyle::is_empty")]
    pub upcoming: crate::CaptionWordStyle,
    /// The word being spoken (unset: `highlight`, if any, drawn bold).
    #[serde(skip_serializing_if = "crate::CaptionWordStyle::is_empty")]
    pub active: crate::CaptionWordStyle,
    /// Words already spoken.
    #[serde(skip_serializing_if = "crate::CaptionWordStyle::is_empty")]
    pub spoken: crate::CaptionWordStyle,
    /// Key words (`CaptionWord::key`), over their state.
    #[serde(skip_serializing_if = "crate::CaptionWordStyle::is_empty")]
    pub key: crate::CaptionWordStyle,
    /// Page rules for captions made with this look.
    #[serde(skip_serializing_if = "crate::CaptionGrouping::is_empty")]
    pub group: crate::CaptionGrouping,
    /// Keep the text inside this platform's safe zone (vertical video); unset = the frame.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub platform: Option<crate::safe_zone::SafePlatform>,
    /// Entrance, exit, active-word and key-word animation.
    #[serde(skip_serializing_if = "crate::CaptionAnimation::is_none")]
    pub animation: crate::CaptionAnimation,
    /// The preset (and `:variant`) this look came from, if any.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub preset: String,
}

fn is_default<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}

/// Pixels reserved at each frame edge, at 1080 lines (scaled with the frame height, like `size`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(default)]
pub struct CaptionReserve {
    pub left_px: f32,
    pub right_px: f32,
    pub top_px: f32,
    pub bottom_px: f32,
}

impl CaptionReserve {
    pub fn is_none(&self) -> bool {
        *self == Self::default()
    }
}

impl Default for CaptionStyle {
    fn default() -> Self {
        Self {
            font: "Inter".into(),
            size: 54.0,
            color: [255, 255, 255, 255],
            background: true,
            background_color: [0, 0, 0, 191],
            align: CaptionAlign::Center,
            anchor: CaptionAnchor::Bottom,
            margin: 0.08,
            line_spacing: 1.25,
            outline: 0.0,
            outline_color: [0, 0, 0, 255],
            shadow: 0.0,
            shadow_color: [0, 0, 0, 191],
            reserve: CaptionReserve::default(),
            y: None,
            uppercase: false,
            highlight: None,
            weight: 600,
            italic: false,
            case: Default::default(),
            letter_spacing: 0.0,
            gradient: None,
            glow: None,
            shadow_blur: 0.0,
            shadow_offset: None,
            background_mode: Default::default(),
            background_pad: None,
            background_radius: 0.0,
            upcoming: Default::default(),
            active: Default::default(),
            spoken: Default::default(),
            key: Default::default(),
            group: Default::default(),
            platform: None,
            animation: Default::default(),
            preset: String::new(),
        }
    }
}

/// Per-caption overrides of the track style (the reference editor: formatting one caption in Essential
/// Graphics). Unset fields follow the track style.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(default)]
pub struct CaptionStyleOverride {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<[u8; 4]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub align: Option<CaptionAlign>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anchor: Option<CaptionAnchor>,
    /// This caption's own reserved edges (e.g. none while a full-screen graphic covers the sidebar).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reserve: Option<CaptionReserve>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub margin: Option<f32>,
    /// Boxes `[x, y, w, h]` (px at 1080 lines) this caption must not cover, e.g. a corner card on screen with it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub avoid: Vec<[f32; 4]>,
    /// This caption's own height (the block's centre, share of the frame height) over the track's, e.g. moved clear
    /// of a face in its shot.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub y: Option<f32>,
}

impl CaptionStyleOverride {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
    /// The track style with these overrides applied.
    pub fn apply(&self, track: &CaptionStyle) -> CaptionStyle {
        let mut s = track.clone();
        if let Some(f) = &self.font {
            s.font = f.clone();
        }
        s.size = self.size.unwrap_or(s.size);
        s.color = self.color.unwrap_or(s.color);
        s.align = self.align.unwrap_or(s.align);
        if self.anchor.is_some() {
            s.y = None;
        }
        s.anchor = self.anchor.unwrap_or(s.anchor);
        s.y = self.y.or(s.y);
        s.reserve = self.reserve.unwrap_or(s.reserve);
        s.margin = self.margin.unwrap_or(s.margin);
        s
    }
}

/// One caption block on a caption track.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Caption {
    pub id: ClipId,
    /// Timeline start (sequence ticks).
    pub start: Tick,
    pub duration: Tick,
    /// Caption text; lines separated by `\n`.
    pub text: String,
    /// Speaker name (WebVTT `<v Name>` voice span).
    #[serde(default)]
    pub speaker: Option<String>,
    /// WebVTT cue identifier, kept for round trips.
    #[serde(default)]
    pub cue_id: Option<String>,
    /// WebVTT cue settings (`line:90% align:start`…), kept verbatim.
    #[serde(default)]
    pub settings: String,
    /// Original styled caption visuals. Item starts are relative to this caption, so moves
    /// preserve animation timing. Empty for ordinary editable text captions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub media: Vec<TrackItem>,
    /// This caption's own formatting over the track style.
    #[serde(default, skip_serializing_if = "CaptionStyleOverride::is_empty")]
    pub style: CaptionStyleOverride,
    /// The words, with timing relative to `start` (see [`crate::caption_words`]). When present they
    /// are the source of truth and `text` follows them. Empty for styled captions (`media`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub words: Vec<crate::CaptionWord>,
    /// The word times are estimated (spread evenly over the caption), not from speech.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub untimed: bool,
}

impl Caption {
    pub fn end(&self) -> Tick {
        self.start + self.duration
    }
    pub fn range(&self) -> TimeRange {
        TimeRange::new(self.start, self.duration)
    }
    /// Crop the original visuals to a relative time window, rebasing it to zero.
    /// Used by splits, trims and extract edits to keep animated source time exact.
    pub fn media_window(&self, start: Tick, end: Tick) -> Vec<TrackItem> {
        self.media
            .iter()
            .filter_map(|item| {
                let a = item.start.max(start);
                let b = item.end().min(end);
                if b <= a {
                    return None;
                }
                let mut copy = item.clone();
                copy.source_in = item.source_time_at(a);
                copy.start = a - start;
                copy.duration = b - a;
                Some(copy)
            })
            .collect()
    }
    /// Styled visual at an absolute sequence time, ready for the normal renderer.
    pub fn media_at(&self, time: Tick) -> Option<TrackItem> {
        let local = time - self.start;
        self.media.iter().find(|item| item.enabled && item.range().contains(local)).map(|item| {
            let mut copy = item.clone();
            copy.start += self.start;
            copy
        })
    }
    /// The caption's text with markup removed and entities decoded (what is drawn).
    pub fn plain_lines(&self) -> Vec<String> {
        plain_text(&self.text).lines().map(str::to_string).collect()
    }
}

/// A caption track (shown in the caption area above the video tracks).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct CaptionTrack {
    pub id: TrackId,
    pub name: String,
    pub format: CaptionFormat,
    /// BCP-47 language tag (`en`, `fr-CA`…).
    #[serde(default)]
    pub language: String,
    #[serde(default)]
    pub style: CaptionStyle,
    /// Track output (eye): shown in the Program monitor and burned in on export.
    pub enabled: bool,
    pub locked: bool,
    /// Follows inserts / extracts on other tracks.
    #[serde(default = "yes")]
    pub sync_lock: bool,
    /// Captions sorted by start, non-overlapping.
    pub captions: Vec<Caption>,
    /// WebVTT header blocks (STYLE / REGION / NOTE) kept for round trips.
    #[serde(default)]
    pub vtt_blocks: Vec<String>,
    /// Speaker colours set by `captions.colorSpeakers`: speaker name -> the colour it put in
    /// `Caption::style.color` of that speaker's captions. A caption whose override still equals its
    /// speaker's entry here is one the command coloured (and may change or remove again); any other
    /// colour override was set by the user and is left alone.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub speaker_colors: std::collections::BTreeMap<String, [u8; 4]>,
    /// Text corrections made by hand (`captions.replace`, `captions.setText`): `[find, with]` in
    /// the order made. Captions made again from the transcript into this track get them again.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub corrections: Vec<[String; 2]>,
}

fn yes() -> bool {
    true
}

impl CaptionTrack {
    pub fn new(id: TrackId, name: String, format: CaptionFormat) -> Self {
        Self {
            id,
            name,
            format,
            language: "en".into(),
            style: CaptionStyle::default(),
            enabled: true,
            locked: false,
            sync_lock: true,
            captions: Vec::new(),
            vtt_blocks: Vec::new(),
            speaker_colors: Default::default(),
            corrections: Vec::new(),
        }
    }
    pub fn end(&self) -> Tick {
        self.captions.iter().map(Caption::end).max().unwrap_or(Tick::ZERO)
    }
    /// Caption covering `t`.
    pub fn caption_at(&self, t: Tick) -> Option<&Caption> {
        let idx = self.captions.partition_point(|c| c.start <= t);
        idx.checked_sub(1).map(|i| &self.captions[i]).filter(|c| t < c.end())
    }
    pub fn caption(&self, id: ClipId) -> Option<&Caption> {
        self.captions.iter().find(|c| c.id == id)
    }
    pub fn caption_mut(&mut self, id: ClipId) -> Option<&mut Caption> {
        self.captions.iter_mut().find(|c| c.id == id)
    }
    pub fn sort(&mut self) {
        self.captions.sort_by_key(|c| c.start);
    }
    /// Invariant check: captions sorted, positive duration, no overlaps.
    pub fn check(&self) -> Result<(), String> {
        for c in &self.captions {
            if c.media.iter().any(|item| {
                item.start < Tick::ZERO
                    || item.duration <= Tick::ZERO
                    || item.end() > c.duration
                    || item.source_in < Tick::ZERO
                    || item.speed != 1.0
                    || item.reverse
            }) {
                return Err(format!("{}: invalid styled caption media", self.name));
            }
            if c.media.windows(2).any(|w| w[0].end() > w[1].start) {
                return Err(format!("{}: styled caption visuals overlap", self.name));
            }
            if c.duration.0 <= 0 {
                return Err(format!("{}: caption {:?} has non-positive duration", self.name, c.id));
            }
        }
        for w in self.captions.windows(2) {
            if w[0].end() > w[1].start {
                return Err(format!("{}: captions {:?} and {:?} overlap", self.name, w[0].id, w[1].id));
            }
        }
        Ok(())
    }
}

/// Bold / italic / underline set by `<b>`, `<i>`, `<u>` caption markup.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Markup {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
}

/// Strip `<…>` tags and decode the common HTML/WebVTT entities.
pub fn plain_text(s: &str) -> String {
    styled_text(s).0
}

/// [`plain_text`] plus the byte ranges of it set in `<b>` / `<i>` / `<u>` (sorted, non-overlapping,
/// only ranges with some markup).
pub fn styled_text(s: &str) -> (String, Vec<(std::ops::Range<usize>, Markup)>) {
    let mut out = String::with_capacity(s.len());
    let mut runs: Vec<(std::ops::Range<usize>, Markup)> = Vec::new();
    let mut m = Markup::default();
    let mut chars = s.chars().peekable();
    // every char goes through here so the runs follow the output
    let push = |out: &mut String, runs: &mut Vec<(std::ops::Range<usize>, Markup)>, m: Markup, c: char| {
        let at = out.len();
        out.push(c);
        if m == Markup::default() {
            return;
        }
        match runs.last_mut() {
            Some((r, rm)) if r.end == at && *rm == m => r.end = out.len(),
            _ => runs.push((at..out.len(), m)),
        }
    };
    while let Some(c) = chars.next() {
        match c {
            '<' => {
                // a tag runs to the next '>' (if none, keep the '<' literally)
                let rest: String = chars.clone().collect();
                if let Some(end) = rest.find('>') {
                    let tag = rest[..end].trim().to_ascii_lowercase();
                    let (close, name) = match tag.strip_prefix('/') {
                        Some(n) => (true, n.to_string()),
                        None => (false, tag),
                    };
                    match name.split(['.', ' ']).next().unwrap_or("") {
                        "b" => m.bold = !close,
                        "i" => m.italic = !close,
                        "u" => m.underline = !close,
                        _ => {}
                    }
                    for _ in 0..rest[..=end].chars().count() {
                        chars.next();
                    }
                } else {
                    push(&mut out, &mut runs, m, '<');
                }
            }
            '{' if chars.peek() == Some(&'\\') => {
                // SSA-style override blocks some SRT files carry: {\an8}
                let rest: String = chars.clone().collect();
                if let Some(end) = rest.find('}') {
                    for _ in 0..rest[..=end].chars().count() {
                        chars.next();
                    }
                } else {
                    push(&mut out, &mut runs, m, '{');
                }
            }
            '&' => {
                let rest: String = chars.clone().take(8).collect();
                let ents = [
                    ("amp;", '&'),
                    ("lt;", '<'),
                    ("gt;", '>'),
                    ("nbsp;", '\u{a0}'),
                    ("quot;", '"'),
                    ("apos;", '\''),
                    ("lrm;", '\u{200e}'),
                    ("rlm;", '\u{200f}'),
                ];
                if let Some((name, ch)) = ents.iter().find(|(n, _)| rest.starts_with(n)) {
                    for _ in 0..name.len() {
                        chars.next();
                    }
                    push(&mut out, &mut runs, m, *ch);
                } else {
                    push(&mut out, &mut runs, m, '&');
                }
            }
            '\r' => {}
            _ => push(&mut out, &mut runs, m, c),
        }
    }
    (out, runs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain() {
        assert_eq!(plain_text("<i>Hello</i> &amp; <b>bye</b>"), "Hello & bye");
        assert_eq!(plain_text("{\\an8}Top"), "Top");
        assert_eq!(plain_text("a < b"), "a < b");
        assert_eq!(plain_text("<v Bob>Hi</v>"), "Hi");
    }

    #[test]
    fn styled_markup_runs() {
        let (t, r) = styled_text("a <b>bold <i>both</i></b> &amp; <u>u</u><i.x>i");
        assert_eq!(t, "a bold both & ui");
        let bi = Markup { bold: true, italic: true, underline: false };
        assert_eq!(
            r,
            vec![
                (2..7, Markup { bold: true, ..Default::default() }),
                (7..11, bi),
                (14..15, Markup { underline: true, ..Default::default() }),
                (15..16, Markup { italic: true, ..Default::default() }),
            ]
        );
        // unclosed tags run to the end; stray closers are harmless
        assert_eq!(styled_text("</b><b>x").1, vec![(0..1, Markup { bold: true, ..Default::default() })]);
    }

    #[test]
    fn caption_at() {
        let mut t = CaptionTrack::new(TrackId(1), "Subtitle".into(), CaptionFormat::Subtitle);
        for (i, s) in [0i64, 100, 300].iter().enumerate() {
            t.captions.push(Caption {
                id: ClipId(i as u64),
                start: Tick(*s),
                duration: Tick(50),
                text: format!("c{i}"),
                speaker: None,
                cue_id: None,
                settings: String::new(),
                media: Vec::new(),
                style: Default::default(),
                words: Vec::new(),
                untimed: false,
            });
        }
        assert_eq!(t.caption_at(Tick(120)).unwrap().text, "c1");
        assert!(t.caption_at(Tick(160)).is_none());
        assert!(t.check().is_ok());
        assert_eq!(CaptionFormat::from_name("cea608"), Some(CaptionFormat::Cea608));
        assert_eq!(CaptionFormat::from_name("CEA-708"), Some(CaptionFormat::Cea708));
    }
}
