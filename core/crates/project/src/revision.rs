//! Revision notes: marks drawn on the Program preview, each tied to the object under it and to a stretch of the
//! sequence (design: Assembly Pro app design notes: revisions-research-20261114/DECISION-MEMO.md, Option B +
//! "Apply all"). They live on the sequence they were written on, so a version copy carries them along and a note
//! keeps pointing at the same clip or caption id (ids survive a sequence copy). Older files have none.
//!
//! Review mode (2026-11-20, Assembly Pro app design notes: review-vision-20261120.md) grew the note with optional
//! fields: where it came from (`source`), who wrote it (`author`), sketch / image / grabbed-frame `attachments`
//! and the review `round` it was written in; and added [`ReviewFlag`]s, what the AI checked before the user
//! watched. All are optional and skipped when unused, so files without them save byte-for-byte as before (no
//! schema bump: older builds drop them when saving, like the first notes).

use assembly_time::Tick;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// How far a note reaches.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum Reach {
    /// The one frame it was drawn on.
    #[default]
    Frame,
    /// The shot under the mark, to the next cut.
    Shot,
    /// A range (the note's own start + duration; "while this title is on screen").
    Scene,
    /// The whole video.
    Video,
    /// Every object like the target (every caption, every use of that graphic or clip's media).
    LikeThis,
}

impl Reach {
    pub const ALL: [Reach; 5] = [Reach::Frame, Reach::Shot, Reach::Scene, Reach::Video, Reach::LikeThis];
    pub fn name(self) -> &'static str {
        match self {
            Reach::Frame => "frame",
            Reach::Shot => "shot",
            Reach::Scene => "scene",
            Reach::Video => "video",
            Reach::LikeThis => "likeThis",
        }
    }
    pub fn from_name(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.name().eq_ignore_ascii_case(s))
    }
    /// The words the app shows ("This frame", "This shot"…).
    pub fn label(self) -> &'static str {
        match self {
            Reach::Frame => "This frame",
            Reach::Shot => "This shot",
            Reach::Scene => "This scene",
            Reach::Video => "Whole video",
            Reach::LikeThis => "Every one like it",
        }
    }
}

/// What a note points at. `name` is the plain label shown when it was written ("Title", "Caption 3").
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum NoteTarget {
    Clip { id: u64, name: String },
    Caption { id: u64, name: String },
}

impl NoteTarget {
    pub fn name(&self) -> &str {
        match self {
            NoteTarget::Clip { name, .. } | NoteTarget::Caption { name, .. } => name,
        }
    }
}

/// The drawn shape. Points are in frame space, 0..1 on both axes (top-left origin), so a mark survives a
/// different preview size.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum Shape {
    /// A rough line kept as drawn (an underline or a path).
    #[default]
    Pen,
    /// Two points: tail, head.
    Arrow,
    /// Two points: the bounding box corners.
    Circle,
    /// Two points: the corners.
    Box,
    /// One point: a pin (where the comment sits). Saved as "text" (its V1 name); "pin" is read too.
    #[serde(alias = "pin")]
    Text,
    /// Two points: where the object was grabbed and where it was dropped (the move hand; the drag is the note).
    Move,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Mark {
    pub shape: Shape,
    pub points: Vec<[f32; 2]>,
}

/// Where a note is in its life. Only the user moves a note to Done.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum NoteStatus {
    #[default]
    Open,
    /// Chat proposed a change (or asked a question / said it can't); the card is waiting.
    Shown,
    /// The user confirmed the change; it lands with the next "Apply".
    Confirmed,
    /// The change landed in a version.
    Applied,
    /// Closed by the user.
    Done,
}

/// Chat's answer to a note: a change (commands + one plain sentence), one question, or why it can't be done.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Proposal {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub summary: String,
    /// `[{id, params}]` engine commands, run in order on the version copy.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<Value>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub question: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cannot: String,
    /// Where the before/after pictures are taken (sequence ticks).
    #[serde(default)]
    pub at: Tick,
}

/// One reply in a comment's thread.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Reply {
    pub text: String,
}

/// Where a note came from. Older notes have none and read as typed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum NoteSource {
    /// Spoken during review (the voice commentary).
    Voice,
    /// Typed, or drawn on the picture.
    #[default]
    Typed,
    /// Drawn on a sketch board.
    Sketch,
    /// Made from a transcript line ("Make this the hook").
    Transcript,
    /// Written by the AI checker.
    Ai,
}

