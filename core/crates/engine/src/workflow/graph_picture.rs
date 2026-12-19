//! Picture steps (toolkit decisions 2026-11-04): `shot.frame` (frame each shot on its face, with optional punch-in
//! zooms), `color.apply` (auto-correct each camera, match cameras, the show's look), `clip.stabilize` (the editor's
//! stabilizer), `subject.cutout` (person cut out on this computer, placed above the shot) and `clip.key` (chroma key one
//! camera with the editor's Chroma Key over a color, gradient or media background). Deterministic, no AI.
//! Each plans a proposal that flows `review.native` -> `native.apply`; apply runs only the audited editor actions in
//! its contract `emits` inside the candidate session, so it lands as one Undo.
//!
//! Face boxes are footage-analysis tags (`<analysis_dir>/tags/faces/<stem>.jsonl`, shared contract with the analysis
//! lane): `{clip, start, end, kind:"face", label:<track id>, confidence, source, box:[x,y,w,h]}`, box normalized 0..1
//! to the camera frame, times in seconds into the file `<stem>`.
use super::cleanup::load_tags;
use super::moment_ref::{self, Edge, MomentRef, Tolerances};
use super::screen_layout::Rect;
use crate::Session;
use assembly_project::{ClipId, ItemId, MediaRef, Sequence, TrackItem};
use assembly_time::{Tick, TimeRange};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

type Result<T> = std::result::Result<T, String>;

const MIN_CONFIDENCE: f64 = 0.5;
/// A punch-in lasts its emphasis moment, held between these lengths (seconds).
const PUNCH_MIN_S: f64 = 0.8;
const PUNCH_MAX_S: f64 = 2.5;
/// Most frames one Cut out subject step renders (two minutes at 30 fps).
const MAX_CUTOUT_FRAMES: usize = 3600;
const MAX_KIT_BYTES: u64 = 1 << 20;

fn num(settings: &Value, key: &str, default: f64) -> f64 {
    settings[key].as_f64().filter(|v| v.is_finite()).unwrap_or(default)
}
fn cancelled(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Acquire) { Err("Preparation cancelled".into()) } else { Ok(()) }
}
fn bound<'a>(s: &'a Session, binding: &Value) -> Result<&'a Sequence> {
    if binding["project_path"].as_str().is_none() || binding["project_path"].as_str() != s.path.as_deref() {
        return Err("This step was planned for another project".into());
    }
    let id = binding["sequence"].as_u64().ok_or("Open a sequence first")?;
    if s.state.active_sequence.map(|q| q.0) != Some(id) {
        return Err("Open the sequence this step works on".into());
    }
    s.active_sequence().ok_or_else(|| "Open a sequence first".into())
}
/// Video clips of enabled video tracks, bottom track first: (track index, clip). Clips turned off count too: in the
/// stacked camera layout they are the other cameras, ready to be turned on in the timeline.
fn video_clips(q: &Sequence) -> Vec<(usize, &TrackItem)> {
    q.video_tracks.iter().enumerate().filter(|(_, t)| t.enabled).flat_map(|(k, t)| t.items.iter().map(move |i| (k, i))).collect()
}
fn ticks(t: Tick) -> i64 {
    t.0
}
fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

/// The camera file behind a timeline piece: file stem and the offset that turns the piece's source seconds into file
/// seconds. Multi-camera pieces read the active angle's clip inside the source sequence.
#[derive(Clone)]
pub(super) struct Camera {
    pub(super) stem: String,
    name: String,
    /// Grouping key for color: (project item, angle).
    key: (u64, Option<u32>),
    offset_s: f64,
    /// The camera file's project item.
    item: ItemId,
}
pub(super) fn camera(s: &Session, piece: &TrackItem) -> Option<Camera> {
    camera_at(s, piece, piece.multicam.filter(|m| m.enabled).map(|m| m.angle))
}
/// The camera behind `piece` if it showed multi-camera `angle` (None = the piece's own file).
fn camera_at(s: &Session, piece: &TrackItem, angle: Option<u32>) -> Option<Camera> {
    let file_stem = |item: ItemId| match &s.project.item(item)?.as_media()?.media {
        MediaRef::File { path } => Path::new(path).file_stem().map(|n| n.to_string_lossy().into_owned()),
        _ => None,
    };
    match angle {
        None => Some(Camera { stem: file_stem(piece.item)?, name: piece.name.clone(), key: (piece.item.0, None), offset_s: 0.0, item: piece.item }),
        Some(angle) => {
            let q = s.project.sequence(piece.item)?;
            let cam = q.multicam.as_ref()?.cameras.get(angle as usize)?;
            let track = q.video_tracks.iter().find(|t| Some(t.id) == cam.video_track)?;
            let mid = piece.source_in + Tick(piece.duration.0 / 2);
            // ponytail: the angle clip under the piece's middle; an angle cut into several files inside one piece reads
            // the middle one only.
            let it = track.items.iter().find(|i| i.range().contains(mid)).or(track.items.first())?;
            Some(Camera {
                stem: file_stem(it.item)?,
                name: cam.name.clone(),
                key: (piece.item.0, Some(angle)),
                offset_s: (it.source_in - it.start).seconds(),
                item: it.item,
            })
        }
    }
}
/// File seconds of the camera behind `piece` at timeline time `t`, and back.
pub(super) fn file_s(piece: &TrackItem, cam: &Camera, t: Tick) -> f64 {
    (piece.source_in + (t - piece.start)).seconds() + cam.offset_s
}
fn timeline_s(piece: &TrackItem, cam: &Camera, file: f64) -> f64 {
    piece.start.seconds() + file - cam.offset_s - piece.source_in.seconds()
}

/// Tags of one file stem from the connected footage log (all plug-ins), or None when that file has no analysis.
fn tags_for(analysis_dir: &Path, stem: &str, cache: &mut BTreeMap<String, Option<(Vec<Value>, String)>>) -> Option<Vec<Value>> {
    cache.entry(stem.to_owned()).or_insert_with(|| load_tags(analysis_dir, stem).ok()).as_ref().map(|(tags, _)| tags.clone())
}
fn tags_sha(cache: &BTreeMap<String, Option<(Vec<Value>, String)>>) -> Value {
    cache.iter().map(|(stem, v)| (stem.clone(), v.as_ref().map_or(Value::Null, |(_, sha)| json!(sha)))).collect::<serde_json::Map<_, _>>().into()
}

// ---------------------------------------------------------------- shot.frame

