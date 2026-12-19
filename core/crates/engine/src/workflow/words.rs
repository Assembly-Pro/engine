//! The words tools: `captions.add` (pass), `chapters.find` (director ★) and `text.write` (director ★).
//!
//! Same pattern as `judgment.edit` and `moments.pick`: the AI writes only at the step's authoring point (the webview
//! Decide button, `words-decide.js`), its reply is saved verbatim as a new file (`path`) with `decided_for`, the
//! transcript fingerprint ([`super::judgment::fingerprint`]). The runtime never calls AI: it reads the file, checks
//! it against the episode and lists every failure (never repairs). Captions are the speaker's own words; chapter
//! titles and text deliverables are AI artifacts, saved and reviewed. Nothing here writes AI text into the UI.
//!
//! **`captions.add`** -> `native-edit-proposal` kind `captions`: caption blocks from the sequence transcript, styled
//! (settings over the show's style kit over a clean default), on a caption track named `track` that replaces a
//! track of the same name, so reruns are deterministic. `highlight_words` splits each block into one cue per spoken
//! word with that word in bold (`<b>`), the emphasis plain caption tracks draw. Each cue holds one speaker (blocks
//! break at speaker changes); `speaker_colors` (over the kit's `captions.speakers`) colors a speaker's cues.
//! Captions sit in the sequence's fixed caption box (screen layout spec, sections 3 and 6): bottom centre of the
//! visible area (the frame minus the measured furniture, e.g. the topic sidebar), the same size and position all
//! sequence, on top of every graphic (they no longer step aside for cards or hide under full-screen graphics; the old
//! `avoid` setting is ignored). `reserve` (step, else the kit's `captions.reserve`) still overrides the visible area.
//! Two approved exceptions move a block, never resize it ([`Spot`]): in a two-shot it sits under the person speaking,
//! in their half; over a full-screen visual it sits low on the frame (`captions.low_margin`).
//! `style: "dramatic"` (intro, teaser) draws short phrases big in the middle of the visible area; `section` limits a
//! step to part of the sequence. Apply rebuilds the cues, checks they hash to what was reviewed, and lands one Undo.
//!
//! **`chapters.find`** AI file (version 1):
//! ```json
//! {"version":1,"chapters":[{"title":"How it started","first_quote":"so before we start"},
//!                          {"title":"Founding Northwind","first_quote":"I started Northwind","occurrence":1}]}
//! ```
//! Checked: count within `min_chapters..=max_chapters`, every quote spoken (exact words, [`super::moment_ref`]),
//! strictly increasing order, the first chapter starts within [`COVER_SECONDS`] of the first spoken word (the list
//! covers the episode), every chapter lasts at least `min_minutes`, titles 1 to [`MAX_TITLE_CHARS`] characters on
//! one line. Outputs two ports:
//! - `chapters` (`chapter-list`), the artifact later steps read (Place graphic chapter cards, the topic sidebar,
//!   `text.write`):
//!   ```json
//!   {"version":1,"binding":{"sequence":7},"path":"/abs/chapters-<sha>.json","sha256":"..","fingerprint":"..",
//!    "duration_seconds":3600.0,
//!    "chapters":[{"title":"How it started","start_seconds":0.4333,"end_seconds":312.0,"quote":"so before we start",
//!                 "timecode":"00:00:00:13"}]}
//!   ```
//!   `start_seconds` is the frame the quote resolves to (sequence time, in the gap before the first word);
//!   `end_seconds` is the next chapter's start (the sequence end for the last).
//! - `proposal` (`native-edit-proposal` kind `chapter-markers`): replaces the chapter markers an earlier run wrote
//!   (comment [`CHAPTER_COMMENT`]) with one chapter marker per chapter; review -> apply, one Undo.
//!
//! **`text.write`** AI file (version 1), for `kind` titles | description | show_notes:
//! ```json
//! {"version":1,"kind":"titles","items":[{"text":"Why Eric started Northwind","names":["Eric"]}]}
//! ```
//! Checked: `kind` matches, exactly `count` items, each 1 to `max_chars` characters, every clock time in the text
//! (`m:ss` / `h:mm:ss`) is a chapter start from the chapters artifact, every declared name is a known person (named
//! transcript speakers plus the `names` setting) and appears in its text. `chapter_list` needs no AI: one line per
//! chapter, `m:ss Title`, from the artifact. Output `text` (`text-deliverable`) and a text file next to the project
//! (`<project>.texts/<step>-<kind>.txt`, rewritten on rerun):
//! ```json
//! {"version":1,"kind":"titles","items":["Why Eric started Northwind"],"file":"/abs/ep.assembly.texts/write-titles.txt",
//!  "path":"/abs/text-<sha>.json","sha256":"..","chapters_sha256":".."}
//! ```
use super::judgment::fingerprint;
use super::moment_ref::{self, Edge, MomentRef, Tolerances};
use super::screen_layout::{CAPTION_LINES, CAPTION_MARGIN, CAPTION_SIZE_PX, Rect, Role, role_of, zones};
use crate::Session;
use assembly_edit::transcript::{CaptionRules, SeqWord, caption_blocks};
use assembly_project::{Caption, CaptionAnchor, CaptionFormat, CaptionReserve, CaptionStyle, CaptionStyleOverride, CaptionTrack, ClipId, MarkerKind, TrackId};
use assembly_time::{Tick, TimeRange};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