impl NoteSource {
    pub const ALL: [NoteSource; 5] = [NoteSource::Voice, NoteSource::Typed, NoteSource::Sketch, NoteSource::Transcript, NoteSource::Ai];
    pub fn name(self) -> &'static str {
        match self {
            NoteSource::Voice => "voice",
            NoteSource::Typed => "typed",
            NoteSource::Sketch => "sketch",
            NoteSource::Transcript => "transcript",
            NoteSource::Ai => "ai",
        }
    }
    pub fn from_name(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.name().eq_ignore_ascii_case(s))
    }
    fn is_typed(&self) -> bool {
        *self == NoteSource::Typed
    }
}

/// What kind of file an attachment is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum AttachmentKind {
    /// A drawing made on a board.
    #[default]
    Sketch,
    /// A reference image (pasted or dropped).
    Image,
    /// A grabbed Program frame.
    Frame,
}

/// The board an attachment was made on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum Board {
    #[default]
    Whiteboard,
    Canvas,
    Storyboard,
    Motion,
}

/// A file attached to a note (a sketch, a reference image, a grabbed frame), saved next to the project.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Attachment {
    pub kind: AttachmentKind,
    pub path: String,
    #[serde(default)]
    pub board: Board,
    /// Storyboard / motion board: how many frames (keys) the drawing has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frames: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct RevisionNote {
    pub id: u64,
    pub start: Tick,
    /// Zero = a pin; more = a range bar.
    #[serde(default)]
    pub duration: Tick,
    #[serde(default)]
    pub reach: Reach,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<NoteTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mark: Option<Mark>,
    #[serde(default)]
    pub text: String,
    /// Attached references: links, image paths, pasted copy.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refs: Vec<String>,
    #[serde(default)]
    pub status: NoteStatus,
    /// Praise ("love this"): kept, never a to-do.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keep: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal: Option<Proposal>,
    /// The version number the change landed in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied_in: Option<u32>,
    /// The thread: the user's replies, oldest first. Older files have none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replies: Vec<Reply>,
    /// The sequence (item id) the note was written on; a version copy keeps it, so Compare can show that version
    /// beside the current one. Older notes have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub written_on: Option<u64>,
    /// Where the note came from (voice, typed, sketch, transcript, AI). Older notes have none (typed).
    #[serde(default, skip_serializing_if = "NoteSource::is_typed")]
    pub source: NoteSource,
    /// Who wrote it, when known. Older notes have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// Sketches, reference images and grabbed frames. Older notes have none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
    /// The review round it was written in (the version number under review). Older notes have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round: Option<u32>,
    /// When the note was made (Unix milliseconds), stamped while a review voice recording runs so what was said
    /// around that moment can join it. Older notes, and notes made without a recording, have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at_ms: Option<u64>,
}

/// Where an AI flag stands: not looked at, the user wants a fix, or the user keeps it as is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum FlagState {
    #[default]
    Open,
    Fix,
    Ok,
    /// A review round applied its fix (`ReviewFlag::fixed_in` names the version). Older builds read it as unknown.
    Fixed,
}

impl FlagState {
    pub fn name(self) -> &'static str {
        match self {
            FlagState::Open => "open",
            FlagState::Fix => "fix",
            FlagState::Ok => "ok",
            FlagState::Fixed => "fixed",
        }
    }
    /// Done with: kept as is, or fixed by a round.
    pub fn is_settled(self) -> bool {
        matches!(self, FlagState::Ok | FlagState::Fixed)
    }
    pub fn from_name(s: &str) -> Option<Self> {
        [FlagState::Open, FlagState::Fix, FlagState::Ok, FlagState::Fixed].into_iter().find(|r| r.name().eq_ignore_ascii_case(s))
    }
}

/// Something the AI checked before the user watched (a name spelling, an unsourced number, an uncredited image).
/// Every word is stored data from the step that checked it; the app only shows it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ReviewFlag {
    pub id: u64,
    /// Where it is (sequence ticks).
    pub at: Tick,
    /// The object it is about, when it is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<NoteTarget>,
    /// The kind of check ("Name", "Image", "Number", "Claim").
    pub kind: String,
    /// What was checked ("Caption: \"Nortwind Podcast\"").
    pub check: String,
    /// Why it was flagged.
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub state: FlagState,
    /// Stable identity of what a check found (`name:caption:12:inphi`), so running the checks again updates
    /// the flag instead of adding a second one. Empty for flags added by hand.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub key: String,
    /// The stored facts `reason` was rendered from (`expected`, `found`, `source`, ...): data, never prose.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub facts: std::collections::BTreeMap<String, String>,
    /// The version whose review round fixed it (state `fixed`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixed_in: Option<u32>,
}

