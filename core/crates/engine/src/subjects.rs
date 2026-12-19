//! Follow a subject (`subject.*`, 2026-11-27): "put a name tag on the guy on the left", "zoom in on the ball".
//!
//! - `subject.find` lists what is in a clip's frame (people, faces, salient objects, cats and dogs) with where each is
//!   ("left", "right", "middle"), from the system's finder (`assembly_media::subjects`: Apple Vision on macOS).
//! - `subject.track` picks one from plain words ("the person on the left", "the biggest face"), a box or a point,
//!   follows it forward and backward through the clip (the system's object tracker; a person is re-found by the
//!   people detector every frame so the box does not drift; without a system follower the engine's own point
//!   tracker), and stores the boxes on the clip's media (`appa.subject.<name>` metadata, media time: every clip of
//!   that media can use it). It stops at a cut, a whip pan or when the subject is lost and reports those gaps.
//! - `subject.pin` makes a clip above (a title, a graphic, a photo) follow the subject: Motion Position keyframes on
//!   that clip, thinned so they stay editable. `subject.label` makes a text label over the subject and pins it.
//!   `subject.zoom` punches in on the subject: Motion Scale and Position keyframes on the video clip itself.
//!
//! The three that change clips track first when the subject has no stored track; each is one undo step.
use assembly_geom::Vec2;
use assembly_media::subjects::{Found, Look};
use assembly_project::{ClipId, ItemId, ItemKind, ParamValue, Sequence, TrackItem, TrackKind};
use assembly_time::Tick;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, always, bad, bool_p, clip_p, f64_p, has_seq, str_p, time_p};
use crate::{EngineError, Result, Session};

type Run = fn(&mut Session, &Value) -> Result<Value>;

/// How far (sequence px) the thinned keyframes may stray from the per-frame path.
const KEY_TOLERANCE: f64 = 2.5;
/// Metadata key prefix of stored tracks on a media item.
pub const KEY: &str = "appa.subject.";
/// Width frames are decoded at for finding and following.
const WIDTH: f64 = 640.0;
/// The most frames one track follows (about 33 minutes at 30 fps).
const MAX_FRAMES: usize = 60_000;

fn spec(id: &'static str, label: &'static str, params: &'static str, run: Run, journal: bool) -> CommandSpec {
    CommandSpec { id, label, menu: &[], shortcut: None, params, enabled: if journal { has_seq } else { always }, run, journal }
}

pub(crate) fn commands() -> Vec<CommandSpec> {
    vec![
        spec(
            "subject.find",
            "Find Subjects",
            r#"{"clip":id? (default the selected video clip, else the one under the playhead),"time":ticks?|"seconds":s? (default the playhead)} -> {subjects:[{n,kind,where,box:[x,y,w,h] shares of the picture,confidence}], tracks:[stored track names]}; read-only"#,
            find,
            false,
        ),
        spec(
            "subject.track",
            "Track Subject",
            r#"{"subject":words? ("the person on the left", "the biggest face", "the dog"; default the biggest person, else the biggest object),"box":[x,y,w,h]? (shares of the picture: the subject seen in a frame grab),"at":[x,y]? (a point on it, shares),"name":str? (default from the words),"clip":id?,"time":ticks?|"seconds":s? (the frame it is picked on; default the playhead)} -> {name, kind, frames, followed, gaps:[[from,to] timeline s], why}; follows it through the clip and stores the track on the clip's media"#,
            track,
            true,
        ),
        spec(
            "subject.pin",
            "Pin to Subject",
            r#"{"clip":id (the clip that follows: a title, graphic or photo above the video; default the selected one that is not the video),"subject":words?|"name":str? (a stored track; tracked first when missing),"box":[x,y,w,h]?,"at":[x,y]?,"time":ticks?|"seconds":s? (subject.track's, when it tracks first),"video":id? (the clip the subject is in; default the video clip under it),"anchor":"top"|"center"|"bottom"?="center","snap":bool? (true: the graphic's centre goes onto the subject; default false: it keeps where it is and moves with the subject),"offset":[dx,dy]? (sequence px, with snap),"top":px?,"side":px? (with snap: keep the centre this far from the top / the sides),"smooth":frames?=4,"hideGaps":bool?=true (Opacity 0 where the subject is not followed)} -> {keys, gaps}; Motion Position keyframes, editable after"#,
            pin,
            true,
        ),
        spec(
            "subject.label",
            "Label a Subject",
            r#"{"text":str,"subject":words?|"name":str?,"box":[x,y,w,h]?,"at":[x,y]?,"time":ticks?|"seconds":s? (subject.track's, when it tracks first),"clip":id? (the video clip),"size":px? (default 4% of the frame height),"anchor":"top"|"center"|"bottom"?="top"} -> {clip (the new text graphic), keys, gaps}; a text label that follows the subject for the clip"#,
            label,
            true,
        ),
        spec(
            "subject.zoom",
            "Zoom on Subject",
            r#"{"subject":words?|"name":str?,"box":[x,y,w,h]?,"at":[x,y]?,"time":ticks?|"seconds":s? (subject.track's, when it tracks first),"clip":id? (the video clip),"amount":percent?=150,"from":s?,"to":s? (sequence seconds; default the clip),"ease":s?=0.5 (zoom in and out time),"smooth":frames?=8} -> {keys, gaps}; Motion Scale and Position keyframes on the clip, keeping the subject near the centre"#,
            zoom,
            true,
        ),
    ]
}

// ---------------------------------------------------------------- stored tracks

/// One subject's boxes on a media item, one per media frame from `start`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SubjectTrack {
    pub name: String,
    pub words: String,
    pub kind: String,
    /// Media time of the first box.
    pub start: i64,
    /// Media ticks between boxes.
    pub step: i64,
    /// `[x, y, w, h]` shares of the picture; None = not followed there (a gap).
    pub boxes: Vec<Option<[f32; 4]>>,
}

impl SubjectTrack {
    /// The box at media time `mt` (between two boxes: blended); None in a gap or outside the track.
    pub fn box_at(&self, mt: Tick) -> Option<[f32; 4]> {
        if self.step <= 0 {
            return None;
        }
        let f = (mt.0 - self.start) as f64 / self.step as f64;
        if f < -0.5 {
            return None;
        }
        let i = f.floor().max(0.0) as usize;
        let a = (*self.boxes.get(i)?)?;
        let k = (f - i as f64).clamp(0.0, 1.0) as f32;
        match self.boxes.get(i + 1).copied().flatten() {
            Some(b) if k > 0.0 => Some([0, 1, 2, 3].map(|j| a[j] + (b[j] - a[j]) * k)),
            _ => Some(a),
        }
    }
}

fn slug(s: &str) -> String {
    let w: Vec<String> = s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase).collect();
    if w.is_empty() { "subject".into() } else { w.join("-").chars().take(48).collect() }
}

/// The stored tracks of a media item (newest name order).
pub fn stored(s: &Session, item: ItemId) -> Vec<SubjectTrack> {
    let Some(it) = s.project.item(item) else { return Vec::new() };
    it.metadata.iter().filter(|(k, _)| k.starts_with(KEY)).filter_map(|(_, v)| serde_json::from_str(v).ok()).collect()
}