type Fail = (&'static str, String);
pub const MAX_TITLE_CHARS: usize = 60;
/// The first chapter must start this close to the first spoken word.
pub const COVER_SECONDS: f64 = 60.0;
/// Comment on the chapter markers this step writes; a rerun replaces only these.
pub const CHAPTER_COMMENT: &str = "Find chapters";
/// Editor actions `chapters.find` apply runs (`captions.add` and `text.write` run none).
pub const CHAPTER_EMITS: &[&str] = &["markers.clearCurrent", "markers.addChapter"];
/// Proposal kinds `native.apply` publishes synchronously through [`apply`].
pub const KINDS: &[&str] = &["captions", "chapter-markers"];
const MAX_FILE_BYTES: u64 = 1 << 20;
const MAX_WORDS: usize = 20000;

pub(super) fn words_of(s: &Session, binding: &Value) -> Result<(Vec<SeqWord>, Tick), Fail> {
    if s.state.active_sequence.map(|id| id.0) != binding["sequence"].as_u64() {
        return Err(("wrong_sequence", "Open the bound sequence".into()));
    }
    let q = s.active_sequence().ok_or(("missing_input", "Open a sequence".to_string()))?;
    let words = assembly_edit::transcript::sequence_words(q, &s.project.transcripts);
    if words.is_empty() {
        return Err(("missing_input", "This step needs a transcript of this sequence. Import a transcript first.".into()));
    }
    Ok((words, q.duration()))
}

/// People the text may name: named transcript speakers (not "Speaker N") plus the comma-separated `names` setting.
fn names(words: &[SeqWord], settings: &Value) -> BTreeSet<String> {
    let generic = |n: &str| n.strip_prefix("Speaker ").is_some_and(|d| d.chars().all(|c| c.is_ascii_digit()));
    words
        .iter()
        .filter_map(|w| w.speaker.clone())
        .filter(|n| !generic(n))
        .chain(settings["names"].as_str().unwrap_or("").split(',').map(|n| n.trim().to_string()))
        .filter(|n| !n.is_empty())
        .collect()
}

/// `words_context` (webview, before Decide): the transcript, fingerprint and known names; with `chapters` (the
/// upstream `chapters.find` settings) also the checked chapter list, for `text.write`; for `edit.plan` the `assets`
/// list and the plan's limits (`plan_rules`).
pub fn context(s: &Session, p: &Value) -> Result<Value, Fail> {
    let binding = json!({"sequence":s.state.active_sequence.map(|id| id.0)});
    let (words, duration) = words_of(s, &binding)?;
    if words.len() > MAX_WORDS {
        return Err(("limit", format!("The transcript has more than {MAX_WORDS} words")));
    }
    let lines: Vec<Value> = words.iter().map(|w| json!({"text":w.text,"start":w.start.seconds(),"end":w.end.seconds(),"speaker":w.speaker})).collect();
    let chapters = if p["chapters"].is_object() { chapters(s, &binding, &p["chapters"])?["chapters"]["chapters"].clone() } else { Value::Null };
    Ok(json!({"fingerprint":fingerprint(s, &words),"duration_seconds":duration.seconds(),"words":lines,"names":names(&words, &p["settings"]),
        "chapters":chapters,"max_title_chars":MAX_TITLE_CHARS,"cover_seconds":COVER_SECONDS,
        "assets":super::edit_plan::assets(s, &p["settings"])?,"plan_rules":super::edit_plan::rules(&p["settings"])}))
}

/// Read the saved AI file at `settings.path`, decided for these words. Returns it with its path and sha256.
pub(super) fn decision<T: DeserializeOwned>(s: &Session, words: &[SeqWord], settings: &Value) -> Result<(T, PathBuf, String), Fail> {
    let path = PathBuf::from(settings["path"].as_str().unwrap_or(""));
    if path.as_os_str().is_empty() {
        return Err(("decision_required", "Press Decide. The AI decides once; this step then reuses its saved answer and never calls AI itself.".into()));
    }
    if settings["decided_for"].as_str() != Some(fingerprint(s, words).as_str()) {
        return Err(("decision_stale", "The transcript is not the one this was decided on (new transcript or another episode). Press Decide again.".into()));
    }
    if !path.is_absolute() || !path.is_file() {
        return Err(("decision_required", format!("The saved decision is missing: {}. Press Decide again.", path.display())));
    }
    if std::fs::metadata(&path).map_err(|e| ("decision", e.to_string()))?.len() > MAX_FILE_BYTES {
        return Err(("decision", "The saved decision exceeds 1 MB".into()));
    }
    let bytes = std::fs::read(&path).map_err(|e| ("decision", format!("{}: {e}", path.display())))?;
    let value =
        serde_json::from_slice(&bytes).map_err(|e| ("decision", format!("The saved decision does not have the expected shape: {e}. Press Decide again.")))?;
    Ok((value, path, format!("{:x}", Sha256::digest(&bytes))))
}

pub(super) fn rejected(what: &str, problems: Vec<String>) -> Fail {
    ("decision_check", format!("The {what} do not fit this episode. Press Decide again to send these reasons:\n{}", problems.join("\n")))
}

// ---- captions.add ----

/// The show's style-kit caption style (`show_library::style_kit(s)["captions"]`: font, size, color, outline, shadow;
/// `reserve` from `captions.reserve`, else the kit's `reserve`) over the default. Step settings still win over it.
/// The kit's `highlight` color has no caption-style field yet, so it is not used.
pub fn show_caption_style(s: &Session) -> Option<CaptionStyle> {
    let kit = super::show_library::style_kit(s)?;
    let c = &kit["captions"];
    if c.is_null() && kit["reserve"].is_null() {
        return None;
    }
    let mut y = CaptionStyle::default();
    y.reserve = reserve(if c["reserve"].is_object() { &c["reserve"] } else { &kit["reserve"] }, y.reserve);
    edges(&mut y, c);
    if let Some(font) = c["font"].as_str() {
        y.font = font.into();
    }
    if let Some(size) = c["size"].as_f64() {
        y.size = size as f32;
    }
    if let Some(color) = c["color"].as_str().and_then(|c| rgb(c, 255)) {
        y.color = color;
    }
    Some(y)
}

fn rgb(text: &str, alpha: u8) -> Option<[u8; 4]> {
    let byte = |i: usize| text.get(i..i + 2).and_then(|h| u8::from_str_radix(h, 16).ok());
    (super::node_registry::is_color(text)).then(|| Some([byte(1)?, byte(3)?, byte(5)?, alpha])).flatten()
}

/// `outline` and `shadow` (px at 1080 lines) from a kit or settings object.
fn edges(y: &mut CaptionStyle, v: &Value) {
    if let Some(n) = v["outline"].as_f64() {
        y.outline = (n as f32).clamp(0.0, 20.0);
    }
    if let Some(n) = v["shadow"].as_f64() {
        y.shadow = (n as f32).clamp(0.0, 40.0);
    }
}

/// `{left_px, right_px, top_px, bottom_px}` over `r`; missing fields keep `r`'s.
fn reserve(v: &Value, mut r: CaptionReserve) -> CaptionReserve {
    for (key, field) in [("left_px", &mut r.left_px), ("right_px", &mut r.right_px), ("top_px", &mut r.top_px), ("bottom_px", &mut r.bottom_px)] {
        if let Some(n) = v[key].as_f64().filter(|n| n.is_finite()) {
            *field = (n as f32).clamp(0.0, 4096.0);
        }
    }
    r
}

/// Text color per transcript speaker: the kit's `captions.speakers`, then the `speaker_colors` setting (later wins),
/// each `{speaker, color}`; `speaker` is the transcript name or its number (`1` = "Speaker 1"). Speakers not listed
/// keep the track color. A setting naming nobody in this transcript is an error (a typo would silently do nothing);
/// a kit entry is not (the show's host may sit out an episode).
fn speaker_colors(s: &Session, words: &[SeqWord], settings: &Value) -> Result<BTreeMap<String, [u8; 4]>, Fail> {
    let kit = super::show_library::style_kit(s).unwrap_or_default();
    let names: BTreeSet<&str> = words.iter().filter_map(|w| w.speaker.as_deref()).collect();
    let entries = |v: &Value, strict: bool| v.as_array().cloned().unwrap_or_default().into_iter().map(move |e| (e, strict));
    let mut out = BTreeMap::new();
    for (e, strict) in entries(&kit["captions"]["speakers"], false).chain(entries(&settings["speaker_colors"], true)) {
        let who = e["speaker"].as_str().unwrap_or("").trim().to_string();
        let color = e["color"]
            .as_str()
            .and_then(|c| rgb(c, 255))
            .ok_or_else(|| ("invalid_settings", format!("The caption color for speaker \"{who}\" is not a #RRGGBB color")))?;
        let hits: Vec<&str> = names.iter().copied().filter(|n| n.eq_ignore_ascii_case(&who) || *n == format!("Speaker {who}")).collect();
        if hits.is_empty() && strict {
            let known = names.iter().copied().collect::<Vec<_>>().join(", ");
            return Err(("invalid_settings", format!("No speaker \"{who}\" in this transcript (speakers: {known})")));
        }
        out.extend(hits.into_iter().map(|n| (n.to_string(), color)));
    }
    Ok(out)
}

/// The caption style: the show's over the screen-layout default (spec section 6), then the step's settings.
/// Default: [`CAPTION_SIZE_PX`] px at 1080 lines, inside the sequence's visible area (frame minus the measured
/// furniture, `screen_layout::zones`), [`CAPTION_MARGIN`] above its bottom: the same box all sequence. `style:
/// "dramatic"` (intros, teasers): 2.2 times the size, centred in the visible area, no background box.
fn caption_style(s: &Session, settings: &Value) -> CaptionStyle {
    let kit = super::show_library::style_kit(s).unwrap_or_default();
    let mut y = show_caption_style(s).unwrap_or_default();
    if kit["captions"]["size"].as_f64().is_none() {
        y.size = CAPTION_SIZE_PX as f32;
    }
    y.margin = CAPTION_MARGIN as f32;
    if !kit["captions"]["reserve"].is_object()
        && let Some(q) = s.active_sequence()
    {
        let z = zones(s, q);
        let px = |v: f64| (v * 1080.0 / z.frame[1]).clamp(0.0, 4096.0) as f32;
        let [x, top, w, h] = z.visible;
        y.reserve = CaptionReserve { left_px: px(x), right_px: px(z.frame[0] - x - w), top_px: px(top), bottom_px: px(z.frame[1] - top - h) };
    }
    if dramatic(settings) {
        y.size *= DRAMATIC_SCALE;
        y.anchor = CaptionAnchor::Middle;
        y.background = false;
        y.outline = y.outline.max(3.0);
    }
    y.reserve = reserve(&settings["reserve"], y.reserve);
    edges(&mut y, settings);
    if let Some(font) = settings["font"].as_str().filter(|f| !f.trim().is_empty()) {
        y.font = font.trim().into();
    }
    if let Some(size) = settings["size"].as_f64() {
        y.size = (size as f32).clamp(4.0, 400.0);
    }
    if let Some(c) = settings["color"].as_str().and_then(|c| rgb(c, 255)) {
        y.color = c;
    }
    if let Some(b) = settings["background"].as_bool() {
        y.background = b;
    }
    if let Some(c) = settings["background_color"].as_str().and_then(|c| rgb(c, y.background_color[3])) {
        y.background_color = c;
    }
    match settings["position"].as_str() {
        Some("top") => y.anchor = CaptionAnchor::Top,
        Some("middle") => y.anchor = CaptionAnchor::Middle,
        Some("bottom") => y.anchor = CaptionAnchor::Bottom,
        _ => {}
    }
    if let Some(at) = settings["y"].as_f64().filter(|n| n.is_finite()) {
        y.y = Some((at as f32).clamp(0.05, 0.95));
    }
    y
}

/// Vertical shorts (History Shorts rule, restored 2026-11-05): with no `y`, `position` or dramatic style, one caption
/// height for the whole short (it never moves), below every speaker face on screen (face boxes from the footage log's
/// face tags, as `shot.frame` and the popups read them), inside the lower third and above the platform buttons
/// (the bottom [`PLATFORM_BAND`] of the frame). Without face analysis: [`VERTICAL_Y`]. Returns the height (share of
/// the frame, the caption block's centre) and a templated note for the summary.
fn vertical_y(s: &Session, log: Option<&Value>, settings: &Value) -> Option<(f64, String)> {
    let q = s.active_sequence()?;
    let (w, h) = (f64::from(q.settings.width), f64::from(q.settings.height));
    if h <= w || !settings["y"].is_null() || !settings["position"].is_null() || dramatic(settings) {
        return None;
    }
    let style = caption_style(s, settings);
    let kit_lines = super::show_library::style_kit(s).and_then(|k| k["captions"]["lines"].as_u64());
    let lines = settings["lines"].as_u64().or(kit_lines).unwrap_or(2).clamp(1, 4) as f64;
    let box_h = f64::from(style.size) * h / 1080.0 * 1.25 * lines / h;
    let faces = super::graphic_steps::face_boxes(s, log, Tick::ZERO, q.duration()).unwrap_or_default();
    let lowest = faces.iter().map(|f| (f[1] + f[3]) / h).filter(|b| b.is_finite()).fold(None, |m: Option<f64>, b| Some(m.map_or(b, |m| m.max(b))));
    let y = clear_of_faces(lowest, box_h);
    let note = match lowest {
        None => format!("Captions sit {:.0} % down the frame (no face analysis).", y * 100.0),
        Some(b) if y - box_h / 2.0 < b => {
            format!("Captions sit {:.0} % down the frame, as low as the platform buttons allow; a face reaches lower.", y * 100.0)
        }
        Some(_) => format!("Captions sit {:.0} % down the frame, below the speaker's face in every shot.", y * 100.0),
    };
    Some((y, note))
}
/// Captions on a vertical frame stay above this bottom share (platform buttons and text).
const PLATFORM_BAND: f64 = 0.10;
/// The caption height on a vertical frame without face analysis.
const VERTICAL_Y: f64 = 0.78;
/// The caption block's centre (share of the frame height) for a block `box_h` tall: as high as possible inside the
/// lower third with its top below `lowest` (the lowest face bottom) plus 1 %, never into the platform band.
fn clear_of_faces(lowest: Option<f64>, box_h: f64) -> f64 {
    let Some(face) = lowest else { return VERTICAL_Y };
    let (top, bottom) = (2.0 / 3.0, 1.0 - PLATFORM_BAND);
    let highest = top + box_h / 2.0;
    let lowest_ok = (bottom - box_h / 2.0).max(highest);
    (face + 0.01 + box_h / 2.0).clamp(highest, lowest_ok).clamp(0.05, 0.95)
}

/// Dramatic captions are this many times the episode caption size; a key phrase this many times more again.
const DRAMATIC_SCALE: f32 = 2.2;
const KEY_PHRASE_SCALE: f32 = 1.3;
/// A word this long (letters) or longer makes its dramatic cue a key phrase.
const KEY_WORD: usize = 7;
fn dramatic(settings: &Value) -> bool {
    settings["style"] == "dramatic"
}

struct Cue {
    start: Tick,
    end: Tick,
    text: String,
    speaker: Option<String>,
    /// A dramatic key phrase: drawn bigger, its longest word in bold.
    key: bool,
    spot: Spot,
}

/// Where a caption block sits. Captions keep one size everywhere and normally one box ([`Spot::Box`]). Product decision:
/// two exceptions to "captions never move" (screen layout spec section 6, 2026-11-05):
/// - [`Spot::Half`]: in a two-shot (a clip on an "AB: <camera>" track on) the block sits under the person speaking,
///   centred in their half of the visible area and wrapped to it, at the normal box's height.
/// - [`Spot::Low`]: over a full-screen visual (chart, map, full-frame B-roll) the block sits bottom centre of the whole
///   frame, `captions.low_margin` (else [`LOW_CAPTION_MARGIN`]) above its bottom, clear of the chart.
///
/// Lecture boards (product decision, 2026-11-06): while a `half_right` graphic is up the speaker sits in the left half, so a block
/// whose first word starts under it is a [`Spot::Half`] of the left half of the visible area.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Spot {
    Box,
    /// The speaker's half of the visible area, sequence pixels.
    Half(Rect),
    Low,
}