impl RevisionNote {
    pub fn end(&self) -> Tick {
        Tick(self.start.0.saturating_add(self.duration.0))
    }
    /// Still a to-do: not done, not applied, not praise.
    pub fn is_open(&self) -> bool {
        !self.keep && !matches!(self.status, NoteStatus::Done | NoteStatus::Applied)
    }
}

/// Clean up a rough pen stroke (frame space, 0..1): a closed loop becomes a circle or a box, a straight stroke
/// with a hook at its end becomes an arrow, anything else (an underline, a path) stays as drawn.
pub fn snap(points: &[[f32; 2]]) -> Mark {
    let pen = Mark { shape: Shape::Pen, points: points.to_vec() };
    let (Some(first), Some(last)) = (points.first(), points.last()) else { return pen };
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for p in points {
        x0 = x0.min(p[0]);
        y0 = y0.min(p[1]);
        x1 = x1.max(p[0]);
        y1 = y1.max(p[1]);
    }
    let (w, h) = (x1 - x0, y1 - y0);
    let size = w.max(h);
    if points.len() < 3 || size < 0.01 {
        return pen;
    }
    let dist = |a: [f32; 2], b: [f32; 2]| ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt();
    let length: f32 = points.windows(2).map(|w| dist(w[0], w[1])).sum();
    let corners = Mark { shape: Shape::Box, points: vec![[x0, y0], [x1, y1]] };
    // Closed: the stroke ends near where it started and is not a thin line.
    if dist(*first, *last) < size * 0.25 && w.min(h) > size * 0.2 {
        // A box's stroke passes through its corners; a circle's stays well away from them.
        let corner: f32 =
            [[x0, y0], [x1, y0], [x1, y1], [x0, y1]].iter().map(|c| points.iter().map(|p| dist(*p, *c)).fold(f32::MAX, f32::min)).sum::<f32>() / 4.0;
        return if corner / size > 0.08 { Mark { shape: Shape::Circle, ..corners } } else { corners };
    }
    // Arrow: most of the stroke is one straight shaft, then a short hook back from the tip.
    let tip = points.iter().enumerate().max_by(|a, b| dist(*first, *a.1).total_cmp(&dist(*first, *b.1))).map_or(0, |(i, _)| i);
    let (Some(head), Some(to_tip)) = (points.get(tip), points.get(..=tip)) else { return pen };
    let shaft = dist(*first, *head);
    let shaft_path: f32 = to_tip.windows(2).map(|w| dist(w[0], w[1])).sum();
    let hook = length - shaft_path;
    if tip + 1 < points.len() && shaft > size * 0.8 && shaft_path < shaft * 1.15 && hook > shaft * 0.08 && hook < shaft * 0.6 {
        return Mark { shape: Shape::Arrow, points: vec![*first, *head] };
    }
    pen
}