// ---------------------------------------------------------------- the clip and its frames

/// Whether a clip shows footage (not a graphic, adjustment layer, nest or 3D scene).
fn is_footage(s: &Session, c: &TrackItem) -> bool {
    s.project.item(c.item).is_some_and(|i| matches!(i.kind, ItemKind::Media(_) | ItemKind::Subclip { .. }))
}

/// The video clip a command looks at: `key`, else the first selected footage clip, else the topmost footage clip under
/// the playhead.
pub(crate) fn video_clip(s: &Session, p: &Value, key: &str, cmd: &str) -> Result<ClipId> {
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    if let Some(c) = clip_p(p, key) {
        let (_, it) = seq.find_item(c).ok_or_else(|| bad(cmd, format!("no clip {}", c.0)))?;
        return if is_footage(s, it) { Ok(c) } else { Err(bad(cmd, "that clip is not footage")) };
    }
    if let Some(c) = s.state.selection.iter().copied().find(|c| seq.find_item(*c).is_some_and(|(_, it)| is_footage(s, it) && on_video_track(seq, it.id))) {
        return Ok(c);
    }
    let t = s.playhead();
    seq.video_tracks
        .iter()
        .rev()
        .filter_map(|tr| tr.item_at(t))
        .find(|it| is_footage(s, it))
        .map(|it| it.id)
        .ok_or_else(|| bad(cmd, "select a video clip (or put the playhead over one)"))
}

fn on_video_track(seq: &Sequence, c: ClipId) -> bool {
    seq.find_item(c).and_then(|(t, _)| seq.track(t)).is_some_and(|t| t.kind == TrackKind::Video)
}

fn clip_of(s: &Session, c: ClipId) -> Result<TrackItem> {
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    seq.find_item(c).map(|(_, it)| it.clone()).ok_or_else(|| bad("subject", format!("no clip {}", c.0)))
}

/// Decodes a clip's frames small (RGBA8, `WIDTH` wide at most).
struct Frames {
    src: assembly_media::SharedSource,
    scale: f32,
}

impl Frames {
    fn new(s: &Session, it: &TrackItem) -> Result<Self> {
        let src =
            s.job_media(true).source_for(&s.project, it.item, &*s.services).ok_or_else(|| EngineError::Other("the clip has no media to look at".into()))?;
        let size = assembly_render::source_size(&s.project, it.item).ok_or_else(|| bad("subject", "the clip has no picture"))?;
        Ok(Self { src, scale: (WIDTH / size.0.max(1) as f64).min(1.0) as f32 })
    }
    fn at(&self, mt: Tick) -> Option<(Vec<u8>, u32, u32)> {
        let f = self.src.video_frame(assembly_media::FrameRequest { time: mt, scale: self.scale }).ok()?;
        (f.width > 0 && f.height > 0).then(|| (f.to_rgba8(), f.width, f.height))
    }
}

// ---------------------------------------------------------------- finding

fn center(r: &[f32; 4]) -> (f32, f32) {
    (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0)
}

fn area(r: &[f32; 4]) -> f32 {
    r[2] * r[3]
}

fn iou(a: &[f32; 4], b: &[f32; 4]) -> f32 {
    let (x0, y0) = (a[0].max(b[0]), a[1].max(b[1]));
    let (x1, y1) = ((a[0] + a[2]).min(b[0] + b[2]), (a[1] + a[3]).min(b[1] + b[3]));
    let i = (x1 - x0).max(0.0) * (y1 - y0).max(0.0);
    let u = area(a) + area(b) - i;
    if u > 0.0 { i / u } else { 0.0 }
}

/// Where a box sits, in words.
fn where_words(r: &[f32; 4]) -> &'static str {
    let (x, _) = center(r);
    if x < 0.4 {
        "left"
    } else if x > 0.6 {
        "right"
    } else {
        "middle"
    }
}

/// Candidates on one frame: the finder's, minus salient objects that are only a person seen again.
fn candidates(rgba: &[u8], w: u32, h: u32) -> Vec<Found> {
    let all = assembly_media::subjects::find(rgba, w, h, Look::All).unwrap_or_default();
    let people: Vec<[f32; 4]> = all.iter().filter(|f| f.kind == "person").map(|f| f.rect).collect();
    let mut out: Vec<Found> = all.into_iter().filter(|f| f.kind != "object" || !people.iter().any(|p| iou(p, &f.rect) > 0.6)).collect();
    out.sort_by(|a, b| center(&a.rect).0.total_cmp(&center(&b.rect).0));
    out
}

const PERSON_WORDS: &[&str] = &[
    "person",
    "people",
    "guy",
    "man",
    "men",
    "woman",
    "women",
    "girl",
    "boy",
    "kid",
    "child",
    "he",
    "him",
    "she",
    "her",
    "someone",
    "host",
    "guest",
    "speaker",
    "player",
    "dude",
    "lady",
    "gentleman",
    "body",
];

/// Which candidate the words mean, and the kind followed. None when nothing fits.
pub(crate) fn pick<'a>(cands: &'a [Found], words: &str) -> Option<&'a Found> {
    let w: Vec<String> = words.split(|c: char| !c.is_alphanumeric()).filter(|x| !x.is_empty()).map(str::to_lowercase).collect();
    let has = |k: &str| w.iter().any(|x| x == k);
    let kind = if has("face") || has("head") {
        Some("face")
    } else if has("dog") || has("puppy") {
        Some("dog")
    } else if has("cat") || has("kitten") {
        Some("cat")
    } else if PERSON_WORDS.iter().any(|k| has(k)) {
        Some("person")
    } else {
        // another noun ("the ball", "the car"): an object, when one was found
        let named = w.iter().any(|x| {
            !matches!(
                x.as_str(),
                "the"
                    | "a"
                    | "an"
                    | "on"
                    | "in"
                    | "at"
                    | "of"
                    | "one"
                    | "thing"
                    | "left"
                    | "right"
                    | "middle"
                    | "center"
                    | "centre"
                    | "top"
                    | "bottom"
                    | "biggest"
                    | "largest"
                    | "smallest"
                    | "closest"
                    | "front"
                    | "back"
                    | "that"
                    | "this"
                    | "it"
            )
        });
        named.then_some("object")
    };
    let mut pool: Vec<&Found> = match kind {
        Some(k) => cands.iter().filter(|c| c.kind == k).collect(),
        None => cands.iter().filter(|c| c.kind == "person").collect(),
    };
    if pool.is_empty() {
        // nothing of that kind: people for no kind, else whatever was found (objects first)
        pool = cands.iter().filter(|c| c.kind == "object").collect();
        if pool.is_empty() {
            pool = cands.iter().collect();
        }
    }
    let by = |f: fn(&[f32; 4]) -> f32| pool.iter().copied().min_by(|a, b| f(&a.rect).total_cmp(&f(&b.rect)));
    if has("left") {
        by(|r| center(r).0)
    } else if has("right") {
        by(|r| -center(r).0)
    } else if has("middle") || has("center") || has("centre") {
        by(|r| (center(r).0 - 0.5).abs())
    } else if has("top") {
        by(|r| center(r).1)
    } else if has("bottom") {
        by(|r| -center(r).1)
    } else if has("smallest") || has("back") {
        by(area)
    } else {
        by(|r| -area(r))
    }
}

