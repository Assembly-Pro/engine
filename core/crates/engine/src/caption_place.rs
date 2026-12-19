//! Automatic caption placement (`captions.position at=auto`, `transcript.createCaptions position=auto`): the
//! engine finds the faces, places the caption block clear of them inside the safe zone, sizes it to fit, checks
//! every caption as drawn and replies with a short report, so the AI never has to look at stills to place captions.
//!
//! - **Safe zone**: `safe` (pixels kept clear from each frame edge, stored as the track's `reserve`), else the
//!   `platform`'s, else the track's own (its platform, else its reserve), else every platform's on a tall frame;
//!   on a tall frame never under the apps' own top bar or bottom lines (the least any platform covers).
//! - **Faces**: about one program frame per second of the captioned range (at most [`MAX_SAMPLES`], captions
//!   off), each through the system face finder (`assembly_media::faces`: Apple Vision face rectangles on macOS).
//!   The face area is the spread of the boxes (10th-90th percentile), plus room for chin/beard and the whole head.
//! - **Spot**: the block (as tall as the tallest caption page, measured from the burn-in layout) goes below the
//!   faces, near the usual caption height (70% down a tall frame, 86% of a wide one) but never onto a face; if
//!   it does not fit there, above the faces; if neither fits for the whole timeline, each page moves clear of the
//!   heads on screen with it (one height per shot, the one nearest the asked height, at the same size); only then is the look made smaller (down to 70%;
//!   never a size the call set: the report says what still touches a face and the size that clears it), and as a
//!   last resort the block sits low in the safe zone and the report says how many pages touch a face.
//! - **Check**: every page as drawn against the face boxes seen while it is on screen (not the head room placement keeps:
//!   hair alone is not reported, so `onFace` 0 is reachable) and against the safe zone,
//!   then `qc.captions` (timing, contrast, safe zone) summed up by kind.

use assembly_project::safe_zone::SafePlatform;
use assembly_project::{Caption, CaptionReserve, CaptionStyle};
use assembly_time::Tick;
use serde_json::{Value, json};

use crate::caption_edits::{edit_targets, targets};
use crate::commands::bad;
use crate::qc_captions::{caption_box, shown};
use crate::{EngineError, Result, Session};

/// Program frames looked at for faces (about one per second of the captioned range).
const MAX_SAMPLES: usize = 90;
/// Width the frames are rendered at for the face finder.
const SAMPLE_W: f32 = 360.0;
/// Room kept clear below / above the face box, as a share of the face height (chin and beard; forehead and hair:
/// the face finder's box ends near the brows, so the whole head reaches about half a face higher).
const CHIN: f32 = 0.12;
const HAIR: f32 = 0.5;
/// A face smaller than this share of the frame height (a photo on a shelf, a crowd) is not avoided.
const MIN_FACE: f32 = 0.05;
/// Usual caption centre height (share of the frame) on tall and on wide frames.
const PREFER_TALL: f32 = 0.70;
const PREFER_WIDE: f32 = 0.86;
/// Size steps tried when the block fits nowhere clear of the faces.
const SHRINK: [f32; 6] = [0.95, 0.9, 0.85, 0.8, 0.75, 0.7];

/// The faces seen at one time (frame pixels, `[x0, y0, x1, y1]`), and the object in front of the person on that
/// frame (`front`, from the footage under it).
pub(crate) struct FaceSample {
    t: Tick,
    boxes: Vec<[f32; 4]>,
    front: Option<[f32; 4]>,
}

/// The safe rectangle `[x0, y0, x1, y1]` (frame pixels) a track's look keeps to.
pub(crate) fn track_zone(style: &CaptionStyle, w: u32, h: u32) -> [f32; 4] {
    let (fw, fh) = (w as f32, h as f32);
    match style.platform {
        Some(p) => p.insets(w, h).rect(fw, fh),
        None if !style.reserve.is_none() => {
            let (k, r) = (fh / 1080.0, style.reserve);
            [r.left_px * k, r.top_px * k, fw - r.right_px * k, fh - r.bottom_px * k]
        }
        None => SafePlatform::All.insets(w, h).rect(fw, fh),
    }
}

/// `safe: {top, bottom, left, right}` (frame pixels kept clear) as a reserve (pixels at 1080 lines).
pub(crate) fn safe_reserve(v: &Value, h: u32, cmd: &str) -> Result<CaptionReserve> {
    let o = v.as_object().ok_or_else(|| bad(cmd, "`safe` is {top, bottom, left, right}: pixels kept clear from each edge"))?;
    if let Some(k) = o.keys().find(|k| !["top", "bottom", "left", "right"].contains(&k.as_str())) {
        return Err(bad(cmd, format!("`safe` takes top, bottom, left, right (pixels), not `{k}`")));
    }
    let px = |k: &str| -> Result<f32> {
        match o.get(k) {
            None => Ok(0.0),
            Some(x) => x
                .as_f64()
                .filter(|x| x.is_finite() && *x >= 0.0)
                .map(|x| x as f32 * 1080.0 / h.max(1) as f32)
                .ok_or_else(|| bad(cmd, format!("safe.{k}: pixels"))),
        }
    };
    Ok(CaptionReserve { top_px: px("top")?, bottom_px: px("bottom")?, left_px: px("left")?, right_px: px("right")? })
}