/// A face box in normalized camera coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FaceBox {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}
impl FaceBox {
    fn union(self, o: FaceBox) -> FaceBox {
        let (x, y) = (self.x.min(o.x), self.y.min(o.y));
        FaceBox { x, y, w: (self.x + self.w).max(o.x + o.w) - x, h: (self.y + self.h).max(o.y + o.h) - y }
    }
}
/// One face tag on the file's clock.
#[derive(Clone, Debug, PartialEq)]
pub struct Face {
    pub track: String,
    pub start: f64,
    pub end: f64,
    pub bx: FaceBox,
}
pub(super) fn faces(tags: &[Value]) -> Vec<Face> {
    tags.iter()
        .filter(|t| t["kind"] == "face" && t["confidence"].as_f64().unwrap_or(1.0) >= MIN_CONFIDENCE)
        .filter_map(|t| {
            let b: Vec<f64> = t["box"].as_array()?.iter().filter_map(Value::as_f64).collect();
            let bx = FaceBox { x: *b.first()?, y: *b.get(1)?, w: *b.get(2)?, h: *b.get(3)? };
            let ok = [bx.x, bx.y, bx.w, bx.h].iter().all(|v| (0.0..=1.0).contains(v)) && bx.w > 0.0 && bx.h > 0.0;
            let (start, end) = (t["start"].as_f64()?, t["end"].as_f64()?);
            ok.then(|| Face { track: t["label"].as_str().unwrap_or("").to_owned(), start, end, bx })
        })
        .filter(|f| f.end > f.start)
        .collect()
}
fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v.get(v.len() / 2).copied().unwrap_or(0.0)
}
/// Who the shot is about over `[a, b)` (file seconds): every face track on screen for at least half of the piece
/// (a two-shot frames the pair), else the track on screen longest.
pub fn subjects(faces: &[Face], a: f64, b: f64) -> Vec<String> {
    let mut on: BTreeMap<&str, f64> = BTreeMap::new();
    for f in faces {
        *on.entry(&f.track).or_default() += (f.end.min(b) - f.start.max(a)).max(0.0);
    }
    let long: Vec<String> = on.iter().filter(|(_, d)| **d >= (b - a) * 0.5).map(|(t, _)| (*t).to_owned()).collect();
    if long.len() > 1 {
        return long;
    }
    on.into_iter().filter(|(_, d)| *d > 0.0).max_by(|x, y| x.1.total_cmp(&y.1)).map(|(t, _)| vec![t.to_owned()]).unwrap_or_default()
}
/// The subjects' box over `[a, b)`: each track's median box, then their union.
pub fn box_in(faces: &[Face], tracks: &[String], a: f64, b: f64) -> Option<FaceBox> {
    tracks
        .iter()
        .filter_map(|track| {
            let hit: Vec<FaceBox> = faces.iter().filter(|f| &f.track == track && f.end > a && f.start < b).map(|f| f.bx).collect();
            median_box(&hit)
        })
        .reduce(FaceBox::union)
}
/// Sequence pixels that persistent show graphics cover (e.g. the topic sidebar on the right edge). Framing centres
/// faces in what is left: the visible area.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Reserve {
    pub left: f64,
    pub right: f64,
    pub top: f64,
    pub bottom: f64,
}
impl Reserve {
    /// `{left_px, right_px, top_px, bottom_px}` (each optional), else None.
    pub fn from_json(v: &Value) -> Option<Reserve> {
        let o = v.as_object()?;
        let px = |k: &str| o.get(k).and_then(Value::as_f64).filter(|n| n.is_finite()).unwrap_or(0.0).clamp(0.0, 8192.0);
        Some(Reserve { left: px("left_px"), right: px("right_px"), top: px("top_px"), bottom: px("bottom_px") })
    }
    fn json(self) -> Value {
        json!({"left_px":self.left,"right_px":self.right,"top_px":self.top,"bottom_px":self.bottom})
    }
}
/// Most extra zoom framing adds (for the show's framing size or to centre a face without showing a picture edge).
pub const MAX_RESERVE_ZOOM: f64 = 1.5;
/// Face height as a share of the visible height for the show's framing tightness (spec 5: head and shoulders by
/// default, `medium`). The `framing` setting, else the style kit's `framing.tightness`.
pub fn face_share(tightness: &str) -> Option<f64> {
    match tightness {
        "wide" => Some(0.30),
        "medium" => Some(0.40),
        "tight" => Some(0.50),
        _ => None,
    }
}
/// Motion scale (%) and position (sequence pixels) for one shot (spec 5). Size: the face takes `share` of the visible
/// height (the frame minus `reserve`; 0 = no size rule), never below the smallest scale that fills the frame times
/// `zoom`, at most `MAX_RESERVE_ZOOM` times that. Place: the face centred across the visible area with its top
/// `headroom` of the visible height below the visible top. Centring is a pan at that size; the scale only grows (up
/// to the cap) when the pan would show a picture edge inside the visible area (an edge under the reserve is fine), and
/// shrinks back toward that floor while the face would overlap a `keep_clear` box (the caption box, the popup area).
/// `pan_free` (a keyed camera over a background that fills the frame) pans without any edge rule across.
/// Up and down the picture never shows an edge and never zooms for headroom.
/// `src` is the source picture size, `seq` the sequence frame, `fit` the scale-to-frame factor (1 when off).
/// ponytail: assumes the default anchor (source centre) and no rotation, which is how a fresh shot sits.
#[allow(clippy::too_many_arguments)]
pub fn framing(
    bx: FaceBox,
    src: (f64, f64),
    seq: (f64, f64),
    fit: f64,
    headroom: f64,
    zoom: f64,
    reserve: Reserve,
    share: f64,
    keep_clear: &[Rect],
    pan_free: bool,
) -> (f64, [f64; 2]) {
    let (sw, sh) = src;
    let (w, h) = seq;
    if !(sw > 0.0 && sh > 0.0 && w > 0.0 && h > 0.0 && fit > 0.0) {
        return (100.0, [w / 2.0, h / 2.0]);
    }
    let (vw, vh) = ((w - reserve.left - reserve.right).max(1.0), (h - reserve.top - reserve.bottom).max(1.0));
    let (vl, vr) = (reserve.left, reserve.left + vw);
    let (cx, top) = ((bx.x + bx.w / 2.0) * sw, bx.y * sh);
    // Where the face centre (across) and the face top (down) should land.
    let (tx, ty) = (vl + vw / 2.0, reserve.top + headroom * vh);
    let base = (w / sw).max(h / sh) * zoom.max(1.0);
    let most = base * MAX_RESERVE_ZOOM;
    let ratio = |a: f64, b: f64| if b > 1e-9 { a / b } else { f64::INFINITY };
    let sized = if share > 0.0 { ratio(share * vh, bx.h * sh).clamp(base, most) } else { base };
    // Smallest scale that centres the face without a picture edge inside the visible area.
    let floor = if pan_free { base } else { base.max(ratio(tx - vl, cx)).max(ratio(vr - tx, sw - cx)).min(most) };
    let place = |k: f64| {
        let x = tx - k * (cx - sw / 2.0);
        let x = if pan_free { x } else { x.clamp(vr - k * sw / 2.0, vl + k * sw / 2.0) };
        let y = (ty - k * (top - sh / 2.0)).clamp(h - k * sh / 2.0, k * sh / 2.0);
        [x, y]
    };
    let overlaps = |k: f64| {
        let [x, y] = place(k);
        let face = [x + k * (bx.x * sw - sw / 2.0), y + k * (top - sh / 2.0), k * bx.w * sw, k * bx.h * sh];
        keep_clear.iter().any(|r| face[0] < r[0] + r[2] && r[0] < face[0] + face[2] && face[1] < r[1] + r[3] && r[1] < face[1] + face[3])
    };
    let mut k = sized.max(floor);
    // ponytail: eight steps down toward the floor; a face that overlaps even there keeps the full framing.
    if let Some(clear) = (0..=8).map(|i| k - (k - floor) * f64::from(i) / 8.0).find(|kk| !overlaps(*kk)) {
        k = clear;
    }
    (100.0 * k / fit, place(k))
}
/// One person's half of a composed two-up: Motion scale (%), position, and crop (left, top, right, bottom % of the
/// source) that fill `cover` (x0, x1: the frame columns this picture owns, full height).
#[derive(Clone, Debug, PartialEq)]
pub struct Half {
    pub scale: f64,
    pub position: [f64; 2],
    pub crop: [f64; 4],
}
/// The two-up composed from two cameras: the visible width (frame minus `reserve`) splits at its middle; the left
/// camera fills the left half, the right camera the right half (and the reserved strip beside it, so nothing is empty
/// when the show graphics are off). Each face is sized like the person's solo shot (`share` of the visible height,
/// 0 = just fill; between the fill times `zoom` and `MAX_RESERVE_ZOOM` times that) and centred across its half with
/// its top `headroom` of the visible height below the visible top, as close as the picture allows: the half is cropped,
/// never zoomed further to centre. `sides` = (face box, source size, scale-to-frame factor) for left and right.
pub fn compose_two_up(sides: [(FaceBox, (f64, f64), f64); 2], seq: (f64, f64), headroom: f64, zoom: f64, reserve: Reserve, share: f64) -> [Half; 2] {
    let (w, h) = seq;
    let split = reserve.left + (w - reserve.left - reserve.right).max(2.0) / 2.0;
    let vh = (h - reserve.top - reserve.bottom).max(1.0);
    let covers = [(0.0, split), (split, w)];
    let targets = [(reserve.left + split) / 2.0, split + (split - reserve.left) / 2.0];
    let ratio = |a: f64, b: f64| if b > 1e-9 { a / b } else { f64::INFINITY };
    std::array::from_fn(|i| {
        let ((bx, (sw, sh), fit), (c0, c1), tx) = (sides[i], covers[i], targets[i]);
        // Smallest scale that covers its columns and the full height.
        let fill = ratio(c1 - c0, sw).max(ratio(h, sh)) * zoom.max(1.0);
        let k = if share > 0.0 { ratio(share * vh, bx.h * sh).clamp(fill, fill * MAX_RESERVE_ZOOM) } else { fill };
        let (cx, top) = ((bx.x + bx.w / 2.0) * sw, bx.y * sh);
        let x = (tx - k * (cx - sw / 2.0)).clamp(c1 - k * sw / 2.0, c0 + k * sw / 2.0);
        let y = (reserve.top + headroom * vh - k * (top - sh / 2.0)).clamp(h - k * sh / 2.0, k * sh / 2.0);
        let (pw, ph) = (k * sw, k * sh);
        let pct = |v: f64, size: f64| round3((v / size * 100.0).clamp(0.0, 100.0));
        Half {
            scale: round3(100.0 * k / fit.max(1e-9)),
            position: [round3(x), round3(y)],
            crop: [pct(c0 - (x - pw / 2.0), pw), pct(-(y - ph / 2.0), ph), pct(x + pw / 2.0 - c1, pw), pct(y + ph / 2.0 - h, ph)],
        }
    })
}
/// The camera's one framing box for the sequence: `typical` (the median over all its shots), or the shot's `own` box
/// when `reframe` is on and the person clearly moved (centre off by more than half the face, or size off by a quarter).
pub fn steady(own: FaceBox, typical: FaceBox, reframe: bool) -> FaceBox {
    let moved = (own.x + own.w / 2.0 - typical.x - typical.w / 2.0).abs() > typical.w / 2.0
        || (own.y + own.h / 2.0 - typical.y - typical.h / 2.0).abs() > typical.h / 2.0
        || (own.h - typical.h).abs() > typical.h / 4.0;
    if reframe && moved { own } else { typical }
}
fn median_box(boxes: &[FaceBox]) -> Option<FaceBox> {
    (!boxes.is_empty()).then(|| FaceBox {
        x: median(boxes.iter().map(|b| b.x).collect()),
        y: median(boxes.iter().map(|b| b.y).collect()),
        w: median(boxes.iter().map(|b| b.w).collect()),
        h: median(boxes.iter().map(|b| b.h).collect()),
    })
}
/// A punch-in window on the timeline (seconds).
#[derive(Clone, Debug, PartialEq)]
pub struct Punch {
    pub start: f64,
    pub end: f64,
    pub reason: String,
}
/// Punch-ins kept in time order: no overlap, at least `min_gap` apart, and at most `per_minute` starting in any
/// 60 seconds.
pub fn limit_punches(mut candidates: Vec<Punch>, per_minute: usize, min_gap: f64) -> Vec<Punch> {
    candidates.sort_by(|a, b| a.start.total_cmp(&b.start));
    let mut out: Vec<Punch> = Vec::new();
    for c in candidates {
        let clear = out.last().is_none_or(|l| c.start >= l.end + min_gap);
        let room = per_minute > 0 && out.len().checked_sub(per_minute).and_then(|k| out.get(k)).is_none_or(|first| c.start - first.start >= 60.0);
        if clear && room {
            out.push(c);
        }
    }
    out
}