fn find(s: &mut Session, p: &Value) -> Result<Value> {
    let c = video_clip(s, p, "clip", "subject.find")?;
    let it = clip_of(s, c)?;
    let t = time_p(s, p, "").unwrap_or_else(|| s.playhead()).clamp(it.start, it.end() - Tick(1));
    let frames = Frames::new(s, &it)?;
    let (rgba, w, h) = frames.at(it.source_time_at(t)).ok_or_else(|| EngineError::Other("can't decode the clip".into()))?;
    if !assembly_media::subjects::has_finder() {
        return Err(EngineError::Other("finding subjects needs the system's detector (macOS); pass `box` to subject.track instead".into()));
    }
    let list: Vec<Value> = candidates(&rgba, w, h)
        .iter()
        .enumerate()
        .map(|(i, f)| json!({"n": i + 1, "kind": f.kind, "where": where_words(&f.rect), "box": f.rect.map(round4f), "confidence": round4f(f.confidence)}))
        .collect();
    let tracks: Vec<String> = stored(s, it.item).into_iter().map(|t| t.name).collect();
    Ok(json!({"clip": c.0, "seconds": t.seconds(), "subjects": list, "tracks": tracks}))
}

fn round4(v: f32) -> f32 {
    (v * 10_000.0).round() / 10_000.0
}

/// For reports: f32 shares as short f64s (no float noise in the JSON).
fn round4f(v: f32) -> f64 {
    (v as f64 * 10_000.0).round() / 10_000.0
}

// ---------------------------------------------------------------- following

/// The engine's own follower (no system tracker): the point tracker on the box's inside.
struct PointFollower {
    prev: Option<assembly_render::track::Prepared>,
    rect: [f32; 4],
}

impl assembly_media::subjects::Follower for PointFollower {
    fn follow(&mut self, rgba: &[u8], w: u32, h: u32) -> Option<([f32; 4], f32)> {
        let next = assembly_render::track::Prepared::new(assembly_render::track::Gray::from_rgba8(w as usize, h as usize, rgba));
        let Some(prev) = self.prev.replace(next) else { return Some((self.rect, 1.0)) };
        let next = self.prev.as_ref()?;
        let (fw, fh) = (w as f64, h as f64);
        let [x, y, bw, bh] = self.rect.map(f64::from);
        let region = [Vec2::new(x * fw, y * fh), Vec2::new((x + bw) * fw, y * fh), Vec2::new((x + bw) * fw, (y + bh) * fh), Vec2::new(x * fw, (y + bh) * fh)];
        let Some(st) = assembly_render::track::track_step(&prev, next, &region, assembly_project::TrackMethod::PositionScaleRotation) else {
            return Some((self.rect, 0.0));
        };
        let q: Vec<Vec2> = region.iter().map(|v| st.transform.apply(*v)).collect();
        let (x0, x1) = q.iter().fold((f64::MAX, f64::MIN), |(a, b), v| (a.min(v.x), b.max(v.x)));
        let (y0, y1) = q.iter().fold((f64::MAX, f64::MIN), |(a, b), v| (a.min(v.y), b.max(v.y)));
        self.rect = [(x0 / fw) as f32, (y0 / fh) as f32, ((x1 - x0) / fw) as f32, ((y1 - y0) / fh) as f32];
        Some((self.rect, 1.0))
    }
    fn restart(&mut self, rect: [f32; 4]) {
        self.rect = rect;
    }
}

fn follower(rect: [f32; 4], first: Option<&(Vec<u8>, u32, u32)>) -> Box<dyn assembly_media::subjects::Follower> {
    if let Some(f) = assembly_media::subjects::follower(rect) {
        return f;
    }
    let mut f = PointFollower { prev: None, rect };
    if let Some((rgba, w, h)) = first {
        let _ = assembly_media::subjects::Follower::follow(&mut f, rgba, *w, *h);
    }
    Box::new(f)
}

/// A tiny grey thumbnail (16 x 16) for telling cuts and whip pans.
fn thumb(rgba: &[u8], w: u32, h: u32) -> Vec<f32> {
    let (w, h) = (w as usize, h as usize);
    let mut out = vec![0f32; 256];
    let mut n = vec![0u32; 256];
    for y in (0..h).step_by(2) {
        for x in (0..w).step_by(2) {
            let i = (y * w + x) * 4;
            let Some(px) = rgba.get(i..i + 3) else { continue };
            let k = (y * 16 / h.max(1)) * 16 + x * 16 / w.max(1);
            if let (Some(o), Some(c)) = (out.get_mut(k), n.get_mut(k)) {
                *o += (px.iter().map(|v| *v as f32).sum::<f32>()) / 765.0;
                *c += 1;
            }
        }
    }
    out.iter().zip(&n).map(|(v, c)| if *c > 0 { v / *c as f32 } else { 0.0 }).collect()
}

fn thumb_diff(a: &[f32], b: &[f32]) -> f32 {
    if a.is_empty() || a.len() != b.len() {
        return 0.0;
    }
    a.iter().zip(b).map(|(x, y)| (x - y).abs()).sum::<f32>() / a.len() as f32
}

/// Thresholds for losing the subject (tuned on the ICEE and goat clips, 2026-11-27).
const CUT_DIFF: f32 = 0.25;
const PAN_DIFF: f32 = 0.08;
const PAN_FRAMES: usize = 3;
const LOW_CONFIDENCE: f32 = 0.3;
const LOW_FRAMES: usize = 4;
const JUMP: f32 = 0.2;
/// A box this close to the edge (share) touches it.
const EDGE: f32 = 0.01;
/// Touching the edge at less than this share of its size inside the picture = leaving.
const SHRINK: f32 = 0.6;