/// The mark's bounding box in frame space, 0..1: `[x0, y0, x1, y1]`.
pub fn mark_bounds(mark: &Mark) -> Option<[f32; 4]> {
    let first = mark.points.first()?;
    let mut b = [first[0], first[1], first[0], first[1]];
    for p in &mark.points {
        b = [b[0].min(p[0]), b[1].min(p[1]), b[2].max(p[0]), b[3].max(p[1])];
    }
    Some(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ellipse(n: usize) -> Vec<[f32; 2]> {
        (0..=n)
            .map(|i| {
                let a = i as f32 / n as f32 * std::f32::consts::TAU;
                [0.5 + 0.2 * a.cos(), 0.5 + 0.1 * a.sin()]
            })
            .collect()
    }

    #[test]
    fn rough_loops_snap_to_circles_and_boxes() {
        let c = snap(&ellipse(40));
        assert_eq!(c.shape, Shape::Circle);
        assert_eq!(c.points.len(), 2);
        assert!((c.points[0][0] - 0.3).abs() < 0.01 && (c.points[1][1] - 0.6).abs() < 0.01);
        let mut b = vec![];
        for i in 0..=10 {
            b.push([0.1 + 0.04 * i as f32, 0.2]);
        }
        for i in 0..=10 {
            b.push([0.5, 0.2 + 0.03 * i as f32]);
        }
        for i in 0..=10 {
            b.push([0.5 - 0.04 * i as f32, 0.5]);
        }
        for i in 0..=10 {
            b.push([0.1, 0.5 - 0.03 * i as f32]);
        }
        let boxed = snap(&b);
        assert_eq!(boxed.shape, Shape::Box);
        assert!((boxed.points[1][0] - 0.5).abs() < 1e-4 && (boxed.points[1][1] - 0.5).abs() < 1e-4);
    }

    #[test]
    fn a_hooked_line_is_an_arrow_and_an_underline_stays_a_pen_line() {
        let mut a: Vec<[f32; 2]> = (0..=20).map(|i| [0.1 + 0.02 * i as f32, 0.5]).collect();
        a.extend([[0.47, 0.47], [0.44, 0.44]]);
        let arrow = snap(&a);
        assert_eq!(arrow.shape, Shape::Arrow);
        assert!((arrow.points[1][0] - 0.5).abs() < 1e-4 && arrow.points[0] == [0.1, 0.5]);
        let line: Vec<[f32; 2]> = (0..=20).map(|i| [0.1 + 0.02 * i as f32, 0.8 + 0.002 * (i % 2) as f32]).collect();
        assert_eq!(snap(&line).shape, Shape::Pen);
        let squiggle: Vec<[f32; 2]> = (0..=40).map(|i| [0.1 + 0.01 * i as f32, 0.5 + 0.1 * (i as f32 * 0.7).sin()]).collect();
        assert_eq!(snap(&squiggle).shape, Shape::Pen);
    }

    #[test]
    fn old_sequences_without_notes_and_minimal_notes_load() {
        let n: RevisionNote = serde_json::from_value(serde_json::json!({"id":1,"start":0})).unwrap();
        assert_eq!((n.status, n.reach, n.is_open()), (NoteStatus::Open, Reach::Frame, true));
        let full = RevisionNote {
            id: 2,
            target: Some(NoteTarget::Caption { id: 4, name: "Caption 4".into() }),
            mark: Some(Mark { shape: Shape::Circle, points: vec![[0.1, 0.1], [0.2, 0.2]] }),
            proposal: Some(Proposal { summary: "Bigger".into(), ..Default::default() }),
            replies: vec![Reply { text: "Bigger than that".into() }],
            written_on: Some(7),
            created_at_ms: Some(1_763_600_000_000),
            ..n
        };
        let back: RevisionNote = serde_json::from_value(serde_json::to_value(&full).unwrap()).unwrap();
        assert_eq!(back, full);
        assert_eq!(Reach::from_name("likethis"), Some(Reach::LikeThis));
        // A pin is the one-point mark (saved under its V1 name).
        let pin: Mark = serde_json::from_value(serde_json::json!({"shape":"pin","points":[[0.5,0.5]]})).unwrap();
        assert_eq!(pin.shape, Shape::Text);
    }

    #[test]
    fn review_fields_are_skipped_when_unused_and_round_trip_when_set() {
        // An old note saves exactly as it did: none of the review fields appear.
        let old = serde_json::json!({"id":3,"start":10,"duration":0,"reach":"frame","text":"Tighter","status":"open"});
        let n: RevisionNote = serde_json::from_value(old.clone()).unwrap();
        assert_eq!((n.source, n.author.as_ref(), n.attachments.len(), n.round), (NoteSource::Typed, None, 0, None));
        assert_eq!(serde_json::to_value(&n).unwrap(), old);
        let full = RevisionNote {
            source: NoteSource::Sketch,
            author: Some("Alex".into()),
            attachments: vec![Attachment { kind: AttachmentKind::Sketch, path: "review/sketch-1.png".into(), board: Board::Storyboard, frames: Some(3) }],
            round: Some(4),
            ..n
        };
        let v = serde_json::to_value(&full).unwrap();
        assert_eq!((v["source"].as_str(), v["round"].as_u64(), v["attachments"][0]["board"].as_str()), (Some("sketch"), Some(4), Some("storyboard")));
        assert_eq!(serde_json::from_value::<RevisionNote>(v).unwrap(), full);
        assert_eq!(NoteSource::from_name("Transcript"), Some(NoteSource::Transcript));
        let flag = ReviewFlag {
            id: 1,
            at: Tick(5),
            on: Some(NoteTarget::Caption { id: 9, name: "Caption 9".into() }),
            kind: "Name".into(),
            check: "Caption".into(),
            reason: "Show name differs".into(),
            state: FlagState::Fix,
            key: "name:caption:9:inphi".into(),
            facts: [("found".to_string(), "Nortwind".to_string())].into(),
            fixed_in: None,
        };
        assert_eq!(serde_json::from_value::<ReviewFlag>(serde_json::to_value(&flag).unwrap()).unwrap(), flag);
        let bare: ReviewFlag = serde_json::from_value(serde_json::json!({"id":2,"at":0,"kind":"Claim","check":"x"})).unwrap();
        assert_eq!((bare.state, bare.on.clone(), bare.reason.as_str(), bare.key.as_str()), (FlagState::Open, None, "", ""));
        let v = serde_json::to_value(&bare).unwrap();
        assert!(v.get("key").is_none() && v.get("facts").is_none(), "unused fields are not written");
    }
}