/// Plan (synchronous: reads small tag files). Frames every shot that has face analysis.
pub fn plan_frame(s: &Session, binding: &Value, footage_log: &Value, settings: &Value) -> Result<Value> {
    let q = bound(s, binding)?;
    let dir = PathBuf::from(footage_log["analysis_dir"].as_str().ok_or("Connect a footage log")?);
    let (headroom, zoom) = (num(settings, "headroom", 0.08), num(settings, "zoom", 1.0));
    let (smooth, min_hold) = (num(settings, "smooth", 0.0), num(settings, "min_hold", 2.0));
    let punch_on = settings["punch_ins"] == "on";
    let reframe = settings["reframe_on_move"].as_bool().unwrap_or(false);
    let keyed: Vec<&str> = settings["keyed_cameras"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::trim).collect();
    let punch_scale = num(settings, "punch_in_scale", 1.15);
    let per_minute = settings["punch_in_max_per_minute"].as_u64().unwrap_or(2) as usize;
    let (w, h) = (q.settings.width as f64, q.settings.height as f64);
    // Area covered by persistent show graphics: the setting, else what the screen layout leaves visible.
    let zones = super::screen_layout::zones(s, q);
    let [vx, vy, vw, vh] = zones.visible;
    let reserve = Reserve::from_json(&settings["reserve"]).unwrap_or(Reserve {
        left: vx.max(0.0),
        top: vy.max(0.0),
        right: (w - vx - vw).max(0.0),
        bottom: (h - vy - vh).max(0.0),
    });
    let keep_clear = [zones.caption_box, zones.popup_area];
    // Framing size: the setting, else the show's, else head and shoulders (medium).
    let kit = super::show_library::style_kit(s);
    let tightness = settings["framing"].as_str().or_else(|| kit.as_ref().and_then(|k| k["framing"]["tightness"].as_str())).unwrap_or("medium");
    let share = face_share(tightness).ok_or_else(|| format!("Framing is wide, medium or tight, not \"{tightness}\""))?;
    let popups = popup_windows(s, q);
    let moves = Moves::of(s, q, &settings["half_right_moves"]);
    let rate = q.settings.frame_rate;
    let frame = rate.frame_duration();
    // Exceptions name words; each applies to the shot playing at that moment.
    let words = crate::transcript::sequence_words(s);
    let all = TimeRange::from_bounds(Tick::ZERO, q.duration());
    let mut exceptions: Vec<(Tick, String)> = Vec::new();
    for e in settings["exceptions"].as_array().into_iter().flatten() {
        let at: MomentRef = serde_json::from_value(e["at"].clone()).map_err(|e| format!("Exception: {e}"))?;
        let point = moment_ref::resolve(&words, all, &at, Edge::Start, rate, Tolerances::default())
            .map_err(|r| format!("Exception could not be found: {}", moment_ref::describe_failure(&r)))?;
        exceptions.push((point.at, e["action"].as_str().unwrap_or("skip").to_owned()));
    }
    let mut cache = BTreeMap::new();
    let (mut shots, mut skipped, mut punches) = (Vec::new(), Vec::new(), Vec::new());
    let two_up = &settings["two_up"];
    let mut composed = Vec::new();
    let mut pairs = std::collections::BTreeSet::new();
    if two_up["mode"] == "composed" {
        let mut found = Vec::new();
        for (piece, upper) in two_up_pieces(s, q, two_up)? {
            pairs.insert(piece.id);
            pairs.extend(upper.as_ref().map(|u| u.id));
            match two_up_sides(s, &dir, &mut cache, piece, two_up, (w, h)) {
                Ok(sides) => found.push((piece, upper, sides)),
                Err(reason) => skipped.push(json!({"clip":piece.id.0,"name":piece.name,"reason":reason})),
            }
        }
        // One framing per half for the whole sequence: each side's median face box (spec 5, no drift between cuts).
        let typical: [Option<FaceBox>; 2] =
            std::array::from_fn(|i| median_box(&found.iter().filter_map(|(.., (_, sides))| sides.get(i).map(|x| x.0)).collect::<Vec<_>>()));
        let target = if two_up["match_face_size"].as_bool().unwrap_or(true) { share } else { 0.0 };
        for (piece, upper, (angles, mut sides)) in found {
            for (side, t) in sides.iter_mut().zip(typical) {
                side.0 = t.map_or(side.0, |t| steady(side.0, t, reframe));
            }
            let halves = compose_two_up(sides, (w, h), headroom, zoom, reserve, target);
            let half = |h: &Half, angle: u32| json!({"angle":angle,"scale":h.scale,"position":h.position,"crop":h.crop});
            let at = |p: &TrackItem| json!({"clip":p.id.0,"name":p.name,"start":ticks(p.start),"duration":ticks(p.duration),"source_in":ticks(p.source_in)});
            composed.push(json!({
                "piece":at(piece),"upper":upper.as_ref().map(at),"item":piece.item.0,
                "left":half(&halves[0], angles[0]),"right":half(&halves[1], angles[1]),
            }));
        }
    }
    for (_, piece) in video_clips(q) {
        if pairs.contains(&piece.id) {
            continue;
        }
        let Some(cam) = camera(s, piece) else { continue };
        // Scope (same shape as the analysis step's): camera file names and/or stretches of them.
        let stem = |c: &str| Path::new(c).file_stem().map_or_else(|| c.to_owned(), |n| n.to_string_lossy().into_owned());
        let (in_clips, in_ranges) = (settings["clips"].as_array(), settings["ranges"].as_array());
        if in_clips.is_some_and(|l| !l.is_empty()) || in_ranges.is_some_and(|l| !l.is_empty()) {
            let (a, b) = (file_s(piece, &cam, piece.start), file_s(piece, &cam, piece.end()));
            let named = in_clips.into_iter().flatten().filter_map(Value::as_str).any(|c| stem(c) == cam.stem);
            let ranged = in_ranges.into_iter().flatten().any(|r| {
                r["clip"].as_str().is_some_and(|c| stem(c) == cam.stem)
                    && r["end"].as_f64().is_some_and(|e| e > a)
                    && r["start"].as_f64().is_some_and(|st| st < b)
            });
            if !named && !ranged {
                continue;
            }
        }
        let action = |a: &str| exceptions.iter().any(|(t, act)| act == a && piece.range().contains(*t));
        if action("skip") {
            skipped.push(json!({"clip":piece.id.0,"name":piece.name,"reason":"exception"}));
            continue;
        }
        let Some(tags) = tags_for(&dir, &cam.stem, &mut cache) else {
            skipped.push(json!({"clip":piece.id.0,"name":piece.name,"reason":format!("no face analysis for {}", cam.stem)}));
            continue;
        };
        let faces = faces(&tags);
        let (a, b) = (file_s(piece, &cam, piece.start), file_s(piece, &cam, piece.end()));
        let who = subjects(&faces, a, b);
        let Some(whole) = box_in(&faces, &who, a, b) else {
            skipped.push(json!({"clip":piece.id.0,"name":piece.name,"reason":"no face in this shot"}));
            continue;
        };
        let Some(src) = assembly_render::source_size(&s.project, piece.item) else { continue };
        let src = (src.0 as f64, src.1 as f64);
        let fit = if piece.scale_to_frame { (w / src.0).min(h / src.1) } else { 1.0 };
        // Punch-ins: emphasis moments of this camera inside the shot.
        if punch_on && !action("no_punch_in") {
            for t in tags.iter().filter(|t| matches!(t["kind"].as_str(), Some("energy_peak" | "laughter"))) {
                if t["confidence"].as_f64().unwrap_or(1.0) < MIN_CONFIDENCE {
                    continue;
                }
                let (Some(ts), Some(te)) = (t["start"].as_f64(), t["end"].as_f64()) else { continue };
                let start = timeline_s(piece, &cam, ts);
                let end = (start + (te - ts).clamp(PUNCH_MIN_S, PUNCH_MAX_S)).min(piece.end().seconds());
                let under_popup = popups.iter().any(|(a, b)| start < *b && *a < end);
                if start >= piece.start.seconds() + frame.seconds() && end - start >= 0.5 && !under_popup {
                    punches.push((piece.id, Punch { start, end, reason: t["kind"].as_str().unwrap_or("").replace('_', " ") }));
                }
            }
        }
        let pan_free = keyed.iter().any(|k| k.eq_ignore_ascii_case(&cam.name) || *k == cam.stem) || piece.effects.iter().any(|e| e.effect == "chroma_key");
        shots.push((piece.clone(), cam, faces, who, whole, src, fit, pan_free));
    }
    if shots.is_empty() && composed.is_empty() {
        return Err("No shot on this sequence has face analysis. Analyze faces for these cameras first; this step only reads the analysis.".into());
    }
    let kept = limit_punches(punches.iter().map(|(_, p)| p.clone()).collect(), if punch_on { per_minute } else { 0 }, min_hold);
    let mut out = Vec::new();
    let mut punch_count = 0;
    // One framing per camera for the whole sequence: the median of its shots' face boxes, so every cut back to a
    // camera lands on the same scale and position (spec 5). ponytail: median of per-shot medians, not of every tag.
    let mut typical: BTreeMap<(u64, Option<u32>), Vec<FaceBox>> = BTreeMap::new();
    for (_, cam, _, _, whole, ..) in &shots {
        typical.entry(cam.key).or_default().push(*whole);
    }
    for (piece, cam, faces, who, whole, src, fit, pan_free) in &shots {
        let whole = &typical.get(&cam.key).and_then(|v| median_box(v)).map_or(*whole, |t| steady(*whole, t, reframe));
        let mine: Vec<&Punch> = kept.iter().filter(|p| punches.iter().any(|(c, q)| *c == piece.id && q == *p)).collect();
        punch_count += mine.len();
        // Keyframe times: smoothing samples plus punch-in edges; none = one static framing.
        let mut times: Vec<Tick> = Vec::new();
        if smooth > 0.0 {
            let step = Tick::from_seconds_f64(smooth.max(min_hold).max(frame.seconds()));
            let mut t = piece.start;
            while t < piece.end() {
                times.push(t);
                t += step;
            }
        }
        let edges: Vec<(Tick, Tick)> =
            mine.iter().map(|p| (rate.snap_nearest(Tick::from_seconds_f64(p.start)), rate.snap_nearest(Tick::from_seconds_f64(p.end)))).collect();
        let punched = |t: Tick| edges.iter().any(|(a, b)| *a <= t && t < *b);
        for &(a, b) in &edges {
            times.extend([a - frame, a, b - frame]);
            if b < piece.end() {
                times.push(b);
            }
        }
        let moving = moves.as_ref().is_some_and(|m| m.touches(piece.start.seconds(), piece.end().seconds()));
        if let Some(m) = moves.as_ref().filter(|_| moving) {
            times.extend(m.times(piece.start.seconds(), (piece.end() - frame).seconds()).into_iter().map(|t| rate.snap_nearest(Tick::from_seconds_f64(t))));
        }
        if !times.is_empty() && !times.contains(&piece.start) {
            times.push(piece.start);
        }
        times.retain(|t| *t >= piece.start && *t < piece.end());
        times.sort();
        times.dedup();
        let at = |t: Tick| {
            let bx = if smooth > 0.0 {
                let c = file_s(piece, cam, t);
                box_in(faces, who, c - smooth / 2.0, c + smooth / 2.0).unwrap_or(*whole)
            } else {
                *whole
            };
            let p = if punched(t) { punch_scale } else { 1.0 };
            let (scale, mut pos) = framing(bx, *src, (w, h), *fit, headroom, zoom * p, reserve, share * p, &keep_clear, *pan_free);
            pos[0] += moves.as_ref().map_or(0.0, |m| m.offset(t.seconds()));
            (scale, pos)
        };
        let keys: Vec<Value> = if times.is_empty() {
            let (scale, pos) = at(piece.start);
            vec![json!({"media":Value::Null,"scale":round3(scale),"position":[round3(pos[0]),round3(pos[1])]})]
        } else {
            times
                .iter()
                .map(|t| {
                    let (scale, pos) = at(*t);
                    json!({"media":ticks(piece.effect_time_at(*t)),"scale":round3(scale),"position":[round3(pos[0]),round3(pos[1])],"ease":moving})
                })
                .collect()
        };
        out.push(json!({
            "clip":piece.id.0,"name":piece.name,"camera":cam.name,"subjects":who,
            "start":ticks(piece.start),"duration":ticks(piece.duration),"source_in":ticks(piece.source_in),
            "keys":keys,"punch_ins":mine.iter().map(|p| json!({"start":round3(p.start),"end":round3(p.end),"reason":p.reason})).collect::<Vec<_>>(),
        }));
    }
    let n = out.len();
    let board_note = moves.as_ref().map_or(String::new(), |m| format!(", moving to the left half under {} half-right graphic stretch(es)", m.windows.len()));
    Ok(json!({
        "kind":"picture_frame","binding":binding,"frame":[w,h],"reserve":reserve.json(),"framing":tightness,"shots":out,"two_ups":composed,"skipped":skipped,"tags_sha256":tags_sha(&cache),
        "summary":format!(
            "Frame {n} shot(s) on their faces with {punch_count} punch-in(s){board_note}{}; {} left as they are",
            if composed.is_empty() { String::new() } else { format!(", and compose {} two-up(s) from the two cameras", composed.len()) },
            skipped.len()
        ),
        "before":"Shots as recorded","after":if reserve == Reserve::default() {
            format!("{n} shot(s) framed for {w}x{h}")
        } else {
            format!("{n} shot(s) framed in the visible {}x{} (show graphics cover the rest)", w - reserve.left - reserve.right, h - reserve.top - reserve.bottom)
        },
        "provenance":"face analysis tags; no new inference",
    }))
}

/// Bezier influence of the lecture-board move on both handles: cubic-bezier(0.65, 0, 0.35, 1).
const MOVE_INFLUENCE: f64 = 0.65;

/// `half_right_moves` (lecture boards, product decision 2026-11-06): while a `half_right` graphic is up the shot moves left by
/// `shift` px at the same size (the board covers its right side, the frame edge crops its left), easing over `secs` at
/// the graphic's start and back over the last `secs` before its end. Graphics closer than `hold_gap` s join into one
/// stretch: the shot stays left between them (a move that reverses within seconds is worse than none).
pub(super) struct Moves {
    pub(super) shift: f64,
    pub(super) secs: f64,
    pub(super) windows: Vec<(f64, f64)>,
}
impl Moves {
    fn of(s: &Session, q: &Sequence, settings: &Value) -> Option<Moves> {
        if !settings.is_object() {
            return None;
        }
        let shift = num(settings, "shift_px", f64::from(q.settings.width) / 4.0);
        let (secs, gap) = (num(settings, "seconds", 0.6).max(0.05), num(settings, "hold_gap", 10.0));
        let mut boards: Vec<(f64, f64)> = q
            .video_tracks
            .iter()
            .filter(|t| t.enabled)
            .flat_map(|t| &t.items)
            .filter(|it| it.enabled && super::screen_layout::half_right(s, it))
            .map(|it| (it.start.seconds(), it.end().seconds()))
            .collect();
        boards.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut windows: Vec<(f64, f64)> = vec![];
        for (a, b) in boards {
            match windows.last_mut() {
                Some(last) if a - last.1 < gap => last.1 = last.1.max(b),
                _ => windows.push((a, b)),
            }
        }
        Some(Moves { shift, secs, windows })
    }
    /// Seconds the move takes in window `(a, b)` (half of a window too short for both moves).
    fn ramp(&self, (a, b): (f64, f64)) -> f64 {
        self.secs.min((b - a) / 2.0)
    }
    pub(super) fn touches(&self, a: f64, b: f64) -> bool {
        self.windows.iter().any(|w| w.0 < b && a < w.1)
    }
    /// Horizontal offset at `t` (0 or negative).
    pub(super) fn offset(&self, t: f64) -> f64 {
        let ease = |u: f64| assembly_project::keyframe::cubic_bezier_y_for_x(MOVE_INFLUENCE, 0.0, 1.0 - MOVE_INFLUENCE, 1.0, u.clamp(0.0, 1.0));
        self.windows.iter().find(|w| w.0 <= t && t <= w.1).map_or(0.0, |&(a, b)| {
            let m = self.ramp((a, b));
            -self.shift
                * if t < a + m {
                    ease((t - a) / m)
                } else if t > b - m {
                    ease((b - t) / m)
                } else {
                    1.0
                }
        })
    }
    /// Key times inside `[a, last]` (a piece): each move's start and end, plus the piece's own ends when a move is
    /// under way there (its value is read off the curve).
    pub(super) fn times(&self, a: f64, last: f64) -> Vec<f64> {
        let mut out = vec![];
        for &w in &self.windows {
            let m = self.ramp(w);
            out.extend([w.0, w.0 + m, w.1 - m, w.1]);
            for (x, y) in [(w.0, w.0 + m), (w.1 - m, w.1)] {
                out.extend([a, last].into_iter().filter(|t| x < *t && *t < y));
            }
        }
        out.retain(|t| (a..=last).contains(t));
        out
    }
}