/// Follow from `rect` (on the frame at `times[0]`) through `times`; the boxes (None after the subject was lost) and
/// why it stopped.
fn follow_through(frames: &Frames, rect: [f32; 4], person: bool, times: &[Tick], snaps: &mut usize) -> (Vec<Option<[f32; 4]>>, Option<(usize, String)>) {
    let mut out: Vec<Option<[f32; 4]>> = vec![None; times.len()];
    let Some(first) = times.first().and_then(|t| frames.at(*t)) else { return (out, Some((0, "can't decode the clip".into()))) };
    if let Some(o) = out.first_mut() {
        *o = Some(rect);
    }
    let mut f = follower(rect, Some(&first));
    let mut last_thumb = thumb(&first.0, first.1, first.2);
    let mut cur = rect;
    let mut low = 0usize;
    let mut moving = 0usize;
    // the last frame the box was clear of the picture's edges, and its size then
    let mut inside = (0usize, area(&rect));
    for (i, t) in times.iter().enumerate().skip(1) {
        let Some((rgba, w, h)) = frames.at(*t) else { return (out, Some((i, "can't decode a frame".into()))) };
        let th = thumb(&rgba, w, h);
        let diff = thumb_diff(&th, &last_thumb);
        if diff > CUT_DIFF {
            return (out, Some((i, "a cut".into())));
        }
        // a whip pan: the picture keeps changing fast for several frames; the follower would slide onto whoever is
        // there after it, so stop where it started
        moving = if diff > PAN_DIFF { moving + 1 } else { 0 };
        if moving >= PAN_FRAMES {
            let from = i + 1 - PAN_FRAMES;
            for o in out.iter_mut().skip(from) {
                *o = None;
            }
            return (out, Some((from, "a fast camera move".into())));
        }
        last_thumb = th;
        // a follower that gives up still leaves the people detector and the unsure-frame count to decide
        let (mut r, mut conf) = f.follow(&rgba, w, h).unwrap_or((cur, 0.0));
        if person {
            let people = assembly_media::subjects::find(&rgba, w, h, Look::People).unwrap_or_default();
            if let Some(best) = people.iter().max_by(|a, b| iou(&a.rect, &r).total_cmp(&iou(&b.rect, &r))).filter(|b| iou(&b.rect, &r) > 0.3) {
                r = best.rect;
                conf = conf.max(best.confidence);
                f.restart(r);
                *snaps += 1;
            }
        }
        let (c0, c1) = (center(&cur), center(&r));
        if (c1.0 - c0.0).hypot(c1.1 - c0.1) > JUMP {
            return (out, Some((i, "the subject jumped (lost)".into())));
        }
        // leaving the picture (a pan away, walking out): the box runs into the edge and shrinks; a whip pan slides
        // the follower onto someone else, so stop there and drop the frames at the edge
        let edge = r[0] <= EDGE || r[1] <= EDGE || r[0] + r[2] >= 1.0 - EDGE || r[1] + r[3] >= 1.0 - EDGE;
        if !edge {
            inside = (i, area(&r));
        } else if area(&r) < inside.1 * SHRINK {
            for o in out.iter_mut().skip(inside.0 + 1) {
                *o = None;
            }
            return (out, Some((inside.0 + 1, "the subject left the picture".into())));
        }
        low = if conf < LOW_CONFIDENCE { low + 1 } else { 0 };
        if low >= LOW_FRAMES {
            // the last few unsure frames are dropped too
            for o in out.iter_mut().skip(i.saturating_sub(LOW_FRAMES - 1)) {
                *o = None;
            }
            return (out, Some((i + 1 - LOW_FRAMES, "lost sight of the subject".into())));
        }
        cur = r;
        if let Some(o) = out.get_mut(i) {
            *o = Some(r);
        }
    }
    (out, None)
}

/// Parse a `[x, y, w, h]` / `[x, y]` share array.
/// `[x, y]` or `[x, y, w, h]` given in the source's pixels (any value above 1) as shares of the picture.
pub(crate) fn pixels_to_shares(v: &[f32], w: u32, h: u32) -> Vec<f32> {
    if !v.iter().any(|x| *x > 1.0) || w == 0 || h == 0 {
        return v.to_vec();
    }
    v.iter().enumerate().map(|(i, x)| x / if i % 2 == 0 { w as f32 } else { h as f32 }).collect()
}

/// The box followed for a point with nothing found under it: 16% of the picture around it, kept inside the frame
/// (a point near an edge, such as a menu or a button in a screen recording, must not give a box half outside).
pub(crate) fn point_box(pt: &[f32]) -> [f32; 4] {
    // centred on the point, smaller near an edge (a box on or near the edge reads as "the subject left the picture")
    let m = EDGE * 3.0;
    let half = [0.08, pt[0] - m, 1.0 - m - pt[0], pt[1] - m, 1.0 - m - pt[1]].into_iter().fold(f32::MAX, f32::min).max(0.01);
    [pt[0] - half, pt[1] - half, half * 2.0, half * 2.0]
}

fn shares(v: Option<&Value>, n: usize) -> Option<Vec<f32>> {
    let a = v?.as_array()?;
    let out: Vec<f32> = a.iter().filter_map(|x| x.as_f64()).map(|x| x as f32).collect();
    (out.len() == n && a.len() == n && out.iter().all(|x| x.is_finite())).then_some(out)
}