/// Faces over `[from, to)` of the active sequence, at most `max` frames; None when this system has no face finder.
pub(crate) fn face_samples(s: &Session, from: Tick, to: Tick, max: usize) -> Option<Vec<FaceSample>> {
    if !assembly_media::faces::has_face_finder() {
        return None;
    }
    let seq_id = s.state.active_sequence?;
    let q = s.project.sequence(seq_id)?;
    let (w, h) = (q.settings.width as f32, q.settings.height as f32);
    let dur = (to - from).seconds().max(0.0);
    let n = (dur.ceil() as usize + 1).clamp(1, max.max(1));
    let provider = s.media.provider(s.project.clone(), s.services.clone());
    let opts = assembly_render::RenderOptions { scale: (SAMPLE_W / w.max(1.0)).min(1.0), captions: false, ..Default::default() };
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let t = from + Tick::from_seconds_f64(dur * (i as f64 + 0.5) / n as f64);
        // the same frame looked at before (same source time and framing): its faces, without rendering it again
        let key = crate::face_cache::key(s, q, t, opts.scale);
        let found = match key.as_ref().and_then(|(f, k)| crate::face_cache::get(f, k)) {
            Some(found) => found,
            None => {
                let img = assembly_render::render_sequence(&s.project, seq_id, t, opts, &provider);
                let rgba: Vec<u8> = img.px.iter().map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8).collect();
                let found = assembly_media::faces::find_faces(&rgba, img.w as u32, img.h as u32).unwrap_or_default();
                if let Some((f, k)) = key {
                    crate::face_cache::put(f, k, found.clone());
                }
                found
            }
        };
        let biggest = found.iter().map(|f| f[3]).fold(0.0f32, f32::max);
        // the people on screen: faces near the biggest one's size, and big enough to matter
        let boxes =
            found.iter().filter(|f| f[3] >= MIN_FACE && f[3] >= biggest * 0.5).map(|f| [f[0] * w, f[1] * h, (f[0] + f[2]) * w, (f[1] + f[3]) * h]).collect();
        // a static thing in front of the person (source_facts.rs)
        let front = front_at(s, q, t);
        out.push(FaceSample { t, boxes, front });
    }
    crate::face_cache::flush();
    Some(out)
}

/// The object in front of the person at `t` (frame pixels `[x0, y0, x1, y1]`): the top footage file clip's own
/// (its `source:` facts, measured on the source, where no grade, bars or page hide it from the person mask), placed
/// in the frame by the clip's Motion at `t`. None without footage there or without an object.
pub(crate) fn front_at(s: &Session, q: &assembly_project::Sequence, t: Tick) -> Option<[f32; 4]> {
    let c = footage_at(s, q, t)?;
    let src = assembly_render::layer_size(&s.project, q, c.item)?;
    let b = crate::source_facts::source_front(s, c.item)?;
    let m = assembly_render::motion_matrix(q, c, src, c.effect_time_at(t));
    let pts = [(b[0], b[1]), (b[2], b[1]), (b[0], b[3]), (b[2], b[3])]
        .map(|(x, y)| m.apply(assembly_geom::Vec2::new(f64::from(x) * f64::from(src.0), f64::from(y) * f64::from(src.1))));
    let (fw, fh) = (q.settings.width as f32, q.settings.height as f32);
    let r = [
        (pts.iter().map(|p| p.x).fold(f64::INFINITY, f64::min) as f32).clamp(0.0, fw),
        (pts.iter().map(|p| p.y).fold(f64::INFINITY, f64::min) as f32).clamp(0.0, fh),
        (pts.iter().map(|p| p.x).fold(f64::NEG_INFINITY, f64::max) as f32).clamp(0.0, fw),
        (pts.iter().map(|p| p.y).fold(f64::NEG_INFINITY, f64::max) as f32).clamp(0.0, fh),
    ];
    (r[0] < r[2] && r[1] < r[3]).then_some(r)
}

/// The top footage file clip at `t` (a page's transparent layer is a generator): the shot on screen.
fn footage_at<'a>(s: &Session, q: &'a assembly_project::Sequence, t: Tick) -> Option<&'a assembly_project::TrackItem> {
    q.video_tracks.iter().rev().filter(|tr| tr.enabled).find_map(|tr| {
        tr.items.iter().find(|c| {
            c.enabled
                && c.start <= t
                && t < c.end()
                && s.project
                    .item(c.item)
                    .and_then(|i| i.as_media())
                    .is_some_and(|m| matches!(m.media, assembly_project::MediaRef::File { .. }) && m.info.video.is_some() && m.info.duration.0 > 0)
        })
    })
}

/// The face area to keep clear over `[from, to)` of the active sequence (frame pixels, chin and hair room added);
/// None without a face finder or without faces (page_layout.rs: a caption region kept clear of faces).
pub(crate) fn face_area_between(s: &Session, from: Tick, to: Tick) -> Option<[f32; 4]> {
    face_area(&face_samples(s, from, to, MAX_SAMPLES)?)
}

/// The static objects in front of the person over the samples (frame pixels `[x0, y0, x1, y1]`), e.g. a mic: the
/// boxes seen in the same place on at least two samples (each shot of an edit can frame it differently), joined.
pub(crate) fn front_area(samples: &[FaceSample]) -> Option<[f32; 4]> {
    crate::source_facts::recurring(&samples.iter().filter_map(|f| f.front).collect::<Vec<_>>())
}

fn percentile(mut v: Vec<f32>, p: f32) -> f32 {
    v.sort_by(f32::total_cmp);
    v.get(((v.len().saturating_sub(1)) as f32 * p).round() as usize).copied().unwrap_or(0.0)
}