/// Popups on screen (sequence seconds, spec 5: no punch-in while one is up): graphics laid out as a corner card or a
/// center modal, or sitting inside the corner card region (a lower third), as captions `avoid: "auto"` reads them.
/// ponytail: by layout until the clip records its element role; then read role == popup.
fn popup_windows(s: &Session, q: &Sequence) -> Vec<(f64, f64)> {
    let popup = |scene: &Value, layout: Option<&str>| match layout {
        Some(l) => l == "corner_card" || l == "center_modal",
        None => {
            let (w, h) = (scene["width"].as_f64().filter(|w| *w > 0.0).unwrap_or(1920.0), scene["height"].as_f64().filter(|h| *h > 0.0).unwrap_or(1080.0));
            scene["layers"].as_array().is_some_and(|l| !l.is_empty())
                && super::graphic_helpers::layout_region("corner_card", w, h).is_some_and(|r| super::graphic_helpers::outside_region(scene, r).is_empty())
        }
    };
    q.video_tracks
        .iter()
        .filter(|t| t.enabled)
        .flat_map(|t| &t.items)
        .filter(|it| it.enabled)
        .filter_map(|it| {
            let meta = crate::podcast_scene::metadata(s.project.podcast_graphics.get(&it.item)?);
            popup(&meta["recipe"], meta["source"]["layout"].as_str()).then(|| (it.start.seconds(), it.end().seconds()))
        })
        .collect()
}

/// Multi-camera angle index by name.
fn angle_named(s: &Session, piece: &TrackItem, name: &str) -> Result<u32> {
    let cams = s.project.sequence(piece.item).and_then(|q| q.multicam.as_ref()).ok_or("Not a multi-camera clip")?;
    cams.cameras
        .iter()
        .position(|c| c.name.eq_ignore_ascii_case(name.trim()))
        .map(|i| i as u32)
        .ok_or_else(|| format!("No camera angle named \"{}\"", name.trim()))
}
/// Two-up pieces to compose, as (left piece, its right-half copy if there is one): in the stacked camera layout (four
/// or more copies of one piece, one per track) the top two copies; else multi-camera pieces showing the composite
/// angle (`two_up.angle`, default the first picture angle), plus pairs a previous run composed (a piece with a copy
/// of itself on a higher track).
fn two_up_pieces<'a>(s: &Session, q: &'a Sequence, two_up: &Value) -> Result<Vec<(&'a TrackItem, Option<TrackItem>)>> {
    let clips = video_clips(q);
    let twin = |a: &TrackItem, b: &TrackItem| a.id != b.id && a.item == b.item && a.start == b.start && a.duration == b.duration && a.source_in == b.source_in;
    let mut out = Vec::new();
    for (k, piece) in clips.iter().filter(|(_, p)| p.multicam.is_some_and(|m| m.enabled)) {
        let above: Vec<&TrackItem> = clips.iter().filter(|(j, o)| j > k && twin(piece, o)).map(|(_, o)| *o).collect();
        let below = clips.iter().filter(|(j, o)| j < k && twin(piece, o)).count();
        // The stacked layout: three or more other tracks hold the same multi-camera clip over this piece. Each track is
        // cut only where it turns on or off, so its pieces need not line up with the others' (A and B are cut at every
        // switch, AB only where the two-up starts or ends). Only the second-highest stack track pairs with its twin
        // on the top track; A and B are single shots, even where they happen to line up with each other.
        let stacked: std::collections::BTreeSet<usize> = clips
            .iter()
            .filter(|(j, o)| j != k && o.item == piece.item && o.multicam.is_some() && o.start < piece.end() && piece.start < o.end())
            .map(|(j, _)| *j)
            .collect();
        if stacked.len() >= 3 {
            if stacked.iter().filter(|j| *j > k).count() == 1
                && let Some(top) = above.first()
            {
                out.push((*piece, Some((*top).clone())));
            }
            continue; // a single-camera track of the stack, or the top copy
        }
        if below > 0 {
            continue; // the right half of a pair
        }
        let upper = above.first().map(|o| (*o).clone());
        let composite = match two_up["angle"].as_str().filter(|a| !a.trim().is_empty()) {
            Some(name) => angle_named(s, piece, name)?,
            None => s.project.sequence(piece.item).and_then(|q| q.multicam.as_ref()).and_then(|m| m.first_video_angle()).unwrap_or(0) as u32,
        };
        if upper.is_some() || piece.multicam.is_some_and(|m| m.angle == composite) {
            out.push((*piece, upper));
        }
    }
    Ok(out)
}
/// One composed two-up's cameras: the left and right angles and, for each, the face box over the piece, the picture
/// size and the scale-to-frame factor (laid out by `compose_two_up`).
#[allow(clippy::type_complexity)]
fn two_up_sides(
    s: &Session,
    dir: &Path,
    cache: &mut BTreeMap<String, Option<(Vec<Value>, String)>>,
    piece: &TrackItem,
    two_up: &Value,
    seq: (f64, f64),
) -> std::result::Result<([u32; 2], [(FaceBox, (f64, f64), f64); 2]), String> {
    let name = |k: &str| two_up[k].as_str().filter(|n| !n.trim().is_empty()).ok_or(format!("Composed two-up needs its {k} camera"));
    let angles = [angle_named(s, piece, name("left")?)?, angle_named(s, piece, name("right")?)?];
    let mut sides = Vec::new();
    for angle in angles {
        let cam = camera_at(s, piece, Some(angle)).ok_or("A two-up camera has no picture here")?;
        let tags = tags_for(dir, &cam.stem, cache).ok_or_else(|| format!("no face analysis for {}", cam.stem))?;
        let faces = faces(&tags);
        let (a, b) = (file_s(piece, &cam, piece.start), file_s(piece, &cam, piece.end()));
        let bx = box_in(&faces, &subjects(&faces, a, b), a, b).ok_or_else(|| format!("no face of {} in this shot", cam.name))?;
        // The angle's own clip in the source sequence gives the picture size.
        let src = s.project.sequence(piece.item).and_then(|q| {
            let track = q.multicam.as_ref()?.cameras.get(angle as usize)?.video_track?;
            let clip = q.video_tracks.iter().find(|t| t.id == track)?.items.first()?;
            assembly_render::source_size(&s.project, clip.item)
        });
        let (sw, sh) = src.map(|(a, b)| (a as f64, b as f64)).ok_or("A two-up camera has no picture size")?;
        let fit = if piece.scale_to_frame { (seq.0 / sw).min(seq.1 / sh) } else { 1.0 };
        sides.push((bx, (sw, sh), fit));
    }
    let (Some(&left), Some(&right)) = (sides.first(), sides.get(1)) else { return Err("Composed two-up needs two cameras".into()) };
    Ok((angles, [left, right]))
}

/// The clip still where the plan saw it, else the timeline changed under the plan.
fn same_clip(c: &Session, plan: &Value) -> Result<ClipId> {
    let clip = ClipId(plan["clip"].as_u64().ok_or("Clip missing")?);
    let q = c.active_sequence().ok_or("Open the sequence this step works on")?;
    let it = q.find_item(clip).map(|(_, it)| it);
    let same = it.is_some_and(|it| {
        Some(it.start.0) == plan["start"].as_i64() && Some(it.duration.0) == plan["duration"].as_i64() && Some(it.source_in.0) == plan["source_in"].as_i64()
    });
    if !same {
        return Err(format!("\"{}\" moved after this step was planned; run it again", plan["name"].as_str().unwrap_or("A clip")));
    }
    Ok(clip)
}
fn run(c: &mut Session, id: &str, p: Value) -> Result<Value> {
    c.execute(id, p).map_err(|e| e.to_string())
}

fn apply_frame(c: &mut Session, proposal: &Value) -> Result<Value> {
    let shots = proposal["shots"].as_array().ok_or("The framing plan has no shots")?;
    for shot in shots {
        let clip = same_clip(c, shot)?.0;
        let keys = shot["keys"].as_array().ok_or("Framing keys missing")?;
        for param in ["scale", "position"] {
            let animated = c
                .active_sequence()
                .and_then(|q| q.find_item(ClipId(clip)))
                .and_then(|(_, it)| it.effect("motion").and_then(|m| m.param(param)).map(|p| !p.keyframes.is_empty()))
                .unwrap_or(false);
            if animated {
                // Rerun replaces earlier framing instead of stacking on it.
                run(c, "effects.toggleAnimation", json!({"clip":clip,"effect":"motion","param":param}))?;
            }
            if let [only] = keys.as_slice() {
                run(c, "effects.setParam", json!({"clip":clip,"effect":"motion","param":param,"value":only[param]}))?;
                continue;
            }
            for k in keys {
                let at = k["media"].as_i64().ok_or("Keyframe time missing")?;
                run(c, "effects.addKeyframe", json!({"clip":clip,"effect":"motion","param":param,"mediaTime":at}))?;
                run(c, "effects.setKeyframe", json!({"clip":clip,"effect":"motion","param":param,"mediaTime":at,"value":k[param]}))?;
                if k["ease"] == true {
                    // The board's move curve (MOVE, cubic-bezier(0.65, 0, 0.35, 1)): flat Bezier handles, 65 % influence.
                    run(c, "effects.setInterpolation", json!({"clip":clip,"effect":"motion","param":param,"mediaTime":at,"interpolation":"bezier"}))?;
                    run(
                        c,
                        "effects.setKeyframe",
                        json!({"clip":clip,"effect":"motion","param":param,"mediaTime":at,"inInfluence":MOVE_INFLUENCE,"outInfluence":MOVE_INFLUENCE}),
                    )?;
                }
            }
        }
    }
    let two_ups = proposal["two_ups"].as_array().map_or(&[][..], Vec::as_slice);
    let halves_track = guest_track(c, two_ups)?;
    for t in two_ups {
        let left = same_clip(c, &t["piece"])?;
        let right = match t["upper"].is_null() {
            false => same_clip(c, &t["upper"])?,
            true => {
                // The right half: the same multi-camera clip, same moment, on the track right above the cameras.
                let p = &t["piece"];
                let track = halves_track.ok_or("No track for the two-up's right half")?;
                let placed = run(
                    c,
                    "timeline.place",
                    json!({"item":t["item"],"track":format!("V{track}"),"time":p["start"],"sourceIn":p["source_in"],"duration":p["duration"],"audio":false}),
                )?;
                ClipId(placed["clips"][0].as_u64().ok_or("Two-up placement failed")?)
            }
        };
        for (clip, half) in [(left, &t["left"]), (right, &t["right"])] {
            run(c, "multicam.switchAngle", json!({"angle":half["angle"],"clips":[clip.0],"videoOnly":true}))?;
            let it = c.active_sequence().and_then(|q| q.find_item(clip)).map(|(_, it)| it.clone()).ok_or("A two-up piece is gone")?;
            for param in ["scale", "position"] {
                if it.effect("motion").and_then(|m| m.param(param)).is_some_and(|p| !p.keyframes.is_empty()) {
                    run(c, "effects.toggleAnimation", json!({"clip":clip.0,"effect":"motion","param":param}))?;
                }
                run(c, "effects.setParam", json!({"clip":clip.0,"effect":"motion","param":param,"value":half[param]}))?;
            }
            if !it.effects.iter().any(|e| e.effect == "crop") {
                run(c, "effects.apply", json!({"clips":[clip.0],"effect":"crop"}))?;
            }
            for (k, param) in ["left", "top", "right", "bottom"].iter().enumerate() {
                run(c, "effects.setParam", json!({"clip":clip.0,"effect":"crop","param":param,"value":half["crop"][k]}))?;
            }
        }
    }
    Ok(json!({"operation":"shot-frame","sequence":c.state.active_sequence.map(|id| id.0),"shots":shots.len(),"two_ups":two_ups.len()}))
}

// ---------------------------------------------------------------- color.apply

/// The show look: `look` setting, else the `look` field of the show's style kit file. A string is a LUT reference
/// (`builtin:<id>` or `lib:<id>`); an object is `{lut?, params?}` with colour grade settings by parameter id.
fn look(settings: &Value) -> Result<Value> {
    if let Some(l) = settings["look"].as_str().filter(|l| !l.trim().is_empty()) {
        return Ok(json!({"lut":l}));
    }
    let Some(path) = settings["style_kit"].as_str().filter(|p| !p.trim().is_empty()) else { return Ok(Value::Null) };
    let size = std::fs::metadata(path).map_err(|e| format!("Style kit {path}: {e}"))?.len();
    if size > MAX_KIT_BYTES {
        return Err(format!("Style kit {path} is larger than 1 MiB"));
    }
    let kit: Value = serde_json::from_slice(&std::fs::read(path).map_err(|e| format!("Style kit {path}: {e}"))?)
        .map_err(|e| format!("Style kit {path}: not valid JSON: {e}"))?;
    match &kit["look"] {
        Value::Null => Ok(Value::Null),
        Value::String(l) => Ok(json!({"lut":l})),
        Value::Object(o) if o.keys().all(|k| k == "lut" || k == "params") && (o.get("params").is_none_or(Value::is_object)) => Ok(kit["look"].clone()),
        _ => Err("The style kit's look must be a LUT name or {lut, params}".into()),
    }
}