/// Space under a low caption (over a full-screen visual), as a share of the frame height.
pub const LOW_CAPTION_MARGIN: f64 = 0.02;

/// The top of the strip a low caption of the default size and line count may cover, as a share of the frame height
/// (a quarter line of padding above the box). Charts and map credits stay above it.
// ponytail: default caption size and lines; a show with bigger captions needs the kit passed to the chart layout.
pub fn low_caption_top() -> f64 {
    1.0 - LOW_CAPTION_MARGIN - (CAPTION_LINES * 1.25 + 0.25) * CAPTION_SIZE_PX / 1080.0
}

/// What decides a block's [`Spot`] on the open sequence: full-screen visuals, two-shot clips, and which camera shows
/// which speaker (the solo "A: "/"B: " camera on most while they talk).
struct Spots {
    visible: Rect,
    low: Vec<TimeRange>,
    /// Half-right graphics (lecture boards): the speaker is in the left half.
    boards: Vec<TimeRange>,
    /// Two-shot clips: time, camera, picture centre x.
    two: Vec<(TimeRange, String, f64)>,
    cameras: BTreeMap<String, String>,
}

impl Spots {
    /// None (every block in the box) for dramatic, placed (`y`, `position`) or reserved captions and vertical frames.
    fn of(s: &Session, words: &[SeqWord], settings: &Value) -> Option<Spots> {
        let q = s.active_sequence()?;
        let kit = super::show_library::style_kit(s).unwrap_or_default();
        if dramatic(settings)
            || !settings["y"].is_null()
            || !settings["position"].is_null()
            || settings["reserve"].is_object()
            || kit["captions"]["reserve"].is_object()
            || q.settings.height > q.settings.width
        {
            return None;
        }
        let (mut low, mut solo, mut two, mut boards) = (vec![], vec![], vec![], vec![]);
        for t in &q.video_tracks {
            for it in t.items.iter().filter(|it| it.enabled) {
                if let Some(cam) = t.name.strip_prefix("AB: ") {
                    let x = it.effect("motion").and_then(|m| m.param("position")).and_then(|p| p.value.as_vec2()).map_or(f64::NAN, |v| v.x);
                    two.push((it.range(), cam.to_string(), x));
                } else if let Some(cam) = t.name.strip_prefix("A: ").or_else(|| t.name.strip_prefix("B: ")) {
                    solo.push((it.range(), cam));
                } else if super::screen_layout::half_right(s, it) {
                    boards.push(it.range());
                } else if role_of(s, q, it.id) == Some(Role::Visual) {
                    low.push(it.range());
                }
            }
        }
        let mut votes: BTreeMap<(&str, &str), usize> = BTreeMap::new();
        for w in words {
            if let (Some(who), Some((_, cam))) = (w.speaker.as_deref(), solo.iter().find(|(r, _)| r.contains(w.start))) {
                *votes.entry((who, *cam)).or_default() += 1;
            }
        }
        let mut cameras: BTreeMap<String, (String, usize)> = BTreeMap::new();
        for ((who, cam), n) in votes {
            if cameras.get(who).is_none_or(|(_, m)| n > *m) {
                cameras.insert(who.to_string(), (cam.to_string(), n));
            }
        }
        let cameras = cameras.into_iter().map(|(who, (cam, _))| (who, cam)).collect();
        Some(Spots { visible: zones(s, q).visible, low, boards, two, cameras })
    }