/// The face area to keep clear `[x0, y0, x1, y1]` (frame pixels, chin and hair room added); None without faces.
pub(crate) fn face_area(samples: &[FaceSample]) -> Option<[f32; 4]> {
    area(&samples.iter().flat_map(|s| s.boxes.iter().copied()).collect::<Vec<_>>())
}

fn area(all: &[[f32; 4]]) -> Option<[f32; 4]> {
    if all.is_empty() {
        return None;
    }
    let col = |i: usize| all.iter().map(|b| b[i]).collect::<Vec<f32>>();
    let fh = percentile(all.iter().map(|b| b[3] - b[1]).collect(), 0.5);
    Some([percentile(col(0), 0.1), percentile(col(1), 0.1) - HAIR * fh, percentile(col(2), 0.9), percentile(col(3), 0.9) + CHIN * fh])
}

/// The samples seen while a page shows, else the nearest one.
fn near(samples: &[FaceSample], a: Tick, b: Tick) -> Vec<&FaceSample> {
    let v: Vec<&FaceSample> = samples.iter().filter(|f| a <= f.t && f.t < b).collect();
    if !v.is_empty() {
        return v;
    }
    let mid = (a.seconds() + b.seconds()) / 2.0;
    samples.iter().min_by(|x, y| (x.t.seconds() - mid).abs().total_cmp(&(y.t.seconds() - mid).abs())).into_iter().collect()
}

/// A block `hb` tall centred at `c` is inside `zone` and clear of the rows of `face` and `front`.
fn clear(zone: [f32; 4], face: Option<[f32; 4]>, front: Option<[f32; 4]>, hb: f32, gap: f32, c: f32) -> bool {
    let (t, b) = (c - hb / 2.0, c + hb / 2.0);
    let off = |r: Option<[f32; 4]>| r.is_none_or(|r| b + gap <= r[1] || t - gap >= r[3]);
    t >= zone[1] + gap - 0.5 && b <= zone[3] - gap + 0.5 && off(face) && off(front)
}

/// The centre nearest `want` for a block `hb` tall inside `zone`, above or below `face` and clear of the rows of
/// `front`; None if it fits nowhere.
fn nearest_spot(zone: [f32; 4], face: Option<[f32; 4]>, front: Option<[f32; 4]>, hb: f32, want: f32, gap: f32) -> Option<f32> {
    let (top, bottom) = (zone[1] + gap, zone[3] - gap);
    let bands = match face {
        None => vec![(top, bottom)],
        Some(f) => vec![(top, f[1] - gap), (f[3] + gap, bottom)],
    };
    bands
        .into_iter()
        .flat_map(|(a, b)| match front {
            Some(o) if o[1] - gap < b && o[3] + gap > a => vec![(a, o[1] - gap), (o[3] + gap, b)],
            _ => vec![(a, b)],
        })
        .filter(|(a, b)| b - a >= hb)
        .map(|(a, b)| want.clamp(a + hb / 2.0, b - hb / 2.0))
        .min_by(|x, y| (x - want).abs().total_cmp(&(y - want).abs()))
}

fn join(a: Option<[f32; 4]>, b: Option<[f32; 4]>) -> Option<[f32; 4]> {
    match (a, b) {
        (Some(a), Some(b)) => Some([a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]),
        (a, b) => a.or(b),
    }
}

/// Each page's centre clear of the heads (and the object in front) on screen with it. A shot (pages with the same
/// `shots` key, one after another) keeps one height: `shared` where every page of it is clear there, else the
/// height nearest `shared` clear of all its heads (of the object too, first). A shot with no such height goes page by
/// page: `shared`, else the page before's, else the nearest clear height. None: no room for that page.
fn page_spots(pages: &[(f32, Option<[f32; 4]>, Option<[f32; 4]>)], shots: &[Option<u64>], zone: [f32; 4], shared: f32, gap: f32) -> Vec<Option<f32>> {
    let mut out = vec![None; pages.len()];
    let mut last = shared;
    let mut i = 0;
    while i < pages.len() {
        let key = shots.get(i).copied().flatten();
        let mut j = i + 1;
        while key.is_some() && j < pages.len() && shots.get(j).copied().flatten() == key {
            j += 1;
        }
        let run = pages.get(i..j).unwrap_or_default();
        let fits = |c: f32, obj: bool| run.iter().all(|&(hb, face, front)| clear(zone, face, front.filter(|_| obj), hb, gap, c));
        let hb = run.iter().map(|p| p.0).fold(0.0f32, f32::max);
        let face = run.iter().fold(None, |a, p| join(a, p.1));
        let front = run.iter().fold(None, |a, p| join(a, p.2));
        let one = [true, false]
            .into_iter()
            .find_map(|obj| [Some(shared), nearest_spot(zone, face, front.filter(|_| obj), hb, shared, gap)].into_iter().flatten().find(|&c| fits(c, obj)));
        for (k, &(hb, face, front)) in run.iter().enumerate() {
            let pick = one.or_else(|| {
                [shared, last]
                    .into_iter()
                    .find(|&c| clear(zone, face, front, hb, gap, c))
                    .or_else(|| [front, None].into_iter().find_map(|o| nearest_spot(zone, face, o, hb, shared, gap)))
            });
            last = pick.unwrap_or(last);
            if let Some(slot) = out.get_mut(i + k) {
                *slot = pick;
            }
        }
        i = j;
    }
    out
}