pub fn plan_color(s: &Session, binding: &Value, settings: &Value) -> Result<Value> {
    let q = bound(s, binding)?;
    let mut groups: Vec<(Camera, Vec<&TrackItem>)> = Vec::new();
    for (_, piece) in video_clips(q) {
        let Some(cam) = camera(s, piece) else { continue };
        match groups.iter_mut().find(|(c, _)| c.key == cam.key) {
            Some((_, list)) => list.push(piece),
            None => groups.push((cam, vec![piece])),
        }
    }
    if groups.is_empty() {
        return Err("No camera footage on this sequence to color".into());
    }
    let auto = settings["auto_correct"].as_bool().unwrap_or(true);
    let match_to = settings["match_to"].as_str().map(str::trim).filter(|m| !m.is_empty());
    let reference = match match_to {
        Some(name) => {
            Some(groups.iter().position(|(c, _)| c.name.eq_ignore_ascii_case(name)).ok_or_else(|| format!("No camera named \"{name}\" on this sequence"))?)
        }
        None => None,
    };
    let look = look(settings)?;
    let strength = num(settings, "strength", 1.0);
    let auto_strength = num(settings, "auto_strength", AUTO_STRENGTH).clamp(0.0, 1.0);
    let auto_max = num(settings, "auto_max_exposure", AUTO_MAX_EV).clamp(0.0, 2.0);
    if !auto && reference.is_none() && look.is_null() {
        return Err("Nothing to do: turn on auto-correct, choose a camera to match to, or set a look".into());
    }
    let reference_time = reference.and_then(|r| groups.get(r)).and_then(|g| g.1.first()).map(|first| ticks(first.start + Tick(first.duration.0 / 2)));
    let clip = |p: &TrackItem| json!({"clip":p.id.0,"name":p.name,"start":ticks(p.start),"duration":ticks(p.duration),"source_in":ticks(p.source_in)});
    let cameras: Vec<Value> = groups
        .iter()
        .enumerate()
        .map(|(k, (cam, list))| json!({"camera":cam.name,"reference":Some(k) == reference,"clips":list.iter().map(|p| clip(p)).collect::<Vec<_>>()}))
        .collect();
    let mut steps = Vec::new();
    if auto {
        steps.push(format!(
            "gentle auto-correct of {} camera(s) ({:.0}% strength, at most {auto_max:.2} stop; cameras already in range are left as recorded)",
            groups.len(),
            auto_strength * 100.0
        ));
    }
    if let Some((cam, _)) = reference.and_then(|r| groups.get(r)) {
        steps.push(format!("match to {}", cam.name));
    }
    if !look.is_null() {
        steps.push("apply the show look on one Look adjustment layer above the cameras".into());
    }
    Ok(json!({
        "kind":"picture_color","binding":binding,"auto_correct":auto,"auto_strength":auto_strength,"auto_max_exposure":auto_max,"reference_time":reference_time,"look":look,"strength":strength,"cameras":cameras,
        "summary":format!("Color: {}", steps.join(", ")),
        "before":"Footage as recorded","after":format!("{} camera(s) colored", groups.len()),
    }))
}

/// Auto-correct defaults: how much of the full correction to take, and the most exposure it may change (stops).
pub const AUTO_STRENGTH: f64 = 0.5;
pub const AUTO_MAX_EV: f64 = 0.5;
/// Whites / blacks move at most this far (of the editor's -100..100).
const AUTO_MAX_RANGE: f64 = 25.0;

/// Conservative auto tone from a frame's linear luma at 0.5 % / 50 % / 99.5 %: (exposure stops, whites, blacks), or
/// None when the camera is already in range (median within half a stop of mid grey, highlights neither dull nor
/// clipped, blacks down). The full correction (median to mid grey, ends stretched) is scaled by `strength`, capped at
/// `max_ev` stops, and never lifts the brightest 0.5 % (on a webcam, usually skin against a darker room) past 90 %,
/// so faces do not blow out. Talking heads in dark rooms sit well under mid grey on purpose; this keeps that.
pub fn gentle_tone(lo: f64, median: f64, hi: f64, strength: f64, max_ev: f64) -> Option<(f64, f64, f64)> {
    let enc = |v: f64| assembly_color::linear_to_srgb(v.max(0.0) as f32) as f64;
    let raw = (0.18 / median.max(1e-4)).log2();
    if raw.abs() <= 0.5 && (0.80..=0.98).contains(&enc(hi)) && enc(lo) <= 0.08 {
        return None;
    }
    let headroom = (0.9 / hi.max(1e-4)).log2().max(0.0);
    let ev = ((raw * strength).clamp(-max_ev, max_ev.min(headroom)) * 20.0).round() / 20.0;
    let k = 2f64.powf(ev);
    // The editor's Basic tone: whites map 1 - 0.15 w to 1, blacks map -0.15 b to 0.
    let whites = ((1.0 - enc(hi * k)) / 0.15 * 100.0 * strength).clamp(-AUTO_MAX_RANGE, AUTO_MAX_RANGE).round();
    let blacks = (-enc(lo * k) / 0.15 * 100.0 * strength).clamp(-AUTO_MAX_RANGE, 0.0).round();
    Some((ev, whites, blacks))
}

/// Linear luma stats of `clip`'s picture as it enters its colour grade effect, at the playhead.
fn measure(c: &Session, clip: ClipId) -> Result<(f64, f64, f64)> {
    let idx = c
        .active_sequence()
        .and_then(|q| q.find_item(clip))
        .and_then(|(_, it)| it.effects.iter().position(|e| e.effect == "color_grade"))
        .ok_or("The clip has no Color Grade")?;
    let project = crate::color_pick::isolated(c, clip, idx, None).map_err(|e| e.to_string())?;
    let image = crate::color_pick::render_input(c, &project).map_err(|e| e.to_string())?;
    crate::color::tone_stats(&image).ok_or_else(|| "The frame has no picture to measure".into())
}

fn apply_color(c: &mut Session, proposal: &Value) -> Result<Value> {
    let playhead = c.playhead();
    let mid = |p: &Value| Tick(p["start"].as_i64().unwrap_or(0) + p["duration"].as_i64().unwrap_or(0) / 2);
    let cameras = proposal["cameras"].as_array().ok_or("The color plan has no cameras")?;
    let mut report = Vec::new();
    for cam in cameras {
        let clips = cam["clips"].as_array().ok_or("Camera without clips")?;
        let ids = clips.iter().map(|p| same_clip(c, p).map(|id| id.0)).collect::<Result<Vec<_>>>()?;
        if ids.is_empty() {
            return Err("Camera without clips".into());
        }
        // Auto-correct: measure each camera once on its first shot that is turned on, then the same correction on all
        // its shots (those turned off too) so the camera stays consistent from cut to cut.
        let on = |c: &Session, id: u64| c.active_sequence().and_then(|q| q.find_item(ClipId(id))).is_some_and(|(_, it)| it.enabled);
        let shown = clips.iter().zip(&ids).find(|(_, id)| on(c, **id));
        if proposal["auto_correct"] == true && shown.is_none() {
            report.push(json!({"camera":cam["camera"],"changed":false,"note":"turned off everywhere; left as recorded"}));
        }
        if let (true, Some((first, first_id))) = (proposal["auto_correct"] == true, shown) {
            for id in &ids {
                let has =
                    c.active_sequence().and_then(|q| q.find_item(ClipId(*id))).is_some_and(|(_, it)| it.effects.iter().any(|e| e.effect == "color_grade"));
                if !has {
                    run(c, "effects.apply", json!({"clips":[id],"effect":"color_grade"}))?;
                }
            }
            c.set_playhead(mid(first));
            let (lo, median, hi) = measure(c, ClipId(*first_id))?;
            let strength = proposal["auto_strength"].as_f64().unwrap_or(AUTO_STRENGTH);
            let tone = gentle_tone(lo, median, hi, strength, proposal["auto_max_exposure"].as_f64().unwrap_or(AUTO_MAX_EV));
            let (exposure, whites, blacks) = tone.unwrap_or((0.0, 0.0, 0.0));
            for id in &ids {
                for (param, value) in [("exposure", exposure), ("whites", whites), ("blacks", blacks), ("contrast", 0.0), ("highlights", 0.0), ("shadows", 0.0)]
                {
                    run(c, "effects.setParam", json!({"clip":id,"effect":"color_grade","param":param,"value":value}))?;
                }
            }
            report.push(json!({
                "camera":cam["camera"],"measured":{"black":round3(lo),"median":round3(median),"white":round3(hi)},
                "changed":tone.is_some(),"exposure":exposure,"whites":whites,"blacks":blacks,
                "note":if tone.is_some() { "gently corrected" } else { "already in range; left as recorded" },
            }));
        }
        if let Some(reference) = proposal["reference_time"].as_i64().filter(|_| cam["reference"] != true) {
            // ponytail: each shot matched on its own middle frame; per-camera match + copy if shots drift apart.
            for (p, id) in clips.iter().zip(&ids) {
                c.set_playhead(mid(p));
                run(c, "color.applyMatch", json!({"clip":id,"referenceTime":reference}))?;
            }
        }
    }
    c.set_playhead(playhead);
    let look = if proposal["look"].is_object() { json!(look_layer(c, proposal)?.0) } else { Value::Null };
    Ok(json!({"operation":"color-apply","sequence":c.state.active_sequence.map(|id| id.0),"cameras":cameras.len(),"auto_correct":report,"look_clip":look}))
}

/// Name of the show look's adjustment layer and of the track it sits on.
pub const LOOK: &str = "Look";

/// The show look on one adjustment layer named "Look", on its own "Look" track right above the camera tracks (above
/// the multi-camera pieces when there are any, so b-roll and graphics stay over it), spanning the sequence. A rerun
/// clears that track and lays a fresh layer instead of stacking a second one.
fn look_layer(c: &mut Session, proposal: &Value) -> Result<ClipId> {
    let q = c.active_sequence().ok_or("Open the sequence this step works on")?;
    let (track, old) = match q.video_tracks.iter().position(|t| t.name == LOOK) {
        Some(k) => (k + 1, q.video_tracks.get(k).map(|t| t.items.iter().map(|i| i.id.0).collect::<Vec<_>>()).unwrap_or_default()),
        None => {
            let cams: Vec<(usize, bool)> = video_clips(q).into_iter().filter(|(_, p)| camera(c, p).is_some()).map(|(k, p)| (k, p.multicam.is_some())).collect();
            let multi = cams.iter().any(|(_, m)| *m);
            let top = cams.iter().filter(|(_, m)| *m || !multi).map(|(k, _)| *k).max().ok_or("No camera footage on this sequence to color")?;
            run(c, "sequence.addTracks", json!({"video":1,"audio":0,"videoPlacement":format!("V{}", top + 1)}))?;
            run(c, "timeline.setTrack", json!({"track":format!("V{}", top + 2),"name":LOOK}))?;
            (top + 2, Vec::new())
        }
    };
    if !old.is_empty() {
        run(c, "timeline.select", json!({"clips":old,"linked":false}))?;
        run(c, "edit.clear", json!({}))?;
    }
    let end = c.active_sequence().map(Sequence::duration).filter(|d| d.0 > 0).ok_or("The sequence is empty")?;
    let item = run(c, "file.newAdjustmentLayer", json!({"seconds":end.seconds()}))?["item"].as_u64().ok_or("Look layer missing")?;
    run(c, "clip.rename", json!({"item":item,"name":LOOK}))?;
    let placed = run(c, "timeline.place", json!({"item":item,"track":format!("V{track}"),"time":0,"sourceIn":0,"duration":end.0,"audio":false}))?;
    let id = placed["clips"][0].as_u64().ok_or("Look placement failed")?;
    run(c, "effects.apply", json!({"clips":[id],"effect":"color_grade"}))?;
    let look = &proposal["look"];
    if let Some(lut) = look["lut"].as_str() {
        run(c, "color.setLook", json!({"clip":id,"lut":lut}))?;
        let intensity = (proposal["strength"].as_f64().unwrap_or(1.0) * 100.0).clamp(0.0, 200.0);
        run(c, "effects.setParam", json!({"clip":id,"effect":"color_grade","param":"look_intensity","value":intensity}))?;
    }
    for (param, value) in look["params"].as_object().into_iter().flatten() {
        run(c, "effects.setParam", json!({"clip":id,"effect":"color_grade","param":param,"value":value}))?;
    }
    Ok(ClipId(id))
}