/// Track a subject on `c` and store it; the stored track and a report.
fn track_clip(s: &mut Session, p: &Value, c: ClipId) -> Result<(SubjectTrack, Value)> {
    const CMD: &str = "subject.track";
    let it = clip_of(s, c)?;
    let frames = Frames::new(s, &it)?;
    let rate = s.project.item(it.item).map(|i| i.frame_rate()).unwrap_or_else(|| s.sequence_rate());
    let fd = rate.frame_duration();
    if fd.0 <= 0 {
        return Err(bad(CMD, "the clip has no frame rate"));
    }
    let t = time_p(s, p, "").unwrap_or_else(|| s.playhead()).clamp(it.start, it.end() - Tick(1));
    let (a, b) = (it.source_time_at(it.start), it.source_time_at(it.end() - Tick(1)));
    let (lo, hi) = (a.min(b), a.max(b));
    // media frames: the clip's first frame snapped to the media's frame grid
    let lo = Tick(lo.0 - lo.0.rem_euclid(fd.0));
    let n = (((hi.0 - lo.0) / fd.0) as usize + 1).min(MAX_FRAMES);
    let mt0 = it.source_time_at(t);
    let k0 = (((mt0.0 - lo.0) / fd.0).max(0) as usize).min(n.saturating_sub(1));
    let time_of = |k: usize| Tick(lo.0 + fd.0 * k as i64);
    let words = str_p(p, "subject").unwrap_or("").trim().to_string();
    let first = frames.at(time_of(k0)).ok_or_else(|| EngineError::Other("can't decode the clip".into()))?;
    let (rect, kind) = if let Some(bx) = shares(p.get("box"), 4) {
        let bx = pixels_to_shares(&bx, first.1, first.2);
        let r = [bx[0], bx[1], bx[2], bx[3]];
        if r[2] <= 0.0 || r[3] <= 0.0 || r[0] < 0.0 || r[1] < 0.0 || r[0] + r[2] > 1.001 || r[1] + r[3] > 1.001 {
            return Err(bad(CMD, "`box` is [x, y, w, h] inside the picture: shares 0-1 (or the source's pixels), w and h above 0"));
        }
        // a box over a person follows like a person (re-found by the people detector)
        let person = assembly_media::subjects::find(&first.0, first.1, first.2, Look::People).unwrap_or_default().iter().any(|f| iou(&f.rect, &r) > 0.5);
        (r, if person { "person" } else { "object" })
    } else if let Some(pt) = shares(p.get("at"), 2) {
        let pt = pixels_to_shares(&pt, first.1, first.2);
        let cands = candidates(&first.0, first.1, first.2);
        let inside = |f: &&Found| pt[0] >= f.rect[0] && pt[0] <= f.rect[0] + f.rect[2] && pt[1] >= f.rect[1] && pt[1] <= f.rect[1] + f.rect[3];
        match cands.iter().filter(inside).min_by(|a, b| area(&a.rect).total_cmp(&area(&b.rect))) {
            Some(f) => (f.rect, if f.kind == "person" { "person" } else { "object" }),
            None => (point_box(&pt), "object"),
        }
    } else {
        if !assembly_media::subjects::has_finder() {
            return Err(bad(CMD, "finding a subject from words needs the system's detector (macOS); pass `box` or `at`"));
        }
        let cands = candidates(&first.0, first.1, first.2);
        let f = pick(&cands, &words)
            .ok_or_else(|| bad(CMD, "nothing to follow in this frame; move the playhead to a frame where the subject shows, or pass `box`"))?;
        (f.rect, if f.kind == "person" { "person" } else { f.kind })
    };
    let person = kind == "person";
    let mut snaps = 0usize;
    let fwd: Vec<Tick> = (k0..n).map(time_of).collect();
    let back: Vec<Tick> = (0..=k0).rev().map(time_of).collect();
    let (f_boxes, f_stop) = follow_through(&frames, rect, person, &fwd, &mut snaps);
    let (b_boxes, b_stop) = follow_through(&frames, rect, person, &back, &mut snaps);
    let mut boxes: Vec<Option<[f32; 4]>> = b_boxes.into_iter().rev().collect();
    boxes.pop(); // the pick frame is the forward pass's first
    boxes.extend(f_boxes);
    for b in boxes.iter_mut().flatten() {
        *b = b.map(round4);
    }
    let name = str_p(p, "name").map(str::to_string).unwrap_or_else(|| if words.is_empty() { format!("{kind} {}", where_words(&rect)) } else { words.clone() });
    let key = format!("{KEY}{}", slug(&name));
    // tracking the same name again (from another frame: "track him again from 0:27") fills the earlier track's gaps
    // and keeps what it had where the new run has none
    if let Some(old) = s.project.item(it.item).and_then(|i| i.metadata.get(&key)).and_then(|v| serde_json::from_str::<SubjectTrack>(v).ok())
        && old.start == lo.0
        && old.step == fd.0
        && old.boxes.len() == boxes.len()
    {
        for (b, o) in boxes.iter_mut().zip(old.boxes) {
            if b.is_none() {
                *b = o;
            }
        }
    }
    let track = SubjectTrack { name: name.clone(), words: words.clone(), kind: kind.to_string(), start: lo.0, step: fd.0, boxes };
    let text = serde_json::to_string(&track).map_err(|e| EngineError::Other(e.to_string()))?;
    let item = it.item;
    s.edit("Track Subject", move |pr, _| {
        pr.item_mut(item).ok_or_else(|| bad(CMD, "the clip's media is gone"))?.metadata.insert(key, text);
        Ok(())
    })?;
    // report in sequence seconds
    let seq_t = |k: usize| -> f64 {
        let mt = time_of(k);
        let rel = (mt.0 - it.source_in.0) as f64 / it.speed.abs().max(1e-9);
        (it.start.0 as f64 + rel) / assembly_time::TICKS_PER_SECOND as f64
    };
    let followed = track.boxes.iter().filter(|b| b.is_some()).count();
    let gaps = gap_ranges(&track.boxes).into_iter().map(|(a, b)| json!([r2(seq_t(a)), r2(seq_t(b))])).collect::<Vec<_>>();
    let why: Vec<Value> = [(f_stop, k0, true), (b_stop, k0, false)]
        .into_iter()
        .filter_map(|(st, k0, fwd)| st.map(|(i, why)| json!({"at": r2(seq_t(if fwd { k0 + i } else { k0.saturating_sub(i) })), "why": why})))
        .collect();
    let report = json!({
        "name": name, "kind": kind, "clip": c.0, "item": item.0, "frames": track.boxes.len(), "followed": followed,
        "refound": snaps, "box": rect.map(round4f), "gaps": gaps, "stopped": why,
    });
    Ok((track, report))
}