/// `zone` kept off the apps' own top bar and bottom lines on a tall frame, whatever safe zone the call gave (the
/// least any platform covers, from the platform table), and the lowest a block may end there (pixels).
fn ui_clear(zone: [f32; 4], w: u32, h: u32) -> ([f32; 4], f32) {
    let fh = h as f32;
    if w as f32 >= 0.8 * fh {
        return (zone, fh);
    }
    let ui = [SafePlatform::TikTok, SafePlatform::Reels, SafePlatform::Shorts].map(|p| p.insets(w, h));
    let top = ui.iter().map(|i| i.top).fold(1.0f32, f32::min) * fh;
    let bottom = fh - ui.iter().map(|i| i.bottom).fold(1.0f32, f32::min) * fh;
    let y0 = zone[1].max(top);
    ([zone[0], y0, zone[2], zone[3].min(bottom).max(y0)], bottom)
}

fn hits(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
}

/// Each page's box with `st` (a centre at half the frame height; its own height left out) and the faces seen
/// while it shows, for [`clear_spot`]. None without a face finder.
fn refs<'a>(
    pages: impl Iterator<Item = (&'a Caption, Tick, Tick)>,
    st: &CaptionStyle,
    samples: Option<&[FaceSample]>,
    w: u32,
    h: u32,
) -> Option<Vec<([f32; 4], Vec<[f32; 4]>)>> {
    let samples = samples?;
    let out = pages
        .filter_map(|(c, a, b)| {
            let mut c = c.clone();
            c.style.y = None;
            let bx = caption_box(&c, st, w, h)?;
            Some((bx, near(samples, a, b).iter().flat_map(|f| f.boxes.iter().copied()).collect()))
        })
        .collect();
    Some(out)
}

/// How far the captions can move (the placement line's last words, so "move them up" needs no trying): with every
/// page at one centre height, as `captions.position at=<n>` puts them, the highest centre clear of the faces seen
/// with each page and inside `zone`, in the clear band around `c0` (pixels, where they sit now); when pages touch a
/// face now (`clear_now` false), the nearest centre that clears them all. `refs`: each page's box centred at half
/// the frame height, and the faces seen with it. None: nothing to say (no such centre, or pages clear now only by
/// their own heights).
fn clear_spot(refs: &[([f32; 4], Vec<[f32; 4]>)], zone: [f32; 4], c0: f32, fh: f32, clear_now: bool) -> Option<String> {
    let (mid, gap) = (fh / 2.0, 12.0 * fh / 1080.0);
    let lo = refs.iter().map(|(b, _)| zone[1] - b[1]).fold(f32::MIN, f32::max) + mid;
    let hi = refs.iter().map(|(b, _)| zone[3] - b[3]).fold(f32::MAX, f32::min) + mid;
    // the centres at which a page meets a face it shares columns with
    let mut cut: Vec<(f32, f32)> = vec![];
    for (b, faces) in refs {
        cut.extend(faces.iter().filter(|f| f[0] < b[2] && b[0] < f[2]).map(|f| (f[1] - b[3] + mid, f[3] - b[1] + mid)));
    }
    let ok = |c: f32| c >= lo - 0.5 && c <= hi + 0.5 && !cut.iter().any(|&(a, b)| a < c && c < b);
    // two decimals, rounded away from the faces it clears (three when that lands on one)
    let at = |c: f32, up: bool| {
        let k = |n: f32| if up { (c / fh * n - 1e-3).ceil() / n } else { (c / fh * n + 1e-3).floor() / n };
        if ok(k(100.0) * fh) { k(100.0) } else { k(1000.0) }
    };
    if ok(c0) {
        if !clear_now {
            return None;
        }
        let top = cut.iter().map(|&(_, b)| b).filter(|&b| b <= c0).fold(lo, f32::max);
        let top = at(if top > lo { top + gap } else { top }, true);
        return Some(if c0 / fh - top < 0.005 {
            "; already the highest clear spot".into()
        } else {
            format!("; highest clear spot: captions.position at={top}")
        });
    }
    if clear_now {
        return None;
    }
    let near = cut.iter().flat_map(|&(a, b)| [a - gap, b + gap]).chain([lo, hi]).filter(|&c| ok(c)).min_by(|x, y| (x - c0).abs().total_cmp(&(y - c0).abs()))?;
    Some(format!("; captions.position at={} clears them", at(near, near > c0)))
}

/// The pages of a track as the viewer sees them (word-highlight cues merged).
fn pages(caps: &[Caption]) -> Vec<(Caption, Tick, Tick)> {
    let mut sorted: Vec<&Caption> = caps.iter().filter(|c| c.media.is_empty()).collect();
    sorted.sort_by_key(|c| c.start);
    // as the track places it (a page's own height from an earlier placement left out)
    shown(&sorted)
        .into_iter()
        .map(|b| {
            let mut c = b.first.clone();
            c.style.y = None;
            (c, b.start, b.end)
        })
        .collect()
}

/// The tallest page's height (pixels) with `style`, laid out at half size (the layout scales with the frame) to
/// keep the size search quick; a pixel of rounding is added back.
fn block_height(pages: &[(Caption, Tick, Tick)], style: &CaptionStyle, w: u32, h: u32) -> f32 {
    let mut st = style.clone();
    st.y = Some(0.5);
    let (hw, hh) = ((w / 2).max(1), (h / 2).max(1));
    let k = h as f32 / hh as f32;
    pages.iter().filter_map(|(c, _, _)| caption_box(c, &st, hw, hh)).map(|b| (b[3] - b[1]) * k + 2.0).fold(0.0, f32::max)
}