// ---------------------------------------------------------------- clip.stabilize

pub const STABILIZE_METHODS: [&str; 4] = ["position", "position_scale_rotation", "perspective", "subspace_warp"];

pub fn plan_stabilize(s: &Session, binding: &Value, footage_log: Option<&Value>, settings: &Value) -> Result<Value> {
    let q = bound(s, binding)?;
    let chosen: Vec<u64> = settings["clips"].as_array().into_iter().flatten().filter_map(Value::as_u64).collect();
    let mut cache = BTreeMap::new();
    let mut picked = Vec::new();
    for (_, piece) in video_clips(q) {
        let take = if chosen.is_empty() {
            // All handheld clips: the footage analysis marks shaky camera stretches.
            let dir = footage_log.and_then(|f| f["analysis_dir"].as_str()).ok_or("Choose clips, or connect a footage log with handheld-camera analysis")?;
            camera(s, piece).is_some_and(|cam| {
                let (a, b) = (file_s(piece, &cam, piece.start), file_s(piece, &cam, piece.end()));
                tags_for(Path::new(dir), &cam.stem, &mut cache)
                    .is_some_and(|tags| tags.iter().any(|t| t["kind"] == "handheld" && t["end"].as_f64() > Some(a) && t["start"].as_f64() < Some(b)))
            })
        } else {
            chosen.contains(&piece.id.0)
        };
        if take {
            picked.push(
                json!({"clip":piece.id.0,"name":piece.name,"start":ticks(piece.start),"duration":ticks(piece.duration),"source_in":ticks(piece.source_in)}),
            );
        }
    }
    if let Some(missing) = chosen.iter().find(|id| !picked.iter().any(|p| p["clip"] == **id)) {
        return Err(format!("Clip {missing} is not a video clip on this sequence"));
    }
    if picked.is_empty() {
        return Err("No handheld clips found on this sequence; choose the clips to stabilize".into());
    }
    let method = settings["method"].as_str().unwrap_or("position_scale_rotation");
    let method_index = STABILIZE_METHODS.iter().position(|m| *m == method).ok_or_else(|| format!("Unknown method {method}"))?;
    let n = picked.len();
    Ok(json!({
        "kind":"picture_stabilize","binding":binding,"clips":picked,
        "smoothness":num(settings, "smoothness", 50.0),"method":method_index,"crop_less":num(settings, "crop_less", 50.0),
        "tags_sha256":tags_sha(&cache),
        "summary":format!("Stabilize {n} clip(s); the editor analyzes each one as it plays"),
        "before":"Camera shake as recorded","after":format!("{n} clip(s) stabilized"),
    }))
}

fn apply_stabilize(c: &mut Session, proposal: &Value) -> Result<Value> {
    let clips = proposal["clips"].as_array().ok_or("The plan has no clips")?;
    for p in clips {
        let clip = same_clip(c, p)?.0;
        let has = c.active_sequence().and_then(|q| q.find_item(ClipId(clip))).is_some_and(|(_, it)| it.effects.iter().any(|e| e.effect == "stabilizer"));
        if !has {
            run(c, "effects.apply", json!({"clips":[clip],"effect":"stabilizer"}))?;
        }
        for param in ["smoothness", "method", "crop_less"] {
            run(c, "effects.setParam", json!({"clip":clip,"effect":"stabilizer","param":param,"value":proposal[param]}))?;
        }
    }
    Ok(json!({"operation":"clip-stabilize","sequence":c.state.active_sequence.map(|id| id.0),"clips":clips.len()}))
}

// ---------------------------------------------------------------- clip.key

/// Name of the background clip `clip.key` lays under the keyed camera (a rerun finds and replaces it).
pub(super) const KEY_BACKGROUND: &str = "Key background";
/// Chroma Key settings `clip.key` writes besides its own settings (a clean screen, the editor's presenter defaults).
const KEY_FIXED: [(&str, f64); 3] = [("pedestal", 30.0), ("contrast", 25.0), ("shadow", 0.0)];

/// The background behind the keyed camera: the `background` setting, else the show style kit's `background`, else
/// none. `{type: none}`, `{type: color, color}`, `{type: gradient, colors: [from, to], angle}` (degrees; 0 = `from` on
/// the left, 90 = `from` on top) or `{type: media, item}` (a project item).
fn key_background(s: &Session, settings: &Value) -> Result<Value> {
    let kit = super::show_library::style_kit(s);
    let bg = match &settings["background"] {
        Value::Null => kit.as_ref().map(|k| k["background"].clone()).filter(|b| !b.is_null()).unwrap_or_else(|| json!({"type":"none"})),
        b => b.clone(),
    };
    let color = |v: &Value| v.as_str().filter(|c| super::node_registry::is_color(c)).map(str::to_owned);
    match bg["type"].as_str() {
        Some("none") => Ok(json!({"type":"none"})),
        Some("color") => Ok(json!({"type":"color","color":color(&bg["color"]).ok_or("Background color must be #RRGGBB")?})),
        Some("gradient") => {
            let colors: Vec<String> = bg["colors"].as_array().into_iter().flatten().filter_map(color).collect();
            let [from, to] = colors.as_slice() else { return Err("A gradient background needs two #RRGGBB colors".into()) };
            let angle = bg["angle"].as_f64().filter(|a| a.is_finite()).unwrap_or(0.0).rem_euclid(360.0);
            Ok(json!({"type":"gradient","colors":[from, to],"angle":angle}))
        }
        Some("media") => {
            let item = bg["item"].as_u64().ok_or("Choose the background media (a project item)")?;
            s.project.item(ItemId(item)).ok_or_else(|| format!("Background item {item} is not in the project"))?;
            Ok(json!({"type":"media","item":item}))
        }
        _ => Err("Background type is none, color, gradient or media".into()),
    }
}
/// Gradient end points (frame pixels) for `angle` degrees across a `w` x `h` frame: corner to corner along the angle.
pub fn gradient_points(angle: f64, w: f64, h: f64) -> ([f64; 2], [f64; 2]) {
    let (sin, cos) = angle.to_radians().sin_cos();
    let half = ((w * cos).abs() + (h * sin).abs()) / 2.0;
    let (cx, cy) = (w / 2.0, h / 2.0);
    ([round3(cx - half * cos), round3(cy - half * sin)], [round3(cx + half * cos), round3(cy + half * sin)])
}

/// Most `clip.key` crops off each side and the top where the screen does not reach (% of the picture).
pub const EDGE_CROP_MAX: f64 = 8.0;
/// Frames `clip.key` looks at per camera to find where the screen ends.
const EDGE_SAMPLES: usize = 5;
/// Room at a side is looked for this far in (share of the width); a row where the screen starts further in has a
/// person, a desk or a mic arm in front of it.
const SIDE_SEARCH: f64 = 0.15;
/// Columns sampled across a frame when looking for the screen's edges.
const EDGE_SAMPLE_WIDTH: f64 = 192.0;

/// Shares of a frame (left, top, right) that the screen does not reach (spec 10). A side: the widest run of room from
/// that edge to the screen in any row, counting only rows where the screen starts within [`SIDE_SEARCH`] of the
/// width: a screen hung at a slant leaves a wedge of room in a lower corner, and a row where the screen starts
/// further in is a person, a desk or a mic arm in front of it, not room. The top: the rows in which under 60 % of the
/// pixels are the screen color, up to the first one where more are, at most half the frame. Nothing when under a
/// fifth of the frame is screen (not a screen shot). `rgba`: 8-bit RGBA rows; `key`: the screen color. Brightness is
/// ignored (shadows on the screen still count) by comparing chromaticity.
pub fn unkeyed_edges(rgba: &[u8], w: usize, h: usize, key: [u8; 3]) -> [f64; 3] {
    let chroma = |r: u8, g: u8, b: u8| {
        let sum = f64::from(r) + f64::from(g) + f64::from(b);
        (sum >= 30.0).then(|| (f64::from(r) / sum, f64::from(g) / sum))
    };
    let Some(k) = chroma(key[0], key[1], key[2]) else { return [0.0; 3] };
    let n = w.saturating_mul(h);
    if n == 0 || rgba.len() < n.saturating_mul(4) {
        return [0.0; 3];
    }
    let screen: Vec<bool> = rgba
        .chunks_exact(4)
        .take(n)
        .map(|p| match p {
            [r, g, b, _] => chroma(*r, *g, *b).is_some_and(|c| (c.0 - k.0).hypot(c.1 - k.1) < 0.12),
            _ => false,
        })
        .collect();
    if screen.iter().filter(|s| **s).count() * 5 < n {
        return [0.0; 3];
    }
    let at = |x: usize, y: usize| screen.get(y * w + x).copied().unwrap_or(false);
    let within = ((SIDE_SEARCH * w as f64) as usize).max(1);
    let side = |xs: &dyn Fn(usize) -> usize| (0..h).filter_map(|y| (0..within).find(|k| at(xs(*k), y))).max().unwrap_or(0) as f64 / w as f64;
    let row = |y: usize| (0..w).filter(|x| at(*x, y)).count() as f64 / w as f64;
    let top = (0..h / 2).take_while(|y| row(*y) < 0.6).count() as f64 / h as f64;
    [side(&|k| k), top, side(&|k| w - 1 - k)]
}

/// Edge crop (left, top, right, bottom % of the picture) for one keyed camera: what the screen does not reach in a few
/// of its frames, at most `max` % per edge and never into the person: the sides stop a face width beside the face
/// (the shoulders), the top a quarter face above it (the hair), the bottom is never cropped.
fn edge_crop(s: &Session, cams: &[(&TrackItem, Camera)], key: [u8; 3], person: Option<FaceBox>, max: f64) -> [f64; 4] {
    let Some((_, first)) = cams.first() else { return [0.0; 4] };
    let Some((sw, _)) = assembly_render::source_size(&s.project, first.item) else { return [0.0; 4] };
    let provider = s.media.provider(s.project.clone(), s.services.clone());
    let scale = (EDGE_SAMPLE_WIDTH / f64::from(sw.max(1))).min(1.0) as f32;
    let step = (cams.len() / EDGE_SAMPLES).max(1);
    let mut found = [0.0f64; 3];
    for (piece, cam) in cams.iter().step_by(step).take(EDGE_SAMPLES) {
        let mid = file_s(piece, cam, piece.start + Tick(piece.duration.0 / 2));
        let Some(img) = assembly_render::render_item(&s.project, cam.item, Tick::from_seconds_f64(mid.max(0.0)), scale, &provider) else { continue };
        for (f, e) in found.iter_mut().zip(unkeyed_edges(&img.to_rgba8(), img.w, img.h, key)) {
            *f = f.max(e);
        }
    }
    let limit = person.map_or([1.0; 3], |b| [b.x - b.w, b.y - b.h / 4.0, 1.0 - (b.x + 2.0 * b.w)]);
    let [l, t, r] = std::array::from_fn(|i| {
        let v = found[i].min(limit[i]).min(max / 100.0).max(0.0);
        // A sliver is noise along the screen's edge, not a strip of room.
        if v < 0.005 { 0.0 } else { round3(100.0 * v) }
    });
    [l, t, r, 0.0]
}