fn r2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// Index ranges of gaps (inclusive).
fn gap_ranges(b: &[Option<[f32; 4]>]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    for (i, x) in b.iter().enumerate() {
        match (x.is_none(), start) {
            (true, None) => start = Some(i),
            (false, Some(a)) => {
                out.push((a, i.saturating_sub(1)));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(a) = start {
        out.push((a, b.len().saturating_sub(1)));
    }
    out
}

fn track(s: &mut Session, p: &Value) -> Result<Value> {
    let c = video_clip(s, p, "clip", "subject.track")?;
    Ok(track_clip(s, p, c)?.1)
}

/// The stored track a command uses (`name`, else the one made from the same `subject` words, else the newest), or a
/// new one tracked now (its report second).
fn track_for(s: &mut Session, p: &Value, c: ClipId) -> Result<(SubjectTrack, Option<Value>)> {
    let it = clip_of(s, c)?;
    let have = stored(s, it.item);
    let words = str_p(p, "subject").map(str::trim).unwrap_or("");
    let fresh = p.get("box").is_some() || p.get("at").is_some();
    if let Some(n) = str_p(p, "name") {
        if let Some(t) = have.iter().find(|t| t.name == n || slug(&t.name) == slug(n)).filter(|_| !fresh) {
            return Ok((t.clone(), None));
        }
        if !fresh && words.is_empty() {
            return Err(bad("subject", format!("no stored track named `{n}` on this clip (pass `subject` words or a `box` to track it)")));
        }
        let (t, r) = track_clip(s, p, c)?;
        return Ok((t, Some(r)));
    }
    if fresh {
        let (t, r) = track_clip(s, p, c)?;
        return Ok((t, Some(r)));
    }
    if !words.is_empty() {
        if let Some(t) = have.into_iter().find(|t| slug(&t.words) == slug(words) || slug(&t.name) == slug(words)) {
            return Ok((t, None));
        }
    } else if have.len() == 1 {
        return Ok((have.into_iter().next().ok_or_else(|| bad("subject", "no track"))?, None));
    }
    let (t, r) = track_clip(s, p, c)?;
    Ok((t, Some(r)))
}

// ---------------------------------------------------------------- pinning and zooming

/// The subject's point (sequence px, after the video clip's own Motion) at each sequence frame of `range`, and the
/// box behind it; None in gaps.
fn points(s: &Session, seq: &Sequence, v: &TrackItem, track: &SubjectTrack, anchor: &str, range: (Tick, Tick)) -> Vec<(Tick, Option<Vec2>)> {
    let rate = seq.settings.frame_rate;
    let fd = rate.frame_duration();
    let Some(src) = assembly_render::layer_size(&s.project, seq, v.item) else { return Vec::new() };
    let mut out = Vec::new();
    let mut t = rate.snap(range.0);
    while t < range.1 && fd.0 > 0 && out.len() < MAX_FRAMES {
        let pt = (t >= v.start && t < v.end()).then(|| track.box_at(v.source_time_at(t))).flatten().map(|b| {
            let fy = match anchor {
                "top" => 0.0,
                "bottom" => 1.0,
                _ => 0.5,
            };
            let q = Vec2::new((b[0] + b[2] * 0.5) as f64 * src.0 as f64, (b[1] + b[3] * fy) as f64 * src.1 as f64);
            assembly_render::motion_matrix(seq, v, src, v.effect_time_at(t)).apply(q)
        });
        out.push((t, pt));
        t += fd;
    }
    out
}

/// A centred moving average over `r` frames each side, not across gaps.
fn smooth(pts: &[(Tick, Option<Vec2>)], r: usize) -> Vec<(Tick, Option<Vec2>)> {
    pts.iter()
        .enumerate()
        .map(|(i, (t, p))| {
            let Some(_) = p else { return (*t, None) };
            let mut sum = Vec2::new(0.0, 0.0);
            let mut n = 0.0;
            // walk out from i while points continue
            for dir in [-1i64, 1] {
                for d in 0..=r as i64 {
                    if d == 0 && dir == 1 {
                        continue;
                    }
                    let j = i as i64 + dir * d;
                    let Some(Some(q)) = usize::try_from(j).ok().and_then(|j| pts.get(j)).map(|x| x.1) else { break };
                    sum = sum + q;
                    n += 1.0;
                }
            }
            (*t, (n > 0.0).then(|| sum * (1.0 / n)))
        })
        .collect()
}

/// Indexes to keep as keyframes: Ramer-Douglas-Peucker on the values against time (linear in between), within `tol`.
fn thin(v: &[Vec2], tol: f64) -> Vec<usize> {
    let n = v.len();
    if n <= 2 {
        return (0..n).collect();
    }
    let mut keep = vec![false; n];
    for i in [0, n - 1] {
        if let Some(k) = keep.get_mut(i) {
            *k = true;
        }
    }
    let mut stack = vec![(0usize, n - 1)];
    while let Some((a, b)) = stack.pop() {
        if b <= a + 1 {
            continue;
        }
        let (Some(pa), Some(pb)) = (v.get(a), v.get(b)) else { continue };
        let mut worst = (0.0, a);
        for (i, q) in v.iter().enumerate().take(b).skip(a + 1) {
            let k = (i - a) as f64 / (b - a) as f64;
            let lin = *pa + (*pb - *pa) * k;
            let d = (*q - lin).length();
            if d > worst.0 {
                worst = (d, i);
            }
        }
        if worst.0 > tol {
            if let Some(k) = keep.get_mut(worst.1) {
                *k = true;
            }
            stack.push((a, worst.1));
            stack.push((worst.1, b));
        }
    }
    keep.iter().enumerate().filter(|(_, k)| **k).map(|(i, _)| i).collect()
}

/// Gaps of a point run as sequence-second ranges.
fn point_gaps(pts: &[(Tick, Option<Vec2>)]) -> Vec<Value> {
    let marks: Vec<Option<[f32; 4]>> = pts.iter().map(|(_, p)| p.map(|_| [0.0; 4])).collect();
    gap_ranges(&marks).into_iter().filter_map(|(a, b)| Some(json!([r2(pts.get(a)?.0.seconds()), r2(pts.get(b)?.0.seconds())]))).collect()
}

/// Fill gaps by holding the nearest known point (before, else after). None when there is no point at all.
fn hold_gaps(pts: &[(Tick, Option<Vec2>)]) -> Option<Vec<Vec2>> {
    let first = pts.iter().find_map(|(_, p)| *p)?;
    let mut last = first;
    Some(
        pts.iter()
            .map(|(_, p)| {
                if let Some(p) = p {
                    last = *p;
                }
                last
            })
            .collect(),
    )
}

/// Write `values` at `times` (sequence) as keyframes of `param` on Motion of clip `c`, replacing its keyframes inside
/// `[from, to]` (media time of the clip).
fn write_keys(seq: &mut Sequence, c: ClipId, param: &str, keys: &[(Tick, ParamValue)]) -> Result<()> {
    write_effect_keys(seq, c, ("motion", param), keys, assembly_project::Interpolation::Linear)
}

/// [`write_keys`] for any intrinsic effect's parameter, with the keys' interpolation.
fn write_effect_keys(
    seq: &mut Sequence,
    c: ClipId,
    (effect, param): (&str, &str),
    keys: &[(Tick, ParamValue)],
    interp: assembly_project::Interpolation,
) -> Result<()> {
    let (_, it) = seq.find_item_mut(c).ok_or_else(|| bad("subject", "the clip is gone"))?;
    let mts: Vec<(Tick, ParamValue)> = keys.iter().map(|(t, v)| (it.effect_time_at(*t), v.clone())).collect();
    let (Some(lo), Some(hi)) = (mts.first().map(|k| k.0), mts.last().map(|k| k.0)) else { return Ok(()) };
    let m = it.effect_mut(effect).ok_or_else(|| bad("subject", format!("the clip has no {effect}")))?;
    let prm = m.param_mut(param).ok_or_else(|| bad("subject", format!("{effect} has no {param}")))?;
    prm.keyframes.retain(|k| k.time < lo.min(hi) || k.time > hi.max(lo));
    for (t, v) in mts {
        prm.put_keyframe(t, v);
        if let Ok(i) = prm.keyframes.binary_search_by_key(&t, |k| k.time)
            && let Some(k) = prm.keyframes.get_mut(i)
        {
            k.interp = interp;
        }
    }
    Ok(())
}

fn anchor_p(p: &Value, default: &'static str) -> Result<&'static str> {
    match str_p(p, "anchor").unwrap_or(default) {
        "top" => Ok("top"),
        "center" | "centre" | "middle" => Ok("center"),
        "bottom" => Ok("bottom"),
        a => Err(bad("subject", format!("anchor `{a}`: top, center or bottom"))),
    }
}

fn frames_p(p: &Value, k: &str, default: usize) -> usize {
    f64_p(p, k).map(|v| v.clamp(0.0, 60.0) as usize).unwrap_or(default)
}

/// Pin clip `g` to the subject of video clip `v`; the report.
fn pin_clip(s: &mut Session, p: &Value, g: ClipId, v: ClipId, track: &SubjectTrack) -> Result<Value> {
    const CMD: &str = "subject.pin";
    let anchor = anchor_p(p, "center")?;
    let snap = bool_p(p, "snap").unwrap_or(false);
    let offset = shares(p.get("offset"), 2).map(|o| Vec2::new(o[0] as f64, o[1] as f64)).unwrap_or(Vec2::new(0.0, 0.0));
    let seq_id = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let gi = seq.find_item(g).map(|(_, it)| it.clone()).ok_or_else(|| bad(CMD, "no such clip to pin"))?;
    let vi = seq.find_item(v).map(|(_, it)| it.clone()).ok_or_else(|| bad(CMD, "no such video clip"))?;
    let range = (gi.start.max(vi.start), gi.end().min(vi.end()));
    if range.1 <= range.0 {
        return Err(bad(CMD, "the clip and the video clip do not overlap in time"));
    }
    let raw = points(s, seq, &vi, track, anchor, range);
    let pts = smooth(&raw, frames_p(p, "smooth", 4));
    let filled = hold_gaps(&pts).ok_or_else(|| bad(CMD, "the subject is not followed anywhere under this clip"))?;
    let (sw, sh) = (seq.settings.width as f64, seq.settings.height as f64);
    let gsrc = assembly_render::layer_size(&s.project, seq, gi.item).unwrap_or((seq.settings.width, seq.settings.height));
    // the clip's own Motion position where the pin starts
    let ph = s.playhead();
    let r = pts.iter().position(|(t, q)| q.is_some() && *t >= ph).or_else(|| pts.iter().position(|(_, q)| q.is_some())).unwrap_or(0);
    let t_ref = pts.get(r).map(|x| x.0).unwrap_or(range.0);
    let p_ref = filled.get(r).copied().unwrap_or(Vec2::new(sw / 2.0, sh / 2.0));
    let m = assembly_render::motion_matrix(seq, &gi, gsrc, gi.effect_time_at(t_ref));
    let anchor_pt = gi
        .effect("motion")
        .map(|e| e.vec2_at("anchor", gi.effect_time_at(t_ref)))
        .filter(|a| !a.x.is_nan())
        .unwrap_or(Vec2::new(gsrc.0 as f64 / 2.0, gsrc.1 as f64 / 2.0));
    let p0 = m.apply(anchor_pt);
    // `top`: the graphic's centre stays at least this far below the top of the frame (a label over a head near the top)
    let top = f64_p(p, "top").filter(|v| v.is_finite()).unwrap_or(f64::MIN);
    // `side`: likewise from the left and right edges (half a label's width plus a margin)
    let side = f64_p(p, "side").filter(|v| v.is_finite() && *v >= 0.0 && *v * 2.0 < sw);
    let values: Vec<Vec2> = filled
        .iter()
        .map(|q| {
            if snap {
                let mut c = *q + offset;
                c.y = c.y.max(top);
                if let Some(m) = side {
                    c.x = c.x.clamp(m, sw - m);
                }
                p0 + (c - Vec2::new(sw / 2.0, sh / 2.0))
            } else {
                p0 + (*q - p_ref)
            }
        })
        .collect();
    let keep = thin(&values, KEY_TOLERANCE);
    let keys: Vec<(Tick, ParamValue)> = keep.iter().filter_map(|i| Some((pts.get(*i)?.0, ParamValue::Vec2(*values.get(*i)?)))).collect();
    let n = keys.len();
    // hidden while the subject is not followed (a gap): hold Opacity keys, 0 inside each gap
    let marks: Vec<Option<[f32; 4]>> = pts.iter().map(|(_, q)| q.map(|_| [0.0; 4])).collect();
    let gaps = gap_ranges(&marks);
    let mut fade: Vec<(Tick, ParamValue)> = Vec::new();
    if !gaps.is_empty() && bool_p(p, "hideGaps").unwrap_or(true) {
        let full = gi.effect("opacity").map(|e| e.f64_at("opacity", gi.effect_time_at(range.0))).unwrap_or(100.0);
        for (a, b) in &gaps {
            if let Some((t, _)) = pts.get(*a) {
                if fade.is_empty() && *a > 0 {
                    fade.push((range.0, ParamValue::Float(full)));
                }
                fade.push((*t, ParamValue::Float(0.0)));
            }
            if let Some((t, _)) = pts.get(b + 1) {
                fade.push((*t, ParamValue::Float(full)));
            }
        }
    }
    s.edit("Pin to Subject", |pr, _| {
        let q = pr.sequence_mut(seq_id).ok_or(EngineError::NoSequence)?;
        write_keys(q, g, "position", &keys)?;
        write_effect_keys(q, g, ("opacity", "opacity"), &fade, assembly_project::Interpolation::Hold)
    })?;
    Ok(json!({"clip": g.0, "video": v.0, "subject": track.name, "keys": n, "frames": pts.len(), "gaps": point_gaps(&pts)}))
}

fn pin(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "subject.pin";
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let g = match clip_p(p, "clip") {
        Some(c) => c,
        None => s
            .state
            .selection
            .iter()
            .copied()
            .find(|c| seq.find_item(*c).is_some_and(|(_, it)| on_video_track(seq, it.id) && !is_footage(s, it)))
            .ok_or_else(|| bad(CMD, "select the title or graphic to pin (or pass `clip`)"))?,
    };
    let gi = clip_of(s, g)?;
    // the video under it: `video`, else the topmost footage clip below it at its start
    let v = match clip_p(p, "video") {
        Some(v) => v,
        None => {
            let gtrack = seq.video_tracks.iter().position(|tr| tr.items.iter().any(|i| i.id == g)).unwrap_or(usize::MAX);
            let mid = gi.start + Tick((gi.duration.0 / 2).max(0));
            seq.video_tracks
                .iter()
                .enumerate()
                .rev()
                .filter(|(i, _)| *i < gtrack)
                .find_map(|(_, tr)| {
                    tr.items
                        .iter()
                        .find(|it| it.range().overlaps(&gi.range()) && is_footage(s, it) && (it.start <= mid || it.start <= gi.start))
                        .map(|it| it.id)
                })
                .ok_or_else(|| bad(CMD, "no video clip under it (pass `video`)"))?
        }
    };
    let before = s.history.undo.len();
    let (track, report) = track_for(s, p, v)?;
    let mut out = pin_clip(s, p, g, v, &track)?;
    if let Some(r) = report {
        out["tracked"] = r;
    }
    squash(s, before, "Pin to Subject");
    Ok(out)
}

fn squash(s: &mut Session, before: usize, label: &str) {
    let n = s.history.undo.len().saturating_sub(before);
    if n > 1 {
        s.history.squash_last(n, label);
    }
}

/// Where the subject is followed under clip `v`: the first and last sequence time with a box.
fn followed_span(s: &Session, v: &TrackItem, track: &SubjectTrack) -> Option<(Tick, Tick)> {
    let seq = s.active_sequence()?;
    let pts = points(s, seq, v, track, "center", (v.start, v.end()));
    let a = pts.iter().find(|(_, q)| q.is_some())?.0;
    let b = pts.iter().rev().find(|(_, q)| q.is_some())?.0;
    Some((a, b + seq.settings.frame_rate.frame_duration()))
}

fn label(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "subject.label";
    let text = str_p(p, "text").map(str::trim).filter(|t| !t.is_empty()).ok_or_else(|| bad(CMD, "`text`: what the label says"))?.to_string();
    let v = video_clip(s, p, "clip", CMD)?;
    let before = s.history.undo.len();
    let (track, report) = track_for(s, p, v)?;
    let vi = clip_of(s, v)?;
    let (a, b) = followed_span(s, &vi, &track).ok_or_else(|| bad(CMD, "the subject is not followed anywhere in this clip"))?;
    let sh = s.active_sequence().map(|q| q.settings.height as f64).unwrap_or(1080.0);
    let size = f64_p(p, "size").filter(|v| v.is_finite() && *v > 0.0).unwrap_or((sh * 0.04).round()).clamp(8.0, 1000.0);
    let made = s.execute("graphics.newText", json!({"text": text, "size": size, "time": a.0, "seconds": (b - a).seconds(), "newClip": true}))?;
    let g = made.get("clip").and_then(Value::as_u64).map(ClipId).ok_or_else(|| EngineError::Other("the label was not made".into()))?;
    let anchor = anchor_p(p, "top")?;
    // above the head (top), below the feet (bottom), on the middle (center)
    let lift = match anchor {
        "top" => -size * 1.1,
        "bottom" => size * 1.1,
        _ => 0.0,
    };
    // a label over a head near the top stays readable inside the frame (5 % margin)
    // and clear of the sides: about 0.55 of the size per character (a guess for the default font) plus a 5 % margin
    let sw = s.active_sequence().map(|q| q.settings.width as f64).unwrap_or(1920.0);
    let half = text.chars().count() as f64 * size * 0.55 / 2.0;
    let q = json!({"anchor": anchor, "snap": true, "offset": [0.0, lift], "top": sh * 0.05 + size * 0.6, "side": (sw * 0.05 + half).min(sw * 0.49), "smooth": f64_p(p, "smooth").unwrap_or(4.0)});
    let mut out = pin_clip(s, &q, g, v, &track)?;
    out["text"] = json!(text);
    if let Some(r) = report {
        out["tracked"] = r;
    }
    squash(s, before, "Label a Subject");
    Ok(out)
}

fn zoom(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "subject.zoom";
    let v = video_clip(s, p, "clip", CMD)?;
    let amount = f64_p(p, "amount").unwrap_or(150.0);
    if !(amount.is_finite() && (100.0..=1000.0).contains(&amount)) {
        return Err(bad(CMD, "`amount` is a percent from 100 to 1000"));
    }
    let before = s.history.undo.len();
    let (track, report) = track_for(s, p, v)?;
    let seq_id = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let vi = seq.find_item(v).map(|(_, it)| it.clone()).ok_or_else(|| bad(CMD, "no such clip"))?;
    let sec = |k: &str| f64_p(p, k).filter(|x| x.is_finite()).map(Tick::from_seconds_f64);
    let range = (sec("from").unwrap_or(vi.start).max(vi.start), sec("to").unwrap_or(vi.end()).min(vi.end()));
    if range.1 <= range.0 {
        return Err(bad(CMD, "`from` / `to` are outside the clip"));
    }
    let raw = points(s, seq, &vi, &track, "center", range);
    let pts = smooth(&raw, frames_p(p, "smooth", 8));
    let qs = hold_gaps(&pts).ok_or_else(|| bad(CMD, "the subject is not followed anywhere in this range"))?;
    let (sw, sh) = (seq.settings.width as f64, seq.settings.height as f64);
    let src = assembly_render::layer_size(&s.project, seq, vi.item).ok_or_else(|| bad(CMD, "the clip has no picture"))?;
    let ease = f64_p(p, "ease").filter(|x| x.is_finite() && *x >= 0.0).unwrap_or(0.5);
    let total = (range.1 - range.0).seconds();
    let ease = ease.min(total / 2.0);
    let z_full = amount / 100.0;
    let motion = vi.effect("motion");
    let mut pos_vals = Vec::with_capacity(pts.len());
    for ((t, _), q) in pts.iter().zip(&qs) {
        let el = (*t - range.0).seconds();
        let left = (range.1 - *t).seconds() - seq.settings.frame_rate.frame_duration().seconds();
        let u = if ease <= 0.0 { 1.0 } else { (el / ease).min(left.max(0.0) / ease).clamp(0.0, 1.0) };
        let u = u * u * (3.0 - 2.0 * u); // ease in and out
        let z = 1.0 + u * (z_full - 1.0);
        let mt = vi.effect_time_at(*t);
        let m = assembly_render::motion_matrix(seq, &vi, src, mt);
        let anchor = motion.map(|e| e.vec2_at("anchor", mt)).filter(|a| !a.x.is_nan()).unwrap_or(Vec2::new(src.0 as f64 / 2.0, src.1 as f64 / 2.0));
        let p_now = m.apply(anchor);
        let goal = Vec2::new(sw / 2.0, sh / 2.0);
        let mut target = *q + (goal - *q) * u;
        // keep the frame covered when it was covered
        let (c0, c1) = (m.apply(Vec2::new(0.0, 0.0)), m.apply(Vec2::new(src.0 as f64, src.1 as f64)));
        let (x0, x1, y0, y1) = (c0.x.min(c1.x), c0.x.max(c1.x), c0.y.min(c1.y), c0.y.max(c1.y));
        if x0 <= 0.5 && x1 >= sw - 0.5 {
            target.x = target.x.clamp(sw - z * (x1 - q.x), -z * (x0 - q.x));
        }
        if y0 <= 0.5 && y1 >= sh - 0.5 {
            target.y = target.y.clamp(sh - z * (y1 - q.y), -z * (y0 - q.y));
        }
        pos_vals.push(target - (*q - p_now) * z);
    }
    let keep = thin(&pos_vals, KEY_TOLERANCE);
    let pos_keys: Vec<(Tick, ParamValue)> = keep.iter().filter_map(|i| Some((pts.get(*i)?.0, ParamValue::Vec2(*pos_vals.get(*i)?)))).collect();
    let scale_keys = ease_scale_keys(&pts, range, ease, z_full, motion.map(|e| e.f64_at("scale", vi.effect_time_at(range.0))).unwrap_or(100.0));
    let (np, ns) = (pos_keys.len(), scale_keys.len());
    s.edit("Zoom on Subject", |pr, _| {
        let q = pr.sequence_mut(seq_id).ok_or(EngineError::NoSequence)?;
        write_keys(q, v, "position", &pos_keys)?;
        write_keys(q, v, "scale", &scale_keys)
    })?;
    let mut out =
        json!({"clip": v.0, "subject": track.name, "amount": amount, "positionKeys": np, "scaleKeys": ns, "frames": pts.len(), "gaps": point_gaps(&pts)});
    if let Some(r) = report {
        out["tracked"] = r;
    }
    squash(s, before, "Zoom on Subject");
    Ok(out)
}

/// Scale keys for a zoom: sampled every frame through the ease in and out (so they match the position keys) and
/// thinned, flat in between.
fn ease_scale_keys(pts: &[(Tick, Option<Vec2>)], range: (Tick, Tick), ease: f64, z_full: f64, base: f64) -> Vec<(Tick, ParamValue)> {
    let Some(fd) = pts.get(1).zip(pts.first()).map(|(b, a)| b.0 - a.0) else {
        return pts.first().map(|(t, _)| vec![(*t, ParamValue::Float(base * z_full))]).unwrap_or_default();
    };
    let vals: Vec<Vec2> = pts
        .iter()
        .map(|(t, _)| {
            let el = (*t - range.0).seconds();
            let left = (range.1 - *t).seconds() - fd.seconds();
            let u = if ease <= 0.0 { 1.0 } else { (el / ease).min(left.max(0.0) / ease).clamp(0.0, 1.0) };
            let u = u * u * (3.0 - 2.0 * u);
            Vec2::new(base * (1.0 + u * (z_full - 1.0)), 0.0)
        })
        .collect();
    thin(&vals, 0.05).into_iter().filter_map(|i| Some((pts.get(i)?.0, ParamValue::Float(vals.get(i)?.x)))).collect()
}