/// The centre height (pixels) for a block `hb` tall inside `zone`: below `face` (`above` false) or above it, and
/// clear of the rows of `front` (an object in front of the person, when the block would cross it); None if it does
/// not fit there.
fn spot(zone: [f32; 4], face: Option<[f32; 4]>, front: Option<[f32; 4]>, hb: f32, prefer: f32, gap: f32, above: bool) -> Option<f32> {
    // a gap inside the zone too: the measured box is the ink, and a pixel from the edge reads as touching it
    let (top, bottom) = (zone[1] + gap, zone[3] - gap);
    let (lo, hi, want) = match face {
        None => (top, bottom, prefer),
        Some(f) if !above => (f[3] + gap, bottom, prefer),
        Some(f) => (top, f[1] - gap, top + (f[1] - gap - top) / 2.0),
    };
    // the band, less the object's rows: the part that fits, nearest the wanted height
    let bands = match front {
        Some(o) if o[1] - gap < hi && o[3] + gap > lo => vec![(lo, o[1] - gap), (o[3] + gap, hi)],
        _ => vec![(lo, hi)],
    };
    bands
        .into_iter()
        .filter(|(a, b)| b - a >= hb)
        .map(|(a, b)| want.clamp(a + hb / 2.0, b - hb / 2.0))
        .min_by(|x, y| (x - want).abs().total_cmp(&(y - want).abs()))
}