/// Plan: key the chroma screen out of every shot of one camera (in a multi-camera edit, only the pieces showing that
/// angle) with the editor's Chroma Key, crop the edges the screen does not reach, and lay the chosen background under
/// them. The person's box (for the crop limit) comes from the footage log's face analysis when it is connected.
pub fn plan_key(s: &Session, binding: &Value, footage_log: Option<&Value>, settings: &Value) -> Result<Value> {
    let q = bound(s, binding)?;
    let want = settings["camera"].as_str().map(str::trim).filter(|c| !c.is_empty()).ok_or("Choose the camera to key (its angle or file name)")?;
    let stem = Path::new(want).file_stem().map_or_else(|| want.to_owned(), |n| n.to_string_lossy().into_owned());
    let key_color = settings["key_color"].as_str().unwrap_or("#00B140");
    if !super::node_registry::is_color(key_color) {
        return Err("Key color must be #RRGGBB".into());
    }
    let pieces: Vec<(&TrackItem, Camera)> =
        video_clips(q).into_iter().filter_map(|(_, p)| camera(s, p).filter(|c| c.name.eq_ignore_ascii_case(want) || c.stem == stem).map(|c| (p, c))).collect();
    if pieces.is_empty() {
        return Err(format!("No shot of \"{want}\" on this sequence"));
    }
    let max_crop = num(settings, "edge_crop_max", EDGE_CROP_MAX).clamp(0.0, 25.0);
    let crop = if max_crop > 0.0 {
        let rgb = |i: usize| key_color.get(i..i + 2).and_then(|h| u8::from_str_radix(h, 16).ok()).unwrap_or(0);
        let dir = footage_log.and_then(|l| l["analysis_dir"].as_str()).map(PathBuf::from);
        let person = pieces.first().zip(dir).and_then(|((_, cam), dir)| {
            let faces = faces(&load_tags(&dir, &cam.stem).ok()?.0);
            box_in(&faces, &subjects(&faces, 0.0, f64::MAX), 0.0, f64::MAX)
        });
        // ponytail: one crop for the camera from its first file; a camera recorded into several files reads the first.
        let same: Vec<(&TrackItem, Camera)> =
            pieces.iter().filter(|(_, c)| pieces.first().is_some_and(|(_, f)| f.item == c.item)).map(|(p, c)| (*p, c.clone())).collect();
        edge_crop(s, &same, [rgb(1), rgb(3), rgb(5)], person, max_crop)
    } else {
        [0.0; 4]
    };
    let clips: Vec<Value> = pieces
        .iter()
        .map(|(p, _)| json!({"clip":p.id.0,"name":p.name,"start":ticks(p.start),"duration":ticks(p.duration),"source_in":ticks(p.source_in)}))
        .collect();
    let background = key_background(s, settings)?;
    let n = clips.len();
    let pct = |k: &str, d: f64| num(settings, k, d).clamp(0.0, 100.0);
    let bg = match background["type"].as_str() {
        Some("gradient") => format!("a {} to {} gradient", background["colors"][0].as_str().unwrap_or(""), background["colors"][1].as_str().unwrap_or("")),
        Some("color") => format!("solid {}", background["color"].as_str().unwrap_or("")),
        Some("media") => "the chosen media".into(),
        _ => "nothing (transparent)".into(),
    };
    Ok(json!({
        "kind":"picture_key","binding":binding,"camera":want,"clips":clips,"background":background,
        "key":{"key_color":key_color,"tolerance":pct("tolerance", 50.0),"choke":pct("choke", 25.0),"soften":pct("edge_softness", 12.5),"spill":pct("spill", 75.0)},
        "crop":crop,
        "duration":ticks(q.duration()),
        "summary":format!("Key the screen out of {n} shot(s) of {want}{}; behind them: {bg}", crop_note(crop)),
        "before":"Screen behind the speaker","after":format!("{n} shot(s) keyed over {bg}"),
    }))
}

/// ", cropping 5.2 % off the right edge where the screen ends", or nothing.
fn crop_note(crop: [f64; 4]) -> String {
    let parts: Vec<String> =
        ["left", "top", "right"].iter().zip(crop).filter(|(_, v)| *v > 0.0).map(|(edge, v)| format!("{v} % off the {edge} edge")).collect();
    if parts.is_empty() { String::new() } else { format!(", cropping {} where the screen ends", parts.join(", ")) }
}

fn apply_key(c: &mut Session, proposal: &Value) -> Result<Value> {
    let clips = proposal["clips"].as_array().filter(|c| !c.is_empty()).ok_or("The key plan has no shots")?;
    let key = &proposal["key"];
    for p in clips {
        let clip = same_clip(c, p)?.0;
        let has = c.active_sequence().and_then(|q| q.find_item(ClipId(clip))).is_some_and(|(_, it)| it.effects.iter().any(|e| e.effect == "chroma_key"));
        if !has {
            run(c, "effects.apply", json!({"clips":[clip],"effect":"chroma_key"}))?;
        }
        let set =
            |c: &mut Session, param: &str, value: Value| run(c, "effects.setParam", json!({"clip":clip,"effect":"chroma_key","param":param,"value":value}));
        for param in ["key_color", "tolerance", "choke", "soften", "spill"] {
            set(c, param, key[param].clone())?;
        }
        for (param, value) in KEY_FIXED {
            set(c, param, json!(value))?;
        }
        // Edge crop: kept with any crop the shot already has (a composed two-up's half), the larger per edge.
        let crop: Vec<f64> = proposal["crop"].as_array().into_iter().flatten().filter_map(Value::as_f64).collect();
        if crop.iter().any(|v| *v > 0.0) {
            let it = c.active_sequence().and_then(|q| q.find_item(ClipId(clip))).map(|(_, it)| it.clone()).ok_or("A keyed shot is gone")?;
            let had = it.effects.iter().find(|e| e.effect == "crop");
            if had.is_none() {
                run(c, "effects.apply", json!({"clips":[clip],"effect":"crop"}))?;
            }
            for (param, v) in ["left", "top", "right", "bottom"].iter().zip(crop) {
                let old = had.and_then(|e| e.param(param)).and_then(|p| p.value.as_f64()).unwrap_or(0.0);
                if v > old {
                    run(c, "effects.setParam", json!({"clip":clip,"effect":"crop","param":param,"value":v}))?;
                }
            }
        }
    }
    let bg = &proposal["background"];
    let mut placed = Value::Null;
    if bg["type"] != "none" {
        let q = c.active_sequence().ok_or("Open the sequence this step works on")?;
        let (w, h) = (q.settings.width as f64, q.settings.height as f64);
        let duration = proposal["duration"].as_i64().filter(|d| *d > 0).ok_or("The sequence is empty")?;
        // The background sits on its own bottom track; a rerun replaces the one it laid before.
        let ours = q.video_tracks.first().is_some_and(|t| !t.items.is_empty() && t.items.iter().all(|i| i.name == KEY_BACKGROUND));
        if !ours {
            run(c, "sequence.addTracks", json!({"video":1,"audio":0,"videoPlacement":"first","name":"Background"}))?;
        }
        let item = match bg["type"].as_str() {
            Some("media") => bg["item"].as_u64().ok_or("Background media missing")?,
            _ => {
                let color = if bg["type"] == "color" { bg["color"].clone() } else { bg["colors"][0].clone() };
                let seconds = Tick(duration).seconds();
                run(c, "file.newColorMatte", json!({"color":color,"seconds":seconds,"name":KEY_BACKGROUND}))?["item"]
                    .as_u64()
                    .ok_or("Background matte missing")?
            }
        };
        let out = run(c, "timeline.place", json!({"item":item,"track":"V1","time":0,"sourceIn":0,"duration":duration,"audio":false}))?;
        let id = out["clips"][0].as_u64().ok_or("Background placement failed")?;
        if bg["type"] == "gradient" {
            run(c, "effects.apply", json!({"clips":[id],"effect":"gradient"}))?;
            let (start, end) = gradient_points(bg["angle"].as_f64().unwrap_or(0.0), w, h);
            for (param, value) in
                [("start", json!(start)), ("end", json!(end)), ("start_color", bg["colors"][0].clone()), ("end_color", bg["colors"][1].clone())]
            {
                run(c, "effects.setParam", json!({"clip":id,"effect":"gradient","param":param,"value":value}))?;
            }
        }
        placed = json!(id);
    }
    Ok(json!({"operation":"clip-key","sequence":c.state.active_sequence.map(|id| id.0),"clips":clips.len(),"background_clip":placed}))
}

// ---------------------------------------------------------------- subject.cutout

/// The local person model and the Python that runs the helper. Trusted host configuration only.
#[derive(Clone, Debug)]
pub struct CutoutEnvironment {
    pub python: PathBuf,
    pub helper: PathBuf,
    pub model: PathBuf,
}
/// The cutout helper, shipped inside the engine and written next to the job on use.
pub const CUTOUT_HELPER: &str = include_str!("subject_cutout.py");
impl CutoutEnvironment {
    /// `APPA_CUTOUT_PYTHON` / `APPA_CUTOUT_MODEL`, else the first installed of the Assembly Pro helper folder and the
    /// older local skill install (same u2net human model). Fails with a clear message, never downloads.
    pub fn configured(job_root: &Path) -> Result<Self> {
        let var = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
        let home = crate::media_browser::std_home_dir().map(PathBuf::from).ok_or("No home folder is set")?;
        let app = crate::autosave::assembly_pro_dir().ok_or("No per-user Assembly Pro folder is available")?;
        let skill = home.join(".codex/skills/she-bugging");
        let first = |env: &str, options: [PathBuf; 2]| var(env).into_iter().chain(options).find(|p| p.is_file());
        let model = first("APPA_CUTOUT_MODEL", [app.join("models/u2net_human_seg.onnx"), skill.join(".runtime/rembg/u2net_human_seg.onnx")])
            .ok_or("Cut out subject needs the local person model (u2net_human_seg.onnx) in Assembly Pro/models. Nothing was downloaded.")?;
        let python = first("APPA_CUTOUT_PYTHON", [app.join("helpers/cutout/venv/bin/python"), skill.join(".venv/bin/python")])
            .ok_or("Cut out subject needs its local Python (numpy, pillow, onnxruntime) in Assembly Pro/helpers/cutout/venv.")?;
        std::fs::create_dir_all(job_root).map_err(|e| e.to_string())?;
        let helper = job_root.join("subject_cutout.py");
        std::fs::write(&helper, CUTOUT_HELPER).map_err(|e| e.to_string())?;
        Ok(Self { python, helper, model })
    }
}

/// The cutout's range from `when` (where it starts, at the words) and `until` (where it ends; default the end of the
/// `when` words), resolved on the sequence transcript. None when `when` is not set.
fn spoken_range(s: &Session, q: &Sequence, settings: &Value) -> Result<Option<TimeRange>> {
    let Some(when) = settings.get("when").filter(|v| !v.is_null()) else { return Ok(None) };
    let words = assembly_edit::transcript::sequence_words(q, &s.project.transcripts);
    if words.is_empty() {
        return Err("Finding the cutout by words needs a transcript of this sequence".into());
    }
    let rate = q.settings.frame_rate;
    let scope = TimeRange::new(Tick::ZERO, q.duration());
    let at = |v: &Value, edge: Edge, what: &str| -> Result<Tick> {
        let r: MomentRef = serde_json::from_value(v.clone()).map_err(|e| format!("{what}: not a moment reference: {e}"))?;
        moment_ref::resolve(&words, scope, &r, edge, rate, Tolerances::default())
            .map(|done| done.at)
            .map_err(|report| format!("{what}: \"{}\" {}", r.quote, report["error"].as_str().unwrap_or("not found")))
    };
    let start = at(when, Edge::Start, "When")?;
    let end = match settings.get("until").filter(|v| !v.is_null()) {
        Some(until) => at(until, Edge::End, "Until")?,
        None => at(when, Edge::End, "When")?,
    };
    if end <= start {
        return Err("The cutout ends before it starts; Until must come after When".into());
    }
    Ok(Some(TimeRange::from_bounds(start, end)))
}