    fn at(&self, w: &SeqWord) -> Spot {
        if self.boards.iter().any(|r| r.contains(w.start)) {
            let [vx, vy, vw, vh] = self.visible;
            return Spot::Half([vx, vy, vw / 2.0, vh]);
        }
        if self.low.iter().any(|r| r.contains(w.start)) {
            return Spot::Low;
        }
        let cam = w.speaker.as_ref().and_then(|who| self.cameras.get(who));
        let Some(x) = self.two.iter().find(|(r, c, _)| Some(c) == cam && r.contains(w.start)).map(|t| t.2).filter(|x| x.is_finite()) else {
            return Spot::Box;
        };
        // The composed two-up splits the visible width at its middle (`graph_picture::compose_two_up`).
        let [vx, vy, vw, vh] = self.visible;
        Spot::Half(if x < vx + vw / 2.0 { [vx, vy, vw / 2.0, vh] } else { [vx + vw / 2.0, vy, vw / 2.0, vh] })
    }
}

/// The caption's own placement for `spot`, over the track `style`, on a `frame` of sequence pixels.
fn spot_override(spot: Spot, style: &CaptionStyle, frame: [f64; 2], low_margin: f64) -> CaptionStyleOverride {
    let px = |v: f64| (v * 1080.0 / frame[1].max(1.0)).clamp(0.0, 4096.0) as f32;
    match spot {
        Spot::Box => CaptionStyleOverride::default(),
        Spot::Half([x, _, w, _]) => {
            CaptionStyleOverride { reserve: Some(CaptionReserve { left_px: px(x), right_px: px(frame[0] - x - w), ..style.reserve }), ..Default::default() }
        }
        Spot::Low => CaptionStyleOverride { reserve: Some(CaptionReserve::default()), margin: Some(low_margin as f32), ..Default::default() },
    }
}

/// The show's low caption margin (`captions.low_margin`, share of the frame height), else [`LOW_CAPTION_MARGIN`].
fn low_margin(s: &Session) -> f64 {
    let kit = super::show_library::style_kit(s).unwrap_or_default();
    kit["captions"]["low_margin"].as_f64().filter(|v| (0.0..=0.2).contains(v)).unwrap_or(LOW_CAPTION_MARGIN)
}

/// Words a cleanup cut may skip inside one caption; a bigger jump is another soundbite.
const MAX_SKIPPED_WORDS: usize = 12;

/// Characters per line that fit the caption box (or a two-shot half, [`Spot::Half`]: its width less the 10 % the
/// caption renderer keeps free): the width (px at 1080 lines) over an average glyph of 0.55 of the font size (0.65 in
/// capitals).
fn box_chars(s: &Session, style: &CaptionStyle, upper: bool, spot: Spot) -> usize {
    let Some(q) = s.active_sequence() else { return CaptionRules::default().max_chars };
    let z = zones(s, q);
    // The box's share of the visible width, applied to the track's own reserve (a step's `reserve` setting replaces
    // the screen layout's visible area, e.g. full width for a show whose sidebar is not on this sequence).
    let share = z.caption_box[2] / z.visible[2].max(1.0);
    let boxed = (z.frame[0] * 1080.0 / z.frame[1] - f64::from(style.reserve.left_px) - f64::from(style.reserve.right_px)).max(1.0) * share;
    let width = if let Spot::Half(r) = spot { r[2] * 0.9 * 1080.0 / z.frame[1] } else { boxed };
    (width / (f64::from(style.size.max(4.0)) * if upper { 0.65 } else { 0.55 })).clamp(10.0, 200.0) as usize
}