/// Place the captions of track `tid` (see the module notes). `p`: `safe`, `platform`.
pub(crate) fn auto_place(s: &mut Session, tid: assembly_project::TrackId, p: &Value, cmd: &str) -> Result<Value> {
    let seq = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let list = targets(&s.project, seq, tid);
    if list.len() != 1 || list[0].seq != seq {
        // a timeline's copy of its nested shorts' captions: each short is placed for its own shots, the copy follows
        let mut shorts: Vec<(assembly_project::ItemId, assembly_project::TrackId)> = vec![];
        for t in &list {
            if !shorts.iter().any(|x| x.0 == t.seq) {
                shorts.push((t.seq, t.track));
            }
        }
        let mut per = vec![];
        let mut r = Ok(());
        for (short, track) in shorts {
            s.execute("sequence.open", json!({"item": short.0}))?;
            let name = s.project.item(short).map(|i| i.name.clone()).unwrap_or_default();
            match auto_place(s, track, p, cmd) {
                Ok(o) => {
                    per.push(format!("{name}: {}", o["line"].as_str().unwrap_or_default()));
                }
                Err(e) => {
                    r = Err(EngineError::Other(format!("\"{name}\": {e}")));
                    break;
                }
            }
        }
        s.execute("sequence.open", json!({"item": seq.0}))?;
        r?;
        // one line per short (`report` is always shown in a brief reply)
        return Ok(json!({"shorts": per.len(), "report": per}));
    }
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let (w, h) = (q.settings.width, q.settings.height);
    let fh = h as f32;
    let tr = q.caption_track(tid).ok_or_else(|| bad(cmd, "no such caption track"))?;
    let pages = pages(&tr.captions);
    let Some((from, to)) = pages.first().map(|p| p.1).zip(pages.iter().map(|p| p.2).max()) else {
        return Err(bad(cmd, "the track has no captions to place"));
    };
    let mut style = tr.style.clone();
    // the safe zone: the call's, else the track's
    if let Some(v) = p.get("safe").filter(|v| !v.is_null()) {
        style.reserve = safe_reserve(v, h, cmd)?;
        style.platform = None;
    } else {
        match p.get("platform") {
            Some(Value::Null) => style.platform = None,
            Some(Value::String(x)) => {
                style.platform = Some(SafePlatform::from_id(x).ok_or_else(|| bad(cmd, format!("unknown platform `{x}` (tiktok, reels, shorts, all, null)")))?)
            }
            Some(_) => return Err(bad(cmd, "`platform` is tiktok, reels, shorts, all or null")),
            None if style.platform.is_none() && style.reserve.is_none() && h > w => style.platform = Some(SafePlatform::All),
            None => {}
        }
    }
    let (zone, floor) = ui_clear(track_zone(&style, w, h), w, h);
    // the shot each page shows (the footage clip on screen at its middle): a shot keeps one caption height
    let shots: Vec<Option<u64>> = pages.iter().map(|pg| footage_at(s, q, pg.1 + Tick((pg.2 - pg.1).0 / 2)).map(|c| c.id.0)).collect();
    let samples = face_samples(s, from, to, MAX_SAMPLES);
    let face = samples.as_deref().and_then(face_area);
    // the object in front of the person (a mic) counts only where the caption block would reach it sideways
    let span = pages
        .iter()
        .filter_map(|(c, _, _)| caption_box(c, &style, w, h))
        .fold(None, |a: Option<(f32, f32)>, b| Some(a.map_or((b[0], b[2]), |a| (a.0.min(b[0]), a.1.max(b[2])))));
    let front = samples.as_deref().and_then(front_area).filter(|o| span.is_some_and(|(x0, x1)| o[0] < x1 && x0 < o[2]));
    // the height the call asked for (style.y) is the one wanted, else the usual caption height
    let asked_y = p.pointer("/style/y").and_then(Value::as_f64).filter(|y| (0.0..=1.0).contains(y));
    let prefer = asked_y.map_or(fh * if h > w { PREFER_TALL } else { PREFER_WIDE }, |y| y as f32 * fh);
    let gap = 12.0 * fh / 1080.0;
    let mut fixes: Vec<String> = Vec::new();
    let base_size = style.size;
    // a size the call set is kept (never shrunk to dodge a face)
    let asked_size = p.pointer("/style/size").is_some_and(Value::is_number);
    let mut hb = 0.0;
    let mut centre = None;
    let mut fell_back = false;
    // each page's own centre where the block fits nowhere for the whole timeline (moved clear of its shot's faces)
    let mut own: Vec<Option<f32>> = vec![];
    // what clears the pages that fit nowhere at the asked size (said when they touch a face as drawn)
    let mut cure = None;
    // clear of the face and the object in front; when nothing fits, clear of the face alone (said in `fixes`):
    // below the faces, then above them, at the look's size; then page by page at that size; then smaller
    'search: for k in std::iter::once(1.0).chain(SHRINK) {
        if k < 1.0 && asked_size {
            break;
        }
        style.size = (base_size * k).round();
        hb = block_height(&pages, &style, w, h);
        for obj in [front, None] {
            fell_back = obj.is_none() && front.is_some();
            for above in [false, true] {
                centre = spot(zone, face, obj, hb, prefer, gap, above);
                if centre.is_some() {
                    if k < 1.0 {
                        fixes.push(format!("size {} -> {} to fit clear of the face", base_size, style.size));
                    }
                    if above {
                        fixes.push("no room below the face: placed above it".into());
                    }
                    break 'search;
                }
            }
            if front.is_none() {
                break;
            }
        }
        if k < 1.0 {
            continue;
        }
        // page by page, against the faces on screen with each page (each shot frames them its own way)
        let Some(samples) = samples.as_deref() else { continue };
        let per: Vec<(f32, Option<[f32; 4]>, Option<[f32; 4]>)> = pages
            .iter()
            .map(|pg| {
                let seen = near(samples, pg.1, pg.2);
                let boxes: Vec<[f32; 4]> = seen.iter().flat_map(|f| f.boxes.iter().copied()).collect();
                // the object in front where this page's shot has it (the recurring one only)
                let obj = seen
                    .iter()
                    .filter_map(|f| f.front)
                    .filter(|o| front.is_some_and(|g| hits(*o, g)))
                    .reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]);
                (block_height(std::slice::from_ref(pg), &style, w, h), area(&boxes), obj)
            })
            .collect();
        let shared = spot(zone, None, None, hb, prefer, gap, false).unwrap_or(prefer);
        let spots = page_spots(&per, &shots, zone, shared, gap);
        let stuck: Vec<usize> = (0..spots.len()).filter(|&i| spots[i].is_none()).collect();
        if !stuck.is_empty() && !asked_size {
            continue;
        }
        let moved = spots.iter().filter(|c| c.is_some_and(|c| (c - shared).abs() > 0.5)).count();
        if moved > 0 {
            fixes.push(format!("size {base_size} kept: {moved} of {} pages moved clear of the face in their shot", pages.len()));
        }
        if let Some(&first) = stuck.first() {
            // what clears them at this size (measured on those pages): one line each, or a safe zone that ends lower
            let one_line: Vec<_> = stuck.iter().map(|&i| (per[i].0 / pages[i].0.text.lines().count().max(1) as f32, per[i].1, None)).collect();
            let low = stuck.iter().filter_map(|&i| per[i].1.map(|f| f[3] + 2.0 * gap + per[i].0)).fold(0.0f32, f32::max);
            let mut cures = vec![];
            // (never the lines the call already asked for)
            if p.get("lines").and_then(Value::as_u64) != Some(1) && page_spots(&one_line, &shots, zone, shared, gap).iter().all(Option::is_some) {
                cures.push("lines=1".to_string());
            }
            if low > zone[3] && low <= floor {
                let r = |v: f32| v.floor() as i64;
                cures.push(format!(
                    "safe={{\"top\":{},\"bottom\":{},\"left\":{},\"right\":{}}} (lower than the platform's zone)",
                    r(zone[1]),
                    r(fh - low),
                    r(zone[0]),
                    r(w as f32 - zone[2])
                ));
            }
            if cures.is_empty() {
                cures.push("fewer words or a smaller size".into());
            }
            cure = Some((cures.join(" or "), pages[first].1));
        }
        fell_back = per.iter().zip(&spots).any(|(&(b, _, o), c)| c.is_some_and(|c| !clear(zone, None, o, b, gap, c)));
        // a page with no room anywhere stays at the shared height, its top kept inside the zone (never under the app bar)
        let inside = |hb: f32| shared.clamp(zone[1] + gap + hb / 2.0, (zone[3] - gap - hb / 2.0).max(zone[1] + gap + hb / 2.0));
        own = spots.into_iter().zip(&per).map(|(c, pg)| Some(c.unwrap_or_else(|| inside(pg.0))).filter(|c| (c - shared).abs() > 0.5)).collect();
        centre = Some(shared);
        break;
    }
    // no room anywhere: the smallest size tried, low in the safe zone, and the report says so
    let centre = centre.unwrap_or_else(|| {
        let size = if style.size == base_size { format!("size {base_size} kept") } else { format!("size {} -> {}", base_size, style.size) };
        fixes.push(format!(
            "no room clear of the face inside the safe zone: {size}, placed low in the safe zone (try lines=1, fewer words or another safe zone)"
        ));
        (zone[3] - gap - hb / 2.0).max(zone[1] + gap + hb / 2.0)
    });
    style.y = Some((centre / fh).clamp(0.0, 1.0));
    if !style.preset.is_empty() && !style.preset.ends_with('*') {
        style.preset.push('*');
    }
    let placed = style.clone();
    // a moved page's own height on each of its captions (the page's cues); every other caption follows the track
    let own_y = |start: Tick| pages.iter().zip(&own).find(|(pg, _)| pg.1 <= start && start < pg.2).and_then(|(_, c)| *c).map(|c| (c / fh).clamp(0.0, 1.0));
    edit_targets(s, tid, "Caption Position", |t, _| {
        t.style = placed.clone();
        for c in t.captions.iter_mut().filter(|c| c.media.is_empty()) {
            c.style.y = own_y(c.start);
        }
        Ok(0usize)
    })?;
    // the check: every page as drawn, against the faces seen while it shows and the safe zone
    let (mut on_face, mut outside) = (0usize, 0usize);
    let mut top_bottom = (f32::MAX, f32::MIN);
    let mut drawn = vec![];
    for (i, (c, a, b)) in pages.iter().enumerate() {
        let mut st = placed.clone();
        if let Some(y) = own.get(i).copied().flatten() {
            st.y = Some(y / fh);
        }
        let Some(bx) = caption_box(c, &st, w, h) else { continue };
        drawn.push(bx);
        top_bottom = (top_bottom.0.min(bx[1]), top_bottom.1.max(bx[3]));
        if bx[0] < zone[0] - 0.5 || bx[1] < zone[1] - 0.5 || bx[2] > zone[2] + 0.5 || bx[3] > zone[3] + 0.5 {
            outside += 1;
        }
        if near(samples.as_deref().unwrap_or_default(), *a, *b).iter().flat_map(|f| f.boxes.iter()).any(|f| hits(bx, *f)) {
            on_face += 1;
        }
    }
    let cure_said = cure.as_ref().filter(|_| on_face > 0).map(|c| format!("; {} clears them", c.0));
    if let (Some((fix, at)), true) = (cure, on_face > 0) {
        fixes.push(format!("size {base_size} kept: {on_face} page(s) touch a face (first near {:.1} s): {fix} clears them", at.seconds()));
    }
    let qc = s.execute("qc.captions", json!({}))?;
    let mut kinds = serde_json::Map::new();
    for f in qc["findings"].as_array().into_iter().flatten() {
        let k = f["kind"].as_str().unwrap_or("other").to_owned();
        let n = kinds.get(&k).and_then(Value::as_u64).unwrap_or(0) + 1;
        kinds.insert(k, json!(n));
    }
    let r = |v: f32| v.round() as i64;
    let mut out = json!({
        "y": (f64::from(centre / fh) * 1000.0).round() / 1000.0,
        "block": [r(top_bottom.0), r(top_bottom.1)],
        "safe": zone.map(r),
        "pages": pages.len(),
        "onFace": on_face,
        "outsideSafe": outside,
        "qc": kinds,
    });
    out["face"] = match (&samples, face) {
        (None, _) => json!("no face finder on this system: placed at the usual height"),
        (Some(_), None) => json!("no face found"),
        (Some(_), Some(f)) => json!([r(f[0]), r(f[1]), r(f[2]), r(f[3])]),
    };
    if let Some(o) = front {
        let kept = if fell_back { "no room to keep the captions off it" } else { "captions kept off it" };
        out["inFront"] = json!(format!("object in front of the person at [{}, {}, {}, {}] px: {kept}", r(o[0]), r(o[1]), r(o[2]), r(o[3])));
    }
    if !fixes.is_empty() {
        out["fixes"] = json!(fixes);
    }
    if let Some(m) = qc.get("more") {
        out["qcMore"] = m.clone();
    }
    // the placement in one line (a brief reply shows it; a review timeline lists one per short): no still needed
    // what clears the pages on a face (else nothing: a page moved clear in its shot is fine as it is)
    let mut fix = cure_said.or_else(|| fixes.last().filter(|_| on_face > 0).map(|f| format!("; {f}"))).unwrap_or_default();
    // clear: how high they can go (one height for every page, as captions.position at=<n> puts them)
    if on_face == 0 && own.iter().all(Option::is_none) {
        let mut st = placed.clone();
        st.y = Some(0.5);
        let refs = refs(pages.iter().map(|(c, a, b)| (c, *a, *b)), &st, samples.as_deref(), w, h);
        fix.push_str(&refs.and_then(|r| clear_spot(&r, zone, centre, fh, true)).unwrap_or_default());
    }
    out["line"] =
        json!(format!("{} px at {}: {on_face} of {} pages on a face, {outside} outside the safe zone{fix}", style.size, band(&drawn, fh), pages.len()));
    Ok(out)
}