/// Prepare (job): render each chosen clip's frames as the timeline shows them, cut out the person with the local
/// model, and cache the alpha frames in `root` (beside the project) keyed by everything that shapes them.
pub fn prepare_cutout(s: &Session, binding: &Value, settings: &Value, root: &Path, env: &CutoutEnvironment, cancel: &AtomicBool) -> Result<Value> {
    let q = bound(s, binding)?;
    let seq_id = s.state.active_sequence.ok_or("Open a sequence first")?;
    let mut chosen: Vec<u64> = settings["clips"].as_array().into_iter().flatten().filter_map(Value::as_u64).collect();
    let range = match spoken_range(s, q, settings)? {
        // At the words: the camera shots playing while they are said (a workflow cannot know clip ids beforehand).
        Some(range) => {
            if chosen.is_empty() {
                chosen = video_clips(q)
                    .into_iter()
                    .filter(|(_, p)| p.enabled && p.range().overlaps(&range) && camera(s, p).is_some())
                    .map(|(_, p)| p.id.0)
                    .collect();
                if chosen.is_empty() {
                    return Err("No camera shot plays while those words are said".into());
                }
            }
            range
        }
        None => TimeRange::from_bounds(
            Tick::from_seconds_f64(num(settings, "start_seconds", 0.0).max(0.0)),
            settings["end_seconds"].as_f64().map(Tick::from_seconds_f64).unwrap_or(q.duration()),
        ),
    };
    if chosen.is_empty() {
        return Err("Choose the clips to cut the subject out of, or the words to cut it out at".into());
    }
    let softness = num(settings, "edge_softness", 2.0);
    let background = settings["background"].as_str().unwrap_or("keep");
    let background_item = settings["background_item"].as_u64();
    if background == "replace" {
        let item = background_item.ok_or("Choose the background media to put behind the subject")?;
        if s.project.item(ItemId(item)).is_none() {
            return Err(format!("Background item {item} is not in the project"));
        }
    }
    let rate = q.settings.frame_rate;
    let mut pieces = Vec::new();
    let mut total = 0usize;
    for id in &chosen {
        let (_, it) = q
            .find_item(ClipId(*id))
            .filter(|(t, _)| q.video_tracks.iter().any(|v| v.id == *t))
            .ok_or_else(|| format!("Clip {id} is not a video clip on this sequence"))?;
        let (a, b) = (it.start.max(range.start), it.end().min(range.end()));
        if b <= a {
            return Err(format!("\"{}\" is outside the chosen range", it.name));
        }
        let count = ((b - a).0 / rate.frame_duration().0.max(1)) as usize;
        total += count;
        pieces.push((it.clone(), a, count));
    }
    if total > MAX_CUTOUT_FRAMES {
        return Err(format!("{total} frames is more than one step cuts out ({MAX_CUTOUT_FRAMES}); choose a shorter range"));
    }
    let provider = s.media.provider(s.project.clone(), s.services.clone());
    let mut out = Vec::new();
    for (it, a, count) in pieces {
        cancelled(cancel)?;
        // Same clip state, source, frame size, range, softness and helper = same frames: reuse them.
        let key = format!(
            "{:x}",
            Sha256::digest(
                serde_json::to_vec(&json!([it, s.project.item(it.item), q.settings, a.0, count, softness, CUTOUT_HELPER])).map_err(|e| e.to_string())?
            )
        );
        let dir = root.join(&key[..32]);
        if !dir.join("done.json").is_file() {
            let work = root.join(format!("{}.partial", &key[..32]));
            let _ = std::fs::remove_dir_all(&work);
            let input = work.join("in");
            std::fs::create_dir_all(&input).map_err(|e| e.to_string())?;
            for k in 0..count {
                cancelled(cancel)?;
                let t = a + rate.tick_of(k as i64);
                let img = assembly_render::render_clip(&s.project, seq_id, it.id, t, Default::default(), &provider)
                    .ok_or_else(|| format!("\"{}\" has no picture at {:.2} s (offline media?)", it.name, t.seconds()))?;
                let png = assembly_export::encode_png(img.to_rgba8(), img.w as u32, img.h as u32).map_err(|e| e.to_string())?;
                std::fs::write(input.join(format!("frame-{k:06}.png")), png).map_err(|e| e.to_string())?;
            }
            run_helper(env, &input, &work.join("out"), count, softness, cancel)?;
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::rename(work.join("out"), &dir).map_err(|e| e.to_string())?;
            let _ = std::fs::remove_dir_all(&work);
            std::fs::write(dir.join("done.json"), json!({"frames":count,"clip":it.name}).to_string()).map_err(|e| e.to_string())?;
        }
        out.push(json!({
            "clip":it.id.0,"name":it.name,"start":ticks(it.start),"duration":ticks(it.duration),"source_in":ticks(it.source_in),
            "at":ticks(a),"frames":count,"first_frame":dir.join("frame-000000.png"),
        }));
    }
    let n = out.len();
    Ok(json!({
        "kind":"picture_cutout","binding":binding,"pieces":out,"background":background,"background_item":background_item,"fps":rate.as_f64(),
        "summary":format!("Cut the subject out of {n} clip(s) ({total} frames) on this computer; background: {background}"),
        "before":"Subject and background together","after":format!("{n} cutout layer(s) above the shot"),
        "provenance":"local person model on this computer",
    }))
}

fn run_helper(env: &CutoutEnvironment, input: &Path, output: &Path, count: usize, softness: f64, cancel: &AtomicBool) -> Result<()> {
    let mut child = std::process::Command::new(&env.python)
        .arg(&env.helper)
        .args(["--input".as_ref(), input.as_os_str(), "--output".as_ref(), output.as_os_str(), "--model".as_ref(), env.model.as_os_str()])
        .args(["--count", &count.to_string(), "--softness", &softness.to_string()])
        .env("PYTHONNOUSERSITE", "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("Could not start the cutout helper ({}): {e}", env.python.display()))?;
    loop {
        if cancel.load(Ordering::Acquire) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Preparation cancelled".into());
        }
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            if status.success() && output.join(format!("frame-{:06}.png", count.saturating_sub(1))).is_file() {
                return Ok(());
            }
            let mut err = String::new();
            if let Some(mut e) = child.stderr.take() {
                let _ = std::io::Read::read_to_string(&mut e, &mut err);
            }
            let last = err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("no message");
            let message = serde_json::from_str::<Value>(last).ok().and_then(|v| v["message"].as_str().map(str::to_owned)).unwrap_or_else(|| last.to_owned());
            return Err(format!("Cut out subject failed: {message}"));
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

fn apply_cutout(c: &mut Session, proposal: &Value) -> Result<Value> {
    let pieces = proposal["pieces"].as_array().filter(|p| !p.is_empty()).ok_or("The cutout plan has no clips")?;
    let fps = proposal["fps"].as_f64().ok_or("Frame rate missing")?;
    let background = proposal["background"].as_str().unwrap_or("keep");
    let mut layers = Vec::new();
    for p in pieces {
        let clip = same_clip(c, p)?.0;
        let first = p["first_frame"].as_str().ok_or("Cutout frames missing")?;
        let item = run(c, "media.importApproved", json!({"paths":[first],"imageSequence":true}))?["items"][0].as_u64().ok_or("Cutout import failed")?;
        // Interpret Footage is enabled only with footage selected, so the imported frames are selected first.
        run(c, "project.select", json!({"items":[item]}))?;
        run(c, "clip.interpretFootage", json!({"items":[item],"frameRate":fps}))?;
        let (at, frames) = (p["at"].as_i64().ok_or("Cutout start missing")?, p["frames"].as_i64().ok_or("Cutout length missing")?);
        let rate = c.sequence_rate();
        let duration = rate.tick_of(frames).0;
        let range = TimeRange::new(Tick(at), Tick(duration));
        let mut clip = clip;
        let enabled = c.active_sequence().and_then(|q| q.find_item(ClipId(clip))).is_some_and(|(_, it)| it.enabled);
        if background == "remove" && enabled {
            // The shot's own picture is turned off for the cutout's time only, never deleted (its sound stays): the
            // picture is cut at the cutout's edges when it runs longer, so the rest of the shot still plays.
            // clip.enable toggles, so a rerun leaves a piece that is already off alone.
            for edge in [range.start, range.end()] {
                let inside = c.active_sequence().and_then(|q| q.find_item(ClipId(clip))).is_some_and(|(_, it)| it.start < edge && edge < it.end());
                if inside {
                    run(c, "timeline.razor", json!({"time":edge.0,"clip":clip,"linked":false}))?;
                }
                clip = piece_at(c, clip, range.start).unwrap_or(clip);
            }
            run(c, "timeline.select", json!({"clips":[clip],"linked":false}))?;
            run(c, "clip.enable", json!({"clips":[clip],"linked":false}))?;
        }
        // A replacement background covers the shot while the cutout is up, so the shot stays as it is (no cut).
        let mut track = free_track(c, range, if background == "replace" { "Cutout background" } else { "Cutout" })?;
        if background == "replace" {
            let bg = proposal["background_item"].as_u64().ok_or("Background media missing")?;
            run(
                c,
                "timeline.place",
                json!({"item":bg,"track":format!("V{track}"),"time":at,"sourceIn":0,"duration":duration,"audio":false,"addTracks":true,"trackName":"Cutout background"}),
            )?;
            track = free_track(c, range, "Cutout")?;
        }
        let placed = run(
            c,
            "timeline.place",
            json!({"item":item,"track":format!("V{track}"),"time":at,"sourceIn":0,"duration":duration,"audio":false,"addTracks":true,"trackName":"Cutout"}),
        )?;
        layers.push(placed["clips"][0].clone());
    }
    Ok(json!({"operation":"subject-cutout","sequence":c.state.active_sequence.map(|id| id.0),"layers":layers}))
}

/// The clip on `clip`'s track that plays at `t` (after a razor the shot is several pieces).
fn piece_at(c: &Session, clip: u64, t: Tick) -> Option<u64> {
    let q = c.active_sequence()?;
    let (track, _) = q.find_item(ClipId(clip))?;
    let tr = q.video_tracks.iter().find(|tr| tr.id == track)?;
    tr.items.iter().find(|it| it.start <= t && t < it.end()).map(|it| it.id.0)
}

/// One-based number of the track that holds composed two-ups' right halves: the track right above the camera track
/// when it is free at every new two-up, else a new track inserted there (below the show graphics, never over them).
/// None when every two-up already has its right half.
fn guest_track(c: &mut Session, two_ups: &[Value]) -> Result<Option<usize>> {
    let new: Vec<&Value> = two_ups.iter().filter(|t| t["upper"].is_null()).map(|t| &t["piece"]).collect();
    let Some(first) = new.first() else { return Ok(None) };
    let q = c.active_sequence().ok_or("Open the sequence this step works on")?;
    let (track, _) = q.find_item(ClipId(first["clip"].as_u64().ok_or("Clip missing")?)).ok_or("The two-up is no longer on this sequence")?;
    let below = q.video_tracks.iter().position(|t| t.id == track).ok_or("Not a video clip")?;
    let range = |p: &&Value| TimeRange::new(Tick(p["start"].as_i64().unwrap_or(0)), Tick(p["duration"].as_i64().unwrap_or(0)));
    let free = q.video_tracks.get(below + 1).is_some_and(|t| new.iter().all(|p| t.items.iter().all(|i| !i.range().overlaps(&range(p)))));
    if !free {
        run(c, "sequence.addTracks", json!({"video":1,"audio":0,"videoPlacement":format!("V{}", below + 1),"name":"Two-up"}))?;
    }
    Ok(Some(below + 2))
}
/// One-based number of the track for a cutout layer over `range`: with the people (above the shot and every camera on
/// screen then, under the show's furniture), from the screen-layout stacking order; a new track named `name` is
/// inserted there when none is free.
fn free_track(c: &mut Session, range: TimeRange, name: &str) -> Result<usize> {
    let q = c.active_sequence().ok_or("Open the sequence this step works on")?;
    let (t, insert) = super::screen_layout::Stack::of(c, q).place(super::screen_layout::Role::People, false, range, name);
    if insert {
        run(c, "sequence.addTracks", json!({"video":1,"audio":0,"videoPlacement":super::screen_layout::insert_at(t),"name":name}))?;
    }
    Ok(t + 1)
}

/// `native.apply` for every picture proposal (candidate session, one Undo).
pub fn apply(c: &mut Session, proposal: &Value) -> Result<Value> {
    bound(c, &proposal["binding"])?;
    match proposal["kind"].as_str() {
        Some("picture_frame") => apply_frame(c, proposal),
        Some("picture_color") => apply_color(c, proposal),
        Some("picture_stabilize") => apply_stabilize(c, proposal),
        Some("picture_cutout") => apply_cutout(c, proposal),
        Some("picture_key") => apply_key(c, proposal),
        _ => Err("Unknown picture proposal".into()),
    }
}

#[cfg(test)]
#[path = "graph_picture_tests.rs"]
mod tests;