/// Cues from the transcript, in the fixed caption box: lines of `max_chars` (else what fits the box), `lines` (else
/// the show's `captions.lines`, else 2). Dramatic: short phrases (one line of at most 16 characters); a phrase with a
/// word of [`KEY_WORD`] letters or more is a key phrase, its longest word in bold. A cue's minimum duration never
/// runs into the next one.
fn cues(s: &Session, words: &[SeqWord], settings: &Value, style: &CaptionStyle) -> Vec<Cue> {
    let d = CaptionRules::default();
    let upper = settings["uppercase"] == true;
    let kit_lines = super::show_library::style_kit(s).and_then(|k| k["captions"]["lines"].as_u64());
    let drama = dramatic(settings);
    let rules = |spot: Spot| {
        let set = settings["max_chars"].as_u64().map(|n| n.clamp(10, 200) as usize);
        let fits = box_chars(s, style, upper, spot);
        CaptionRules {
            max_chars: match (set, spot) {
                (Some(n), Spot::Half(_)) => n.min(fits),
                (Some(n), _) => n,
                (None, _) if drama => 16,
                (None, _) => fits,
            },
            lines: settings["lines"].as_u64().or(kit_lines).map_or(if drama { 1 } else { d.lines }, |n| n.clamp(1, 4) as usize),
            ..d.clone()
        }
    };
    // `section`: only the words starting inside it (sequence seconds), e.g. the intro for dramatic captions.
    let from = settings["section"]["start"].as_f64().filter(|n| n.is_finite()).map_or(Tick::ZERO, Tick::from_seconds_f64);
    let to = settings["section"]["end"].as_f64().filter(|n| n.is_finite()).map(Tick::from_seconds_f64);
    let words: Vec<SeqWord> = words.iter().filter(|w| w.start >= from && to.is_none_or(|t| w.start < t)).cloned().collect();
    let words = words.as_slice();
    let place = Spots::of(s, words, settings);
    let spots: Vec<Spot> = words.iter().map(|w| place.as_ref().map_or(Spot::Box, |p| p.at(w))).collect();
    let mut blocks = vec![];
    let mut a = 0;
    while a < words.len() {
        // A cue never joins two soundbites: it ends where the next word is not near the previous one in its recording
        // (another recording, or more than a dozen words skipped, as between a teaser's moments). Cleanup cuts of a
        // few filler words stay inside one cue. Nor does it straddle a move of the caption (a shot change into or out
        // of a two-shot or a full-screen visual).
        let joined = |k: usize| match (words.get(k.wrapping_sub(1)), words.get(k)) {
            (Some(p), Some(w)) => p.item == w.item && w.index > p.index && w.index - p.index <= MAX_SKIPPED_WORDS && spots.get(k - 1) == spots.get(k),
            _ => false,
        };
        let len = words.get(a..).map_or(0, |rest| rest.iter().enumerate().take_while(|(k, _)| *k == 0 || joined(a + k)).count()).max(1);
        let run = words.get(a..a + len).unwrap_or_default();
        let spot = spots.get(a).copied().unwrap_or(Spot::Box);
        blocks.extend(caption_blocks(run, &rules(spot), s.sequence_rate()).into_iter().map(|mut b| {
            b.words = b.words.start + a..b.words.end + a;
            (b, spot)
        }));
        a += len;
    }
    let next: Vec<Tick> = blocks.iter().skip(1).map(|b| b.0.start).collect();
    for ((b, _), n) in blocks.iter_mut().zip(next) {
        b.end = b.end.min(n);
    }
    blocks.retain(|(b, _)| b.end > b.start);
    let highlight = settings["highlight_words"].as_bool().unwrap_or(false);
    let rate = s.sequence_rate();
    let mut out = vec![];
    for (mut b, spot) in blocks {
        if upper {
            b.text = b.text.to_uppercase();
        }
        let lines: Vec<Vec<&str>> = b.text.split('\n').map(|l| l.split(' ').filter(|t| !t.is_empty()).collect()).collect();
        let n = lines.iter().map(Vec::len).sum::<usize>();
        if drama {
            // ponytail: "stressed" = the longest word; real emphasis from the audio can replace this later.
            let letters = |t: &str| t.chars().filter(|c| c.is_alphanumeric()).count();
            let longest = lines.iter().flatten().copied().max_by_key(|t| letters(t)).unwrap_or("");
            let key = letters(longest) >= KEY_WORD && !highlight;
            let text = if key {
                lines
                    .iter()
                    .map(|l| l.iter().map(|t| if *t == longest { format!("<b>{t}</b>") } else { (*t).to_string() }).collect::<Vec<_>>().join(" "))
                    .collect::<Vec<_>>()
                    .join("\n")
            } else {
                b.text.clone()
            };
            out.push(Cue { start: b.start, end: b.end, text, speaker: b.speaker.clone(), key, spot });
            continue;
        }
        if !highlight || n != b.words.len() {
            out.push(Cue { start: b.start, end: b.end, text: b.text.clone(), speaker: b.speaker.clone(), key: false, spot });
            continue;
        }
        // One cue per word: word k from its (frame-snapped) start to the next word's, its token in bold.
        let starts: Vec<Tick> =
            (0..n).map(|k| if k == 0 { b.start } else { words.get(b.words.start + k).map_or(b.end, |w| rate.snap(w.start).clamp(b.start, b.end)) }).collect();
        for k in 0..n {
            let (start, end) = (starts.get(k).copied().unwrap_or(b.end), starts.get(k + 1).copied().unwrap_or(b.end));
            if end <= start {
                continue;
            }
            let mut i = 0;
            let text = lines
                .iter()
                .map(|line| {
                    line.iter()
                        .map(|t| {
                            i += 1;
                            if i - 1 == k { format!("<b>{t}</b>") } else { (*t).to_string() }
                        })
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .collect::<Vec<_>>()
                .join("\n");
            out.push(Cue { start, end, text, speaker: b.speaker.clone(), key: false, spot });
        }
    }
    out
}

fn cue_hash(cues: &[Cue]) -> String {
    let rows: Vec<Value> = cues
        .iter()
        .map(|c| match c.spot {
            Spot::Box => json!([c.start.0, c.end.0, c.text, c.speaker]),
            spot => json!([c.start.0, c.end.0, c.text, c.speaker, format!("{spot:?}")]),
        })
        .collect();
    format!("{:x}", Sha256::digest(serde_json::to_vec(&rows).unwrap_or_default()))
}

fn track_name(settings: &Value) -> String {
    settings["track"].as_str().map(str::trim).filter(|t| !t.is_empty()).unwrap_or("Captions").to_string()
}

/// `captions.add` adapter: the reviewed proposal. Settings: style (`font`, `size`, `color`, `background`,
/// `background_color`, `position`, `y` (block centre as a share of the frame height, in place of `position`),
/// `outline`, `shadow`, `reserve`, `speaker_colors`, `style` standard | dramatic), layout (`max_chars`, `lines`,
/// `highlight_words`, `uppercase`), `section` ({start, end} seconds), `language`, `track` (name). `avoid` is
/// accepted from older workflows and ignored: captions stay in their box, on top of every graphic.
pub fn captions(s: &Session, binding: &Value, settings: &Value) -> Result<Value, Fail> {
    captions_with_faces(s, binding, None, settings)
}

/// [`captions`] with the optional footage log (`footage_log` input): on a vertical sequence the caption height is
/// chosen clear of the speaker's face ([`vertical_y`]) and recorded as the step's `y` in the proposal.
pub fn captions_with_faces(s: &Session, binding: &Value, log: Option<&Value>, settings: &Value) -> Result<Value, Fail> {
    let mut settings = settings.clone();
    let placed = vertical_y(s, log, &settings);
    if let Some((y, _)) = &placed {
        settings["y"] = json!(y);
    }
    let settings = &settings;
    let (words, _) = words_of(s, binding)?;
    let colors = speaker_colors(s, &words, settings)?;
    let style = caption_style(s, settings);
    if words.is_empty() {
        return Err(("missing_input", "The transcript has no words to caption".into()));
    }
    let cues = cues(s, &words, settings, &style);
    let name = track_name(settings);
    let replaces: Vec<u64> = s.active_sequence().map_or(vec![], |q| q.caption_tracks.iter().filter(|t| t.name == name).map(|t| t.id.0).collect());
    let first: Vec<&str> = cues.iter().take(3).map(|c| c.text.as_str()).collect();
    let keys = cues.iter().filter(|c| c.key).count();
    let halves = cues.iter().filter(|c| matches!(c.spot, Spot::Half(_))).count();
    let low = cues.iter().filter(|c| c.spot == Spot::Low).count();
    let moved = match (halves, low) {
        (0, 0) => String::new(),
        _ => format!(" {halves} sit under the speaker in two-shots, {low} sit low over full-screen visuals."),
    };
    Ok(json!({"kind":"captions","binding":binding,"fingerprint":fingerprint(s, &words),"track_name":name,
        "language":settings["language"].as_str().filter(|l| !l.is_empty()).unwrap_or("en"),"replaces":replaces,
        "style":style,"settings":settings,"captions":cues.len(),"captions_sha256":cue_hash(&cues),"first":first,"speaker_colors":colors,
        "summary":format!("{} {}captions on caption track \"{name}\"{}{}{}.", cues.len(), if dramatic(settings) { "dramatic " } else { "" },
            if colors.is_empty() { String::new() } else { format!(", colored by speaker ({})", colors.keys().cloned().collect::<Vec<_>>().join(", ")) },
            if keys == 0 { String::new() } else { format!(", {keys} key phrases drawn bigger") },
            if replaces.is_empty() { "" } else { ", replacing the earlier one" }) + &moved + &placed.map(|p| format!(" {}", p.1)).unwrap_or_default()}))
}

fn apply_captions(work: &mut Session, proposal: &Value) -> crate::Result<Value> {
    let fail = |m: &str| crate::commands::bad("captions.add", m.to_string());
    let (words, _) = words_of(work, &proposal["binding"]).map_err(|(_, m)| fail(&m))?;
    let style: CaptionStyle = serde_json::from_value(proposal["style"].clone()).map_err(|e| fail(&e.to_string()))?;
    let cues = cues(work, &words, &proposal["settings"], &style);
    if fingerprint(work, &words) != proposal["fingerprint"].as_str().unwrap_or("") || proposal["captions_sha256"].as_str() != Some(cue_hash(&cues).as_str()) {
        return Err(fail("The transcript or timeline changed since review; run the step again"));
    }
    let colors: BTreeMap<String, [u8; 4]> = serde_json::from_value(proposal["speaker_colors"].clone()).unwrap_or_default();
    let replaces: Vec<u64> = proposal["replaces"].as_array().into_iter().flatten().filter_map(Value::as_u64).collect();
    let (name, language) = (proposal["track_name"].as_str().unwrap_or("Captions").to_string(), proposal["language"].as_str().unwrap_or("en").to_string());
    let n = cues.len();
    let frame = work.active_sequence().map_or([1920.0, 1080.0], |q| [f64::from(q.settings.width.max(1)), f64::from(q.settings.height.max(1))]);
    let low = low_margin(work);
    let track = work.edit_sequence("Add captions", |q, ctx, st| {
        q.caption_tracks.retain(|t| !replaces.contains(&t.id.0));
        let mut t = CaptionTrack::new(TrackId(ctx.alloc()), name, CaptionFormat::default());
        t.language = language;
        t.style = style.clone();
        t.captions = cues
            .into_iter()
            .map(|c| Caption {
                style: CaptionStyleOverride {
                    color: c.speaker.as_ref().and_then(|n| colors.get(n)).copied(),
                    size: c.key.then_some(style.size * KEY_PHRASE_SCALE),
                    ..spot_override(c.spot, &style, frame, low)
                },
                id: ClipId(ctx.alloc()),
                start: c.start,
                duration: c.end - c.start,
                text: c.text,
                cue_id: None,
                settings: String::new(),
                media: vec![],
                speaker: c.speaker,
                words: Vec::new(),
                untimed: false,
            })
            .collect();
        let id = t.id;
        q.caption_tracks.insert(0, t);
        st.caption_selection.clear();
        Ok(id)
    })?;
    Ok(json!({"sequence":proposal["binding"]["sequence"],"track":track.0,"captions":n}))
}

// ---- chapters.find ----

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChapterFile {
    version: u32,
    chapters: Vec<ChapterPick>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChapterPick {
    title: String,
    first_quote: String,
    #[serde(default)]
    occurrence: Option<u32>,
}

/// `chapters.find` adapter: `{"chapters": chapter-list, "proposal": chapter-markers}` (one payload per output port).
pub fn chapters(s: &Session, binding: &Value, settings: &Value) -> Result<Value, Fail> {
    let (words, duration) = words_of(s, binding)?;
    let (file, path, sha256) = decision::<ChapterFile>(s, &words, settings)?;
    if file.version != 1 {
        return Err(("decision", format!("Unsupported chapters version {}", file.version)));
    }
    let min = settings["min_chapters"].as_u64().unwrap_or(3) as usize;
    let max = (settings["max_chapters"].as_u64().unwrap_or(12) as usize).max(min);
    let min_len = settings["min_minutes"].as_f64().unwrap_or(2.0) * 60.0;
    let rate = s.sequence_rate();
    let all = TimeRange::from_bounds(Tick::ZERO, duration);
    let mut problems = vec![];
    if !(min..=max).contains(&file.chapters.len()) {
        problems.push(format!("- {} chapters; write {min} to {max}", file.chapters.len()));
    }
    let mut found: Vec<(Tick, &ChapterPick, Value)> = vec![];
    for (i, c) in file.chapters.iter().enumerate() {
        let title = c.title.trim();
        if title.is_empty() || title.chars().count() > MAX_TITLE_CHARS || title.contains('\n') {
            problems.push(format!("- chapter {}: the title must be one line of 1 to {MAX_TITLE_CHARS} characters", i + 1));
        }
        let r = MomentRef { quote: c.first_quote.clone(), occurrence: c.occurrence, near_seconds: None, edge: None };
        match moment_ref::resolve(&words, all, &r, Edge::Start, rate, Tolerances::default()) {
            Ok(point) => found.push((point.at, c, point.report)),
            Err(report) => problems.push(format!("- chapter {}: {}", i + 1, moment_ref::describe_failure(&report))),
        }
    }
    for pair in found.windows(2) {
        if let [a, b] = pair
            && b.0 <= a.0
        {
            problems.push(format!("- \"{}\" does not come after \"{}\"; list chapters in order", b.1.title.trim(), a.1.title.trim()));
        }
    }
    if let Some((first, c, _)) = found.first()
        && first.seconds() - words.first().map_or(0.0, |w| w.start.seconds()) > COVER_SECONDS
    {
        problems.push(format!(
            "- the first chapter (\"{}\") starts {:.0} s in; start it within {COVER_SECONDS:.0} s of the first words",
            c.title.trim(),
            first.seconds()
        ));
    }
    let ends: Vec<Tick> = found.iter().skip(1).map(|f| f.0).chain([duration]).collect();
    for ((start, c, _), end) in found.iter().zip(&ends) {
        if end.seconds() - start.seconds() < min_len && *end > *start {
            problems.push(format!(
                "- \"{}\" lasts {:.1} min; chapters last at least {:.1} min",
                c.title.trim(),
                (end.seconds() - start.seconds()) / 60.0,
                min_len / 60.0
            ));
        }
    }
    if !problems.is_empty() {
        return Err(rejected("chapters", problems));
    }
    let list: Vec<Value> = found
        .iter()
        .zip(&ends)
        .map(|((at, c, report), end)| {
            json!({"title":c.title.trim(),"start_seconds":at.seconds(),"end_seconds":end.seconds(),"quote":report["matched"],"timecode":report["timecode"]})
        })
        .collect();
    let artifact = json!({"version":1,"binding":binding,"path":path,"sha256":sha256,"fingerprint":settings["decided_for"],
        "duration_seconds":duration.seconds(),"chapters":list});
    let q = s.active_sequence().ok_or(("missing_input", "Open a sequence".to_string()))?;
    let earlier: Vec<Value> = q
        .markers
        .iter()
        .filter(|m| m.kind == MarkerKind::Chapter && m.comment == CHAPTER_COMMENT)
        .map(|m| json!({"id":"markers.clearCurrent","params":{"marker":m.id.0}}))
        .collect();
    let replaced = earlier.len();
    let commands: Vec<Value> = earlier
        .into_iter()
        .chain(found.iter().map(|(at, c, _)| json!({"id":"markers.addChapter","params":{"time":at.0,"name":c.title.trim(),"comment":CHAPTER_COMMENT}})))
        .collect();
    let proposal = json!({"kind":"chapter-markers","binding":binding,"path":artifact["path"],"sha256":artifact["sha256"],"chapters":artifact["chapters"],
        "commands":commands,"summary":format!("Chapter markers: {}{}.", found.len(), if replaced > 0 { format!(" (replacing {replaced})") } else { String::new() })});
    let mut work = crate::podcast_assistant::snapshot(s);
    run(&mut work, &proposal).map_err(|e| ("decision_check", format!("The chapter markers cannot be added: {e}")))?;
    Ok(json!({"chapters":artifact,"proposal":proposal}))
}

/// Run a proposal's commands, refusing anything outside [`CHAPTER_EMITS`] or the audited project edits.
fn run(work: &mut Session, proposal: &Value) -> crate::Result<()> {
    for c in proposal["commands"].as_array().into_iter().flatten() {
        let id = c["id"].as_str().unwrap_or("");
        if !CHAPTER_EMITS.contains(&id) || !crate::podcast_assistant::project_edit(id) {
            return Err(crate::commands::bad("chapters.find", format!("`{id}` is not an allowed editor action")));
        }
        crate::assistant_parameters::validate_proposal(id, &c["params"])?;
        work.execute(id, c["params"].clone())?;
    }
    Ok(())
}

/// `native.apply` arm for [`KINDS`]: build the reviewed result in the candidate session.
pub fn apply(work: &mut Session, proposal: &Value) -> crate::Result<Value> {
    if proposal["kind"] == "captions" {
        return apply_captions(work, proposal);
    }
    run(work, proposal)?;
    Ok(json!({"sequence":proposal["binding"]["sequence"],"chapters":proposal["chapters"].as_array().map_or(0, Vec::len),"sha256":proposal["sha256"]}))
}

// ---- text.write ----

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TextFile {
    version: u32,
    kind: String,
    items: Vec<TextItem>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TextItem {
    text: String,
    #[serde(default)]
    names: Vec<String>,
}

/// `m:ss` or `h:mm:ss`, whole seconds.
pub fn clock(seconds: f64) -> String {
    let t = seconds.max(0.0).floor() as u64;
    if t >= 3600 { format!("{}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60) } else { format!("{}:{:02}", t / 60, t % 60) }
}

/// Every `m:ss` / `h:mm:ss` clock time in `text`, as whole seconds.
fn clock_times(text: &str) -> Vec<u64> {
    text.split(|c: char| !(c.is_ascii_digit() || c == ':'))
        .filter_map(|token| {
            let parts: Vec<&str> = token.trim_matches(':').split(':').collect();
            let valid = (2..=3).contains(&parts.len())
                && parts.iter().all(|p| !p.is_empty() && p.len() <= 2)
                && parts.get(1..).unwrap_or(&[]).iter().all(|p| p.len() == 2 && p.parse::<u64>().is_ok_and(|n| n < 60));
            valid.then(|| parts.iter().try_fold(0u64, |sum, p| p.parse::<u64>().ok().map(|n| sum * 60 + n))).flatten()
        })
        .collect()
}

/// `text.write` adapter. `step` names the written file.
pub fn text(s: &Session, binding: &Value, chapters: &Value, settings: &Value, step: &str) -> Result<Value, Fail> {
    let (words, _) = words_of(s, binding)?;
    let kind = settings["kind"].as_str().unwrap_or("");
    let list = chapters["chapters"].as_array().ok_or(("missing_input", "The chapters input has no chapter list".to_string()))?;
    let starts: BTreeSet<u64> = list.iter().filter_map(|c| c["start_seconds"].as_f64()).map(|t| t.max(0.0).floor() as u64).collect();
    let mut result = json!({"version":1,"kind":kind,"chapters_sha256":chapters["sha256"]});
    let items: Vec<String> = if kind == "chapter_list" {
        vec![
            list.iter()
                .map(|c| format!("{} {}", clock(c["start_seconds"].as_f64().unwrap_or(0.0)), c["title"].as_str().unwrap_or("")))
                .collect::<Vec<_>>()
                .join("\n"),
        ]
    } else {
        let (file, path, sha256) = decision::<TextFile>(s, &words, settings)?;
        let count = settings["count"].as_u64().unwrap_or(if kind == "titles" { 3 } else { 1 }) as usize;
        let max_chars = settings["max_chars"].as_u64().unwrap_or(if kind == "titles" { 100 } else { 5000 }) as usize;
        let known = names(&words, settings);
        let mut problems = vec![];
        if file.version != 1 || file.kind != kind {
            problems.push(format!("- write version 1 and kind \"{kind}\""));
        }
        if file.items.len() != count {
            problems.push(format!("- {} items; write exactly {count}", file.items.len()));
        }
        for (i, item) in file.items.iter().enumerate() {
            let n = item.text.trim().chars().count();
            if n == 0 || n > max_chars {
                problems.push(format!("- item {}: {n} characters; write 1 to {max_chars}", i + 1));
            }
            for t in clock_times(&item.text).into_iter().filter(|t| !starts.contains(t)) {
                problems.push(format!("- item {}: {} is not a chapter start; use only the chapter times given", i + 1, clock(t as f64)));
            }
            for name in &item.names {
                if !known.contains(name) {
                    problems.push(format!("- item {}: \"{name}\" is not a known name; use only the names given", i + 1));
                } else if !item.text.contains(name.as_str()) {
                    problems.push(format!("- item {}: declares \"{name}\" but the text does not name them", i + 1));
                }
            }
        }
        if !problems.is_empty() {
            return Err(rejected("texts", problems));
        }
        result["path"] = json!(path);
        result["sha256"] = json!(sha256);
        file.items.into_iter().map(|i| i.text.trim().to_string()).collect()
    };
    if let Some(project) = s.path.as_deref() {
        let dir = PathBuf::from(format!("{project}.texts"));
        let file = dir.join(format!("{step}-{kind}.txt"));
        let body = items.join(if kind == "titles" { "\n" } else { "\n\n" }) + "\n";
        std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&file, body)).map_err(|e| ("text_io", format!("{}: {e}", file.display())))?;
        result["file"] = json!(file);
    }
    result["items"] = json!(items);
    Ok(result)
}

#[cfg(test)]
mod cue_tests {
    use super::*;
    use assembly_project::{ClipId, ItemId};

    /// Two soundbites back to back (a teaser): the second starts 40 words later in the same recording, so no cue
    /// holds words of both; a cleanup cut of three filler words stays inside one cue.
    #[test]
    fn a_cue_never_joins_two_soundbites() {
        let word = |text: &str, at: f64, index: usize| SeqWord {
            text: text.into(),
            start: Tick::from_seconds_f64(at),
            end: Tick::from_seconds_f64(at + 0.3),
            clip: ClipId(1),
            item: ItemId(7),
            index,
            track: 0,
            speaker: None,
            confidence: 1.0,
        };
        let words =
            [word("oil's", 0.0, 10), word("mispriced", 0.4, 11), word("right", 0.8, 15), word("now.", 1.2, 16), word("sides.", 1.6, 56), word("And", 2.0, 57)];
        let cues = cues(&Session::default(), &words, &json!({"max_chars":42,"lines":2}), &CaptionStyle::default());
        let texts: Vec<String> = cues.iter().map(|c| c.text.replace('\n', " ")).collect();
        assert_eq!(texts, ["oil's mispriced right now.", "sides. And"], "{texts:?}");
    }

    /// Vertical captions: as high as the lower third allows below the lowest face, never into the platform band.
    #[test]
    fn vertical_captions_sit_below_the_lowest_face() {
        let b = 0.06;
        assert_eq!(clear_of_faces(None, b), VERTICAL_Y);
        // Faces high in the frame: the top of the lower third.
        assert!((clear_of_faces(Some(0.40), b) - (2.0 / 3.0 + 0.03)).abs() < 1e-9);
        // A face ending at 72 %: the box top 1 % under it.
        assert!((clear_of_faces(Some(0.72), b) - 0.76).abs() < 1e-9);
        // A face reaching 95 %: as low as the platform band allows.
        assert!((clear_of_faces(Some(0.95), b) - 0.87).abs() < 1e-9);
    }

    /// product decision, 2026-11-05: in a two-shot a caption sits centred under the person speaking, inside their half; in a solo
    /// shot it keeps the normal box; over a full-screen chart it sits low on the frame. Same size everywhere.
    #[test]
    fn captions_sit_under_the_speaker_in_two_shots_and_low_over_full_screen_charts() {
        use assembly_project::{ParamValue, Track, TrackId, TrackKind};
        let mut s = Session::default();
        s.open_test_fixture().unwrap();
        let sec = Tick::from_seconds_f64;
        s.edit("Stacked cameras", |p, st| {
            let q = p.sequence_mut(st.active_sequence.unwrap()).unwrap();
            (q.settings.width, q.settings.height) = (1920, 1080);
            let base = q.video_tracks.iter().flat_map(|t| &t.items).next().unwrap().clone();
            let track = |id: u64, name: &str, at: f64, x: f64| {
                let mut c = base.clone();
                (c.id, c.start, c.duration, c.link, c.group, c.enabled) = (ClipId(id + 100), sec(at), sec(2.0), None, None, true);
                c.effects = assembly_project::effect::intrinsic_video();
                let m = c.effects.iter_mut().find(|e| e.effect == "motion").unwrap();
                m.param_mut("position").unwrap().value = ParamValue::Vec2(assembly_geom::Vec2::new(x, 540.0));
                let mut t = Track::new(TrackId(id), TrackKind::Video, name.into());
                t.items.push(c);
                t
            };
            q.video_tracks = vec![
                track(9001, "A: Host cam", 0.0, 960.0),
                track(9002, "B: Guest cam", 2.0, 960.0),
                track(9003, "AB: Host cam", 4.0, 400.0),
                track(9004, "AB: Guest cam", 4.0, 1400.0),
            ];
            Ok(())
        })
        .unwrap();
        let scene = json!({"version":1,"width":1920,"height":1080,"fps":30,"duration":2.0,"source":{"layout":"full_screen"},"layers":[
            {"key":"bg","name":"Background","kind":"rect","rect":[1920,1080],"position":[960,540],"fill":[0,0,0,1]}]});
        s.execute("podcast.graphic.importScene", json!({"scene":scene,"name":"Chart","time":sec(6.0).0})).unwrap();
        let mut index = 0;
        let mut words = vec![];
        for (who, at, n) in [("Host", 0.2, 3), ("Guest", 2.2, 3), ("Host", 4.1, 9), ("Guest", 5.2, 3), ("Host", 6.2, 3)] {
            for k in 0..n {
                index += 1;
                let start = at + k as f64 * 0.08;
                words.push(SeqWord {
                    text: "petroleum".into(),
                    start: sec(start),
                    end: sec(start + 0.07),
                    clip: ClipId(1),
                    item: assembly_project::ItemId(7),
                    index,
                    track: 0,
                    speaker: Some(who.into()),
                    confidence: 1.0,
                });
            }
        }
        let settings = json!({});
        let style = caption_style(&s, &settings);
        let cues = cues(&s, &words, &settings, &style);
        let drawn = |at: f64| {
            let c = cues.iter().find(|c| c.start <= sec(at) && sec(at) < c.end).unwrap();
            let cap = Caption {
                style: spot_override(c.spot, &style, [1920.0, 1080.0], LOW_CAPTION_MARGIN),
                id: ClipId(1),
                start: c.start,
                duration: c.end - c.start,
                text: c.text.clone(),
                cue_id: None,
                settings: String::new(),
                media: vec![],
                speaker: None,
                words: Vec::new(),
                untimed: false,
            };
            let o = assembly_captions::burn::render_caption(&cap, &style, 1920, 1080).unwrap();
            (c.spot, [o.x as f64, o.y as f64, o.w as f64, o.h as f64])
        };
        let (solo, b) = drawn(0.3);
        assert_eq!(solo, Spot::Box);
        assert!((b[0] + b[2] / 2.0 - 960.0).abs() < 4.0, "solo: bottom centre {b:?}");
        assert_eq!(drawn(2.3).0, Spot::Box);
        // Host speaking in the two-shot: centred in the left half and inside it, wrapped, same height as the box.
        let (spot, h) = drawn(4.2);
        assert_eq!(spot, Spot::Half([0.0, 0.0, 960.0, 1080.0]));
        assert!(h[0] >= 0.0 && h[0] + h[2] <= 960.0 && (h[0] + h[2] / 2.0 - 480.0).abs() < 4.0, "host: left half {h:?}");
        assert!((h[1] + h[3] - (b[1] + b[3])).abs() < 1.0, "same bottom as the normal box: {h:?} {b:?}");
        let (spot, g) = drawn(5.25);
        assert_eq!(spot, Spot::Half([960.0, 0.0, 960.0, 1080.0]));
        assert!(g[0] >= 960.0 && g[0] + g[2] <= 1920.0 && (g[0] + g[2] / 2.0 - 1440.0).abs() < 4.0, "guest: right half {g:?}");
        // Over the full-screen chart: low, almost touching the bottom, never into the chart's strip.
        let (spot, l) = drawn(6.3);
        assert_eq!(spot, Spot::Low);
        assert!(l[1] + l[3] > b[1] + b[3] + 20.0 && l[1] + l[3] <= 1080.0, "low: {l:?} vs box {b:?}");
        assert!(l[1] >= 1080.0 * low_caption_top() - 1.0, "inside the strip charts keep free: {l:?}");
    }
}