/// Where the captions of the active sequence sit now, one line per caption track (`shorts`: a review timeline's
/// copy, edited through its shorts, as one line per short): size, height band, pages on a face, outside the safe zone, and what clears pages on a face. For a
/// size or height set by hand (`style.set`, `captions.setStyle`), so the change needs no still to check.
pub(crate) fn where_lines(s: &mut Session, shorts: bool) -> Result<Vec<String>> {
    let seq = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    // (read after the change: a review timeline's copy is made again under a new id)
    let tids: Vec<_> =
        s.active_sequence().map(|q| q.caption_tracks.iter().filter(|t| t.enabled && !t.captions.is_empty()).map(|t| t.id).collect()).unwrap_or_default();
    let mut out = vec![];
    for tid in tids {
        let list = targets(&s.project, seq, tid);
        if !shorts || (list.len() == 1 && list[0].seq == seq) {
            out.extend(where_line(s, tid));
            continue;
        }
        for t in list {
            s.execute("sequence.open", json!({"item": t.seq.0}))?;
            let name = s.project.item(t.seq).map(|i| i.name.clone()).unwrap_or_default();
            out.extend(where_line(s, t.track).map(|l| format!("{name}: {l}")));
        }
        s.execute("sequence.open", json!({"item": seq.0}))?;
    }
    Ok(out)
}

/// One track's pages as drawn, against the faces seen with each and the safe zone (the check `auto_place` ends with).
fn where_line(s: &Session, tid: assembly_project::TrackId) -> Option<String> {
    let q = s.active_sequence()?;
    let (w, h) = (q.settings.width, q.settings.height);
    let t = q.caption_track(tid)?;
    let mut caps: Vec<&Caption> = t.captions.iter().filter(|c| c.media.is_empty()).collect();
    caps.sort_by_key(|c| c.start);
    let pages = shown(&caps);
    let (from, to) = (pages.first()?.start, pages.iter().map(|b| b.end).max()?);
    let mut style = t.style.clone();
    if style.platform.is_none() && style.reserve.is_none() && h > w {
        style.platform = Some(SafePlatform::All);
    }
    let (zone, _) = ui_clear(track_zone(&style, w, h), w, h);
    let samples = face_samples(s, from, to, MAX_SAMPLES);
    let (mut on_face, mut outside, mut drawn) = (0usize, 0usize, vec![]);
    for b in &pages {
        let Some(bx) = caption_box(b.first, &t.style, w, h) else { continue };
        drawn.push(bx);
        if bx[0] < zone[0] - 0.5 || bx[1] < zone[1] - 0.5 || bx[2] > zone[2] + 0.5 || bx[3] > zone[3] + 0.5 {
            outside += 1;
        }
        if near(samples.as_deref().unwrap_or_default(), b.start, b.end).iter().flat_map(|f| f.boxes.iter()).any(|f| hits(bx, *f)) {
            on_face += 1;
        }
    }
    if drawn.is_empty() {
        return None;
    }
    let fh = h as f32;
    let faces = if samples.is_none() { " (no face finder: faces not checked)".to_string() } else { String::new() };
    // what clears them: first what keeps the size (pages of one line, placed clear at that size), then smaller
    let keep = if pages.iter().any(|b| b.first.text.lines().count() > 1) {
        format!("captions lines=1 style={{\"size\":{:.0}}} keeps the size; else ", t.style.size)
    } else {
        String::new()
    };
    // one height for every page (captions.position at=<n>): how high they can go, or the nearest that clears them
    let mut st = t.style.clone();
    st.y = Some(0.5);
    let c0 = t.style.y.map_or_else(|| drawn.iter().map(|b| (b[1] + b[3]) / 2.0).sum::<f32>() / drawn.len() as f32, |y| y * fh);
    let spot = refs(pages.iter().map(|b| (b.first, b.start, b.end)), &st, samples.as_deref(), w, h).and_then(|r| clear_spot(&r, zone, c0, fh, on_face == 0));
    let fix = match spot {
        Some(sp) => sp,
        None if on_face > 0 => format!("; {keep}captions.position at=auto places them clear (smaller if it must)"),
        None => String::new(),
    };
    Some(format!("{:.0} px at {}: {on_face} of {} pages on a face{faces}, {outside} outside the safe zone{fix}", t.style.size, band(&drawn, fh), pages.len()))
}

/// Where the caption pages sit, for the placement line: the band of the usual height (the centre most pages share,
/// with every page reaching into it), `52-64% down (y 994-1236 px)`, and the pages placed clear of it elsewhere (moved
/// clear of a face in their shot) as a count and their own band.
fn band(boxes: &[[f32; 4]], fh: f32) -> String {
    let pct = |a: f32, b: f32| format!("{:.0}-{:.0}% down", a / fh * 100.0, b / fh * 100.0);
    let mut counts: Vec<(i64, usize)> = vec![];
    for b in boxes {
        let c = ((b[1] + b[3]) / 20.0).round() as i64;
        match counts.iter_mut().find(|x| x.0 == c) {
            Some(x) => x.1 += 1,
            None => counts.push((c, 1)),
        }
    }
    let Some(&(mode, _)) = counts.iter().max_by_key(|x| x.1) else { return "no pages".into() };
    let span = |v: &[&[f32; 4]]| v.iter().fold((f32::MAX, f32::MIN), |a, b| (a.0.min(b[1]), a.1.max(b[3])));
    let usual = span(&boxes.iter().filter(|b| ((b[1] + b[3]) / 20.0).round() as i64 == mode).collect::<Vec<_>>());
    // the usual height, with every page that reaches into it (a page of two lines at the same spot); the rest elsewhere
    let (main, other): (Vec<&[f32; 4]>, Vec<&[f32; 4]>) = boxes.iter().partition(|b| b[1] < usual.1 && b[3] > usual.0);
    let main = span(&main);
    let head = format!("{} (y {}-{} px)", pct(main.0, main.1), main.0.round() as i64, main.1.round() as i64);
    if other.is_empty() {
        return head;
    }
    let o = span(&other);
    format!("{head}, {} of {} pages elsewhere at {}", other.len(), boxes.len(), pct(o.0, o.1))
}

#[cfg(test)]
#[path = "caption_place_tests.rs"]
mod tests;
