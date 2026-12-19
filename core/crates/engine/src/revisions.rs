//! Revisions: notes drawn on the Program preview (`assembly_project::revision`), what they point at, how far
//! they reach, Chat's proposed change per note with real before/after frames, and landing confirmed changes as
//! one new version of the edit (one undo step). Design: Assembly Pro app design notes,
//! revisions-research-20261114/DECISION-MEMO.md (Option B + "Apply all"). Guide: docs/revisions.md.
//!
//! The user draws, writes and closes notes; Chat only proposes (`revision.propose`). Confirm, Skip and Apply are the
//! user's buttons (the assistant kind table marks them "never").

use assembly_project::revision::{self, Attachment, Mark, NoteSource, NoteStatus, NoteTarget, Proposal, Reach, Reply, RevisionNote};
use assembly_project::{ItemId, Sequence};
use assembly_time::Tick;
use serde_json::{Value, json};

use crate::commands::{CommandSpec, always, bad, has_seq, str_p, u64_p};
use crate::{Result, Session};

const MAX_NOTES: usize = 500;
const MAX_TEXT: usize = 4000;
const MAX_REFS: usize = 16;
const MAX_POINTS: usize = 2000;
const MAX_COMMANDS: usize = 32;
const MAX_REPLIES: usize = 200;
const MAX_ATTACHMENTS: usize = 16;
const MAX_AUTHOR: usize = 120;

fn note<'a>(q: &'a Sequence, cmd: &str, id: u64) -> Result<&'a RevisionNote> {
    q.notes.iter().find(|n| n.id == id).ok_or_else(|| bad(cmd, format!("there is no note {id}")))
}

fn note_mut<'a>(q: &'a mut Sequence, cmd: &str, id: u64) -> Result<&'a mut RevisionNote> {
    q.notes.iter_mut().find(|n| n.id == id).ok_or_else(|| bad(cmd, format!("there is no note {id}")))
}

fn id_p(cmd: &str, p: &Value) -> Result<u64> {
    u64_p(p, "id").ok_or_else(|| bad(cmd, "need the note `id`"))
}

fn tick_p(p: &Value, key: &str) -> Option<Tick> {
    p.get(key).and_then(Value::as_i64).map(|t| Tick(t.max(0)))
}

fn text_p(cmd: &str, p: &Value, key: &str) -> Result<Option<String>> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s.chars().count() <= MAX_TEXT => Ok(Some(s.trim().to_string())),
        Some(Value::String(_)) => Err(bad(cmd, format!("`{key}` is longer than {MAX_TEXT} characters"))),
        Some(_) => Err(bad(cmd, format!("`{key}` must be text"))),
    }
}

fn reach_p(cmd: &str, p: &Value) -> Result<Option<Reach>> {
    match str_p(p, "reach") {
        None => Ok(None),
        Some(r) => Reach::from_name(r).map(Some).ok_or_else(|| bad(cmd, format!("unknown reach `{r}`: frame, shot, scene, video or likeThis"))),
    }
}

fn refs_p(cmd: &str, p: &Value) -> Result<Option<Vec<String>>> {
    let Some(v) = p.get("refs").filter(|v| !v.is_null()) else { return Ok(None) };
    let list = v.as_array().filter(|a| a.len() <= MAX_REFS).ok_or_else(|| bad(cmd, format!("`refs` must be a list of at most {MAX_REFS} texts")))?;
    list.iter()
        .map(|r| r.as_str().filter(|s| s.chars().count() <= MAX_TEXT).map(|s| s.trim().to_string()).ok_or_else(|| bad(cmd, "every ref must be a short text")))
        .filter(|r| !matches!(r, Ok(s) if s.is_empty()))
        .collect::<Result<Vec<_>>>()
        .map(Some)
}

fn source_p(cmd: &str, p: &Value) -> Result<Option<NoteSource>> {
    match str_p(p, "source") {
        None => Ok(None),
        Some(r) => NoteSource::from_name(r).map(Some).ok_or_else(|| bad(cmd, format!("unknown source `{r}`: voice, typed, sketch, transcript or ai"))),
    }
}

fn author_p(cmd: &str, p: &Value) -> Result<Option<String>> {
    match text_p(cmd, p, "author")? {
        Some(a) if a.chars().count() > MAX_AUTHOR => Err(bad(cmd, format!("`author` is longer than {MAX_AUTHOR} characters"))),
        a => Ok(a.filter(|a| !a.is_empty())),
    }
}

/// `attachments: [{kind: sketch|image|frame, path, board?: whiteboard|canvas|storyboard|motion, frames?}]`.
fn attachments_p(cmd: &str, p: &Value) -> Result<Option<Vec<Attachment>>> {
    let Some(v) = p.get("attachments").filter(|v| !v.is_null()) else { return Ok(None) };
    let list =
        v.as_array().filter(|a| a.len() <= MAX_ATTACHMENTS).ok_or_else(|| bad(cmd, format!("`attachments` must be a list of at most {MAX_ATTACHMENTS}")))?;
    list.iter()
        .map(|a| {
            let found: Attachment =
                serde_json::from_value(a.clone()).map_err(|e| bad(cmd, format!("an attachment is {{kind, path, board?, frames?}}: {e}")))?;
            if found.path.trim().is_empty() || found.path.chars().count() > MAX_TEXT {
                return Err(bad(cmd, "an attachment needs its file `path`"));
            }
            Ok(Attachment { frames: found.frames.map(|f| f.min(10_000)), ..found })
        })
        .collect::<Result<Vec<_>>>()
        .map(Some)
}

/// `mark: {shape, points: [[x, y]…]}` in frame space 0..1. A pen stroke is snapped to a clean shape.
fn mark_p(cmd: &str, p: &Value) -> Result<Option<Mark>> {
    let Some(v) = p.get("mark").filter(|v| !v.is_null()) else { return Ok(None) };
    let points = v["points"].as_array().filter(|a| !a.is_empty() && a.len() <= MAX_POINTS).ok_or_else(|| bad(cmd, "a mark needs 1 to 2000 points"))?;
    let points = points
        .iter()
        .map(|pt| {
            let (x, y) = (pt.get(0).and_then(Value::as_f64), pt.get(1).and_then(Value::as_f64));
            match (x, y) {
                (Some(x), Some(y)) if x.is_finite() && y.is_finite() => Ok([x.clamp(-1.0, 2.0) as f32, y.clamp(-1.0, 2.0) as f32]),
                _ => Err(bad(cmd, "every mark point is [x, y] in frame space (0..1)")),
            }
        })
        .collect::<Result<Vec<_>>>()?;
    let shape = serde_json::from_value(v.get("shape").cloned().unwrap_or(json!("pen"))).map_err(|_| bad(cmd, "unknown mark shape"))?;
    Ok(Some(if shape == revision::Shape::Pen { revision::snap(&points) } else { Mark { shape, points } }))
}

/// `target: {kind: "clip"|"caption", id}`; the name is looked up so it reads as the user saw it.
pub(crate) fn target_p(cmd: &str, q: &Sequence, p: &Value) -> Result<Option<NoteTarget>> {
    let Some(v) = p.get("target").filter(|v| !v.is_null()) else { return Ok(None) };
    let id = u64_p(v, "id").ok_or_else(|| bad(cmd, "a target needs its `id`"))?;
    let found = match str_p(v, "kind") {
        Some("clip") => q.find_item(assembly_project::ClipId(id)).map(|(_, c)| NoteTarget::Clip { id, name: c.name.clone() }),
        Some("caption") => caption(q, id).map(|c| NoteTarget::Caption { id, name: caption_name(&c.text) }),
        _ => return Err(bad(cmd, "a target's kind is clip or caption")),
    };
    found.map(Some).ok_or_else(|| bad(cmd, format!("there is no {} {id} in this sequence", str_p(v, "kind").unwrap_or_default())))
}

fn caption(q: &Sequence, id: u64) -> Option<&assembly_project::Caption> {
    q.caption_tracks.iter().flat_map(|t| &t.captions).find(|c| c.id.0 == id)
}

pub(crate) fn caption_name(text: &str) -> String {
    let line: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let short: String = line.chars().take(32).collect();
    format!("Caption \u{201c}{short}{}\u{201d}", if line.chars().count() > 32 { "\u{2026}" } else { "" })
}

/// The target's on-screen range, if it still exists.
pub(crate) fn target_range(q: &Sequence, t: &NoteTarget) -> Option<(Tick, Tick)> {
    match t {
        NoteTarget::Clip { id, .. } => q.find_item(assembly_project::ClipId(*id)).map(|(_, c)| (c.start, c.end())),
        NoteTarget::Caption { id, .. } => caption(q, *id).map(|c| (c.start, c.end())),
    }
}

fn is_graphic(s: &Session, q: &Sequence, t: &NoteTarget) -> bool {
    let NoteTarget::Clip { id, .. } = t else { return false };
    q.find_item(assembly_project::ClipId(*id)).is_some_and(|(_, c)| s.project.item(c.item).is_none_or(|it| it.as_media().is_none()))
}

/// The topmost enabled video clip at `t`.
fn shot_at(q: &Sequence, t: Tick) -> Option<&assembly_project::TrackItem> {
    q.video_tracks.iter().rev().filter(|tr| tr.enabled).find_map(|tr| tr.item_at(t).filter(|c| c.enabled))
}

/// What a reach covers for `n`, `(from, to)` in ticks, and the plain words for it.
fn reach_range(s: &Session, q: &Sequence, n: &RevisionNote, reach: Reach) -> (Tick, Tick, String) {
    let frame = q.settings.frame_rate.frame_duration();
    let whole = (Tick::ZERO, q.duration());
    let on_screen = n.target.as_ref().and_then(|t| target_range(q, t));
    let name = n.target.as_ref().map(|t| t.name().to_string());
    match reach {
        Reach::Frame => (n.start, n.start + frame, "only this frame".into()),
        Reach::Shot => {
            let clip = match &n.target {
                Some(NoteTarget::Clip { id, .. }) => q.find_item(assembly_project::ClipId(*id)).map(|(_, c)| c),
                _ => shot_at(q, n.start),
            };
            clip.map_or((n.start, n.start + frame, "only this frame".into()), |c| (n.start.max(c.start), c.end(), "to the next cut".into()))
        }
        Reach::Scene if n.duration > Tick::ZERO => (n.start, n.end(), "the marked range".into()),
        Reach::Scene => match (on_screen, name) {
            (Some((a, b)), Some(name)) => (a, b, format!("while {name} is on screen")),
            _ => shot_at(q, n.start).map_or((whole.0, whole.1, "the whole video".into()), |c| (c.start, c.end(), "this shot".into())),
        },
        Reach::Video => (whole.0, whole.1, "the whole video".into()),
        Reach::LikeThis => {
            let what = match &n.target {
                Some(NoteTarget::Caption { .. }) => "every caption".to_string(),
                Some(t) if is_graphic(s, q, t) => format!("every graphic like {}", t.name()),
                Some(t) => format!("every clip from the same footage as {}", t.name()),
                None => "everything like it".into(),
            };
            (whole.0, whole.1, what)
        }
    }
}

/// The reach the app suggests: a marked range is that range; a title or caption is "while it is on screen"; a
/// video clip is its shot; nothing under the pen is just this frame.
fn suggest(s: &Session, q: &Sequence, n: &RevisionNote) -> Reach {
    match &n.target {
        _ if n.duration > Tick::ZERO => Reach::Scene,
        Some(NoteTarget::Caption { .. }) => Reach::Scene,
        Some(t) if is_graphic(s, q, t) => Reach::Scene,
        Some(_) => Reach::Shot,
        None => Reach::Frame,
    }
}

fn note_json(s: &Session, q: &Sequence, n: &RevisionNote) -> Value {
    let (from, to, words) = reach_range(s, q, n, n.reach);
    let mut v = serde_json::to_value(n).unwrap_or(Value::Null);
    v["from"] = json!(from.0);
    v["to"] = json!(to.0);
    v["seconds"] = json!(n.start.seconds());
    v["reachLabel"] = json!(n.reach.label());
    v["reachWords"] = json!(words);
    v["targetGone"] = json!(n.target.as_ref().is_some_and(|t| target_range(q, t).is_none()));
    v
}

fn add(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "revision.add";
    let q = s.active_sequence().ok_or(crate::EngineError::NoSequence)?;
    if q.notes.len() >= MAX_NOTES {
        return Err(bad(CMD, format!("a sequence holds at most {MAX_NOTES} notes")));
    }
    let start = tick_p(p, "start").unwrap_or_else(|| s.playhead()).min(q.duration());
    let duration = tick_p(p, "duration").unwrap_or(Tick::ZERO);
    let mut n = RevisionNote {
        id: q.notes.iter().map(|n| n.id).max().unwrap_or(0).saturating_add(1),
        start,
        duration: Tick(duration.0.min(q.duration().0.saturating_sub(start.0))),
        target: target_p(CMD, q, p)?,
        mark: mark_p(CMD, p)?,
        text: text_p(CMD, p, "text")?.unwrap_or_default(),
        refs: refs_p(CMD, p)?.unwrap_or_default(),
        keep: p["keep"] == true,
        written_on: s.state.active_sequence.map(|q| q.0),
        source: source_p(CMD, p)?.unwrap_or_default(),
        author: author_p(CMD, p)?,
        attachments: attachments_p(CMD, p)?.unwrap_or_default(),
        // A note written during review belongs to that round.
        round: p.get("round").and_then(Value::as_u64).map(|r| r.min(u64::from(u32::MAX)) as u32).or_else(|| s.review.active_round()),
        created_at_ms: s.review_voice.stamp(),
        ..Default::default()
    };
    n.reach = match reach_p(CMD, p)? {
        Some(r) => r,
        None => suggest(s, q, &n),
    };
    let id = n.id;
    let shown = note_json(s, q, &n);
    s.edit_sequence("Add Note", move |q, _, _| {
        q.notes.push(n);
        Ok(())
    })?;
    Ok(json!({"note":id,"added":shown}))
}

fn set(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "revision.set";
    let id = id_p(CMD, p)?;
    let q = s.active_sequence().ok_or(crate::EngineError::NoSequence)?;
    note(q, CMD, id)?;
    let (text, reach, refs, mark) = (text_p(CMD, p, "text")?, reach_p(CMD, p)?, refs_p(CMD, p)?, mark_p(CMD, p)?);
    let target = if p.get("target").is_some() { Some(target_p(CMD, q, p)?) } else { None };
    let (start, duration, keep) = (tick_p(p, "start"), tick_p(p, "duration"), p.get("keep").and_then(Value::as_bool));
    let (source, attachments) = (source_p(CMD, p)?, attachments_p(CMD, p)?);
    s.edit_sequence("Edit Note", move |q, _, _| {
        let n = note_mut(q, CMD, id)?;
        // A note changed after Chat answered it goes back to open: the old proposal no longer matches it.
        let reopen = text.as_ref().is_some_and(|t| *t != n.text) || target.as_ref().is_some_and(|t| *t != n.target) || mark.is_some();
        if let Some(t) = text {
            n.text = t;
        }
        if let Some(r) = reach {
            n.reach = r;
        }
        if let Some(r) = refs {
            n.refs = r;
        }
        if let Some(m) = mark {
            n.mark = Some(m);
        }
        if let Some(t) = target {
            n.target = t;
        }
        if let Some(t) = start {
            n.start = t;
        }
        if let Some(d) = duration {
            n.duration = d;
        }
        if let Some(k) = keep {
            n.keep = k;
        }
        if let Some(src) = source {
            n.source = src;
        }
        if let Some(a) = attachments {
            n.attachments = a;
        }
        if reopen && matches!(n.status, NoteStatus::Shown | NoteStatus::Confirmed) {
            n.status = NoteStatus::Open;
            n.proposal = None;
        }
        Ok(())
    })?;
    Ok(json!({"note":id}))
}

fn remove(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "revision.remove";
    let id = id_p(CMD, p)?;
    note(s.active_sequence().ok_or(crate::EngineError::NoSequence)?, CMD, id)?;
    s.edit_sequence("Delete Note", move |q, _, _| {
        q.notes.retain(|n| n.id != id);
        Ok(())
    })?;
    Ok(json!({"removed":id}))
}

/// `revision.reply {id, text}`: the user's reply in a note's thread.
fn reply(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "revision.reply";
    let id = id_p(CMD, p)?;
    let text = text_p(CMD, p, "text")?.filter(|t| !t.is_empty()).ok_or_else(|| bad(CMD, "a reply needs `text`"))?;
    if note(s.active_sequence().ok_or(crate::EngineError::NoSequence)?, CMD, id)?.replies.len() >= MAX_REPLIES {
        return Err(bad(CMD, format!("a note holds at most {MAX_REPLIES} replies")));
    }
    s.edit_sequence("Reply to Note", move |q, _, _| {
        note_mut(q, CMD, id)?.replies.push(Reply { text });
        Ok(())
    })?;
    Ok(json!({"note":id}))
}

/// `revision.close`: the user's own "Done" (or reopening with `done: false`).
fn close(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "revision.close";
    let id = id_p(CMD, p)?;
    let done = p["done"] != false;
    note(s.active_sequence().ok_or(crate::EngineError::NoSequence)?, CMD, id)?;
    s.edit_sequence(if done { "Close Note" } else { "Reopen Note" }, move |q, _, _| {
        let n = note_mut(q, CMD, id)?;
        n.status = match (done, n.applied_in) {
            (true, _) => NoteStatus::Done,
            (false, Some(_)) => NoteStatus::Applied,
            (false, None) if n.proposal.is_some() => NoteStatus::Shown,
            (false, None) => NoteStatus::Open,
        };
        Ok(())
    })?;
    Ok(json!({"note":id,"done":done}))
}

fn list(s: &mut Session, p: &Value) -> Result<Value> {
    let q = s.active_sequence().ok_or(crate::EngineError::NoSequence)?;
    let open_only = p["open"] == true;
    let notes: Vec<Value> = q.notes.iter().filter(|n| !open_only || n.is_open()).map(|n| note_json(s, q, n)).collect();
    let open = q.notes.iter().filter(|n| n.is_open()).count();
    Ok(json!({"notes":notes,"open":open,"done":q.notes.iter().filter(|n| n.status == NoteStatus::Done).count()}))
}

/// One object on the picture: kind, id, name and its box in frame space 0..1 `[x0, y0, x1, y1]`.
#[derive(Clone, Debug, PartialEq)]
pub struct Object {
    pub target: NoteTarget,
    pub bounds: [f32; 4],
}

/// The picture box of a clip at `t` (a graphic's visible layers, else the whole frame of its source), in
/// sequence pixels.
fn clip_box(s: &Session, q: &Sequence, it: &assembly_project::TrackItem, t: Tick) -> Option<[f64; 4]> {
    let size = assembly_render::source_size(&s.project, it.item)?;
    let mt = it.source_time_at(t);
    let m = assembly_render::motion_matrix(q, it, size, mt);
    let specs = assembly_render::graphic_clip::item_layer_specs(it, mt, size);
    let pts: Vec<assembly_geom::Vec2> = if specs.is_empty() {
        let (w, h) = (f64::from(size.0), f64::from(size.1));
        [(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)].map(|(x, y)| assembly_geom::Vec2::new(x, y)).to_vec()
    } else {
        specs.iter().filter(|(_, sp)| sp.enabled).flat_map(|(_, sp)| assembly_render::graphic_clip::layer_quad(sp)).collect()
    };
    let b = pts
        .iter()
        .map(|p| m.apply(*p))
        .filter(|p| p.x.is_finite() && p.y.is_finite())
        .fold(None, |b: Option<[f64; 4]>, p| Some(b.map_or([p.x, p.y, p.x, p.y], |b| [b[0].min(p.x), b[1].min(p.y), b[2].max(p.x), b[3].max(p.y)])))?;
    (b[2] > b[0] && b[3] > b[1]).then_some(b)
}

/// Everything visible on the picture at `t`, topmost first: captions, then video clips from the top track down.
pub fn objects_at(s: &Session, q: &Sequence, t: Tick) -> Vec<Object> {
    let (w, h) = (f64::from(q.settings.width.max(1)), f64::from(q.settings.height.max(1)));
    let norm = |b: [f64; 4]| [(b[0] / w) as f32, (b[1] / h) as f32, (b[2] / w) as f32, (b[3] / h) as f32];
    let mut out = Vec::new();
    for tr in q.caption_tracks.iter().filter(|tr| tr.enabled) {
        let Some(c) = tr.caption_at(t) else { continue };
        let b = match c.media_at(t) {
            Some(it) => clip_box(s, q, &it, t),
            None => assembly_render::caption_overlay(tr, t, w as usize, h as usize)
                .map(|o| [o.x as f64, o.y as f64, o.x as f64 + o.w as f64, o.y as f64 + o.h as f64]),
        };
        if let Some(b) = b {
            out.push(Object { target: NoteTarget::Caption { id: c.id.0, name: caption_name(&c.text) }, bounds: norm(b) });
        }
    }
    for tr in q.video_tracks.iter().rev().filter(|tr| tr.enabled) {
        let Some(c) = tr.item_at(t).filter(|c| c.enabled) else { continue };
        if let Some(b) = clip_box(s, q, c, t) {
            out.push(Object { target: NoteTarget::Clip { id: c.id.0, name: c.name.clone() }, bounds: norm(b) });
        }
    }
    out
}

/// The objects under a mark's box, best fit first (overlap / union of the two boxes; a near-zero mark picks
/// what contains its point). `sure` when the best fits clearly better than the next, so the app picks it
/// without asking; otherwise the user picks from `candidates`.
pub fn under(objects: Vec<Object>, area: [f32; 4]) -> (Vec<Object>, bool) {
    let a = [area[0].min(area[2]), area[1].min(area[3]), area[0].max(area[2]), area[1].max(area[3])];
    let size = |b: [f32; 4]| (b[2] - b[0]).max(0.0) * (b[3] - b[1]).max(0.0);
    let fit = |b: [f32; 4]| {
        let i = [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])];
        if i[2] < i[0] || i[3] < i[1] {
            return None;
        }
        let union = size(a) + size(b) - size(i);
        // A dot or a thin underline has no area: rank by how small the object is (the most specific thing under it).
        Some(if size(a) < 1e-4 || union <= 0.0 { 1.0 - size(b).min(1.0) } else { size(i) / union })
    };
    let mut hits: Vec<(f32, Object)> = objects.into_iter().filter_map(|o| fit(o.bounds).map(|f| (f, o))).collect();
    hits.sort_by(|x, y| y.0.total_cmp(&x.0));
    let sure = match hits.as_slice() {
        [_] => true,
        [best, next, ..] => best.0 >= 0.2 && best.0 >= next.0 * 2.0,
        [] => false,
    };
    (hits.into_iter().map(|(_, o)| o).collect(), sure)
}

fn object_json(o: &Object) -> Value {
    let (kind, id) = match &o.target {
        NoteTarget::Clip { id, .. } => ("clip", id),
        NoteTarget::Caption { id, .. } => ("caption", id),
    };
    json!({"kind":kind,"id":id,"name":o.target.name(),"bounds":o.bounds})
}

/// `revision.objects {time?, area?: [x0,y0,x1,y1]}`: what the pen is over (frame space 0..1), best fit first.
fn objects(s: &mut Session, p: &Value) -> Result<Value> {
    let q = s.active_sequence().ok_or(crate::EngineError::NoSequence)?;
    let t = tick_p(p, "time").unwrap_or_else(|| s.playhead());
    let all = objects_at(s, q, t);
    let area = p["area"].as_array().and_then(|a| {
        let v: Vec<f32> = a.iter().filter_map(Value::as_f64).filter(|v| v.is_finite()).map(|v| v as f32).collect();
        (v.len() == 4).then(|| [v[0], v[1], v[2], v[3]])
    });
    match area {
        Some(area) => {
            let (hits, sure) = under(all, area);
            Ok(json!({"candidates":hits.iter().map(object_json).collect::<Vec<_>>(),"sure":sure}))
        }
        None => Ok(json!({"candidates":all.iter().map(object_json).collect::<Vec<_>>(),"sure":false})),
    }
}

/// `revision.reaches {id}`: every reach with its range and words, and the one the app suggests.
fn reaches(s: &mut Session, p: &Value) -> Result<Value> {
    let q = s.active_sequence().ok_or(crate::EngineError::NoSequence)?;
    let n = note(q, "revision.reaches", id_p("revision.reaches", p)?)?;
    let options: Vec<Value> = Reach::ALL
        .iter()
        .map(|r| {
            let (from, to, words) = reach_range(s, q, n, *r);
            json!({"reach":r.name(),"label":r.label(),"from":from.0,"to":to.0,"words":words})
        })
        .collect();
    Ok(json!({"note":n.id,"current":n.reach.name(),"suggested":suggest(s, q, n).name(),"options":options}))
}

/// Every proposed command must be an audited project edit Chat may make (risk small or big), never a note or
/// version command and never a file, export or job.
pub(crate) fn check_commands(s: &Session, cmd: &str, commands: &[Value]) -> Result<Vec<(String, Value)>> {
    if commands.len() > MAX_COMMANDS {
        return Err(bad(cmd, format!("a note's change is at most {MAX_COMMANDS} commands")));
    }
    commands
        .iter()
        .map(|c| {
            let id = c["id"].as_str().ok_or_else(|| bad(cmd, "every command needs an `id`"))?;
            if id.starts_with("revision.") || id.starts_with("version.") {
                return Err(bad(cmd, format!("`{id}` cannot be part of a note's change")));
            }
            let params = match &c["params"] {
                Value::String(raw) => serde_json::from_str(raw).map_err(|e| bad(cmd, format!("`{id}` params: {e}")))?,
                Value::Null => json!({}),
                v => v.clone(),
            };
            let checked = crate::podcast_assistant::risk::check(s, id, &params)?;
            if !matches!(checked.risk, "small" | "big") {
                return Err(bad(cmd, format!("`{id}` is not an edit a note can make (class {})", checked.risk)));
            }
            Ok((checked.id.to_string(), checked.params))
        })
        .collect()
}

/// Run `commands` on `work` (an isolated copy) in order.
pub(crate) fn run_all(work: &mut Session, commands: &[(String, Value)]) -> Result<()> {
    for (id, params) in commands {
        work.execute(id, params.clone())?;
    }
    Ok(())
}

/// `revision.propose {id, summary, commands}` / `{id, question}` / `{id, cannot}` (Chat): its answer to one note.
/// The commands are checked and dry-run on a copy first, so a card never offers a change that would fail.
fn propose(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "revision.propose";
    let id = id_p(CMD, p)?;
    let q = s.active_sequence().ok_or(crate::EngineError::NoSequence)?;
    let n = note(q, CMD, id)?;
    if !n.is_open() {
        return Err(bad(CMD, format!("note {id} is not open")));
    }
    let at = tick_p(p, "at").unwrap_or(n.start).min(q.duration());
    let summary = text_p(CMD, p, "summary")?.unwrap_or_default();
    let question = text_p(CMD, p, "question")?.unwrap_or_default();
    let cannot = text_p(CMD, p, "cannot")?.unwrap_or_default();
    let raw = p["commands"].as_array().cloned().unwrap_or_default();
    let answers = [!raw.is_empty(), !question.is_empty(), !cannot.is_empty()].iter().filter(|b| **b).count();
    if answers != 1 {
        return Err(bad(CMD, "answer a note with exactly one of: commands (+ summary), question, cannot"));
    }
    if !raw.is_empty() && summary.is_empty() {
        return Err(bad(CMD, "a change needs a plain one-sentence `summary`"));
    }
    let commands = check_commands(s, CMD, &raw)?;
    if !commands.is_empty() {
        let mut work = crate::podcast_assistant::snapshot_session(s);
        run_all(&mut work, &commands).map_err(|e| bad(CMD, format!("the change does not run: {e}")))?;
    }
    let proposal = Proposal { summary, commands: commands.into_iter().map(|(id, params)| json!({"id":id,"params":params})).collect(), question, cannot, at };
    s.edit_sequence("Chat Answered a Note", move |q, _, _| {
        let n = note_mut(q, CMD, id)?;
        n.proposal = Some(proposal);
        n.status = NoteStatus::Shown;
        Ok(())
    })?;
    Ok(json!({"note":id,"status":"shown"}))
}

fn dimension(p: &Value, key: &str, default: u32) -> u32 {
    p.get(key).and_then(Value::as_u64).filter(|v| (16..=1280).contains(v)).map_or(default, |v| v as u32)
}

/// `revision.preview {id, width?, height?}`: the real program frame at the note before and after its proposed
/// change (after only when there is a change), rendered from an isolated copy. Nothing changes.
fn preview(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "revision.preview";
    let id = id_p(CMD, p)?;
    let (width, height) = (dimension(p, "width", 320), dimension(p, "height", 180));
    let q = s.active_sequence().ok_or(crate::EngineError::NoSequence)?;
    let n = note(q, CMD, id)?;
    let proposal = n.proposal.clone().unwrap_or_default();
    let at = if n.proposal.is_some() { proposal.at } else { n.start };
    let before = crate::podcast_assistant::render_frame(s, at, width, height, "before")?;
    let after = if proposal.commands.is_empty() {
        Value::Null
    } else {
        let commands = check_commands(s, CMD, &proposal.commands)?;
        let mut work = crate::podcast_assistant::snapshot_session(s);
        run_all(&mut work, &commands)?;
        crate::podcast_assistant::render_frame(&work, at, width, height, "after")?
    };
    Ok(json!({"note":id,"time":at.0,"before":before,"after":after}))
}

/// The open notes for Chat's context (`project_state.revisions`): what each says, what it points at, how far it
/// reaches (seconds) and where it stands. None without a sequence or notes.
pub fn assistant_notes(s: &Session) -> Option<Value> {
    let q = s.active_sequence()?;
    if q.notes.is_empty() {
        return None;
    }
    let open: Vec<Value> = q
        .notes
        .iter()
        .filter(|n| n.is_open())
        .take(50)
        .map(|n| {
            let (from, to, words) = reach_range(s, q, n, n.reach);
            let target = n.target.as_ref().map(|t| match t {
                NoteTarget::Clip { id, name } => json!({"kind":"clip","id":id,"name":name}),
                NoteTarget::Caption { id, name } => json!({"kind":"caption","id":id,"name":name}),
            });
            json!({"id":n.id,"text":n.text,"target":target,"reach":n.reach.name(),"reach_words":words,"from":from.seconds(),"to":to.seconds(),
                "status":serde_json::to_value(n.status).unwrap_or(Value::Null),"refs":n.refs,"mark":n.mark.as_ref().map(|m| serde_json::to_value(m.shape).unwrap_or(Value::Null)),
                "moved_to":n.mark.as_ref().filter(|m| m.shape == revision::Shape::Move).and_then(|m| m.points.get(1)),
                "asked":n.proposal.as_ref().map(|p| p.question.as_str()).filter(|q| !q.is_empty()),
                "replies":n.replies.iter().map(|r| r.text.as_str()).collect::<Vec<_>>()})
        })
        .collect();
    Some(json!({"open":open,"total":q.notes.len(),"answer_with":"revision.propose"}))
}

/// Chat's numbered list of the open notes (C4, "what notes are left?", "go to note 3", "apply note 3"): in the
/// order the Review panel lists them (whole-video notes first, then by time, then oldest first), numbered from 1.
/// Each row: `n`, the note `id` (Chat never shows it), `seconds` (where it starts), `from`/`to` (seconds, its reach),
/// `what` (the object it points at, else "The frame"), `text`, `target` {kind, id}, `reach_words`, `status`, `asked`,
/// `replies`, `moved_to`, `proposal` (Chat's answer waiting on a card) and `caption_text` (a caption target's words).
pub fn chat_rows(s: &Session) -> Vec<Value> {
    let Some(q) = s.active_sequence() else { return Vec::new() };
    let mut open: Vec<&RevisionNote> = q.notes.iter().filter(|n| n.is_open()).collect();
    open.sort_by_key(|n| (n.reach != Reach::Video, n.start, n.id));
    open.into_iter()
        .take(MAX_NOTES)
        .enumerate()
        .map(|(i, n)| {
            let (from, to, words) = reach_range(s, q, n, n.reach);
            let target = n.target.as_ref().map(|t| match t {
                NoteTarget::Clip { id, .. } => json!({"kind":"clip","id":id}),
                NoteTarget::Caption { id, .. } => json!({"kind":"caption","id":id}),
            });
            let proposal = n.proposal.as_ref().filter(|p| !p.commands.is_empty()).map(|p| json!({"summary":p.summary,"commands":p.commands}));
            // A caption's whole words, so Chat can write the fixed text without another look.
            let caption_text = match &n.target {
                Some(NoteTarget::Caption { id, .. }) => caption(q, *id).map(|c| c.text.clone()),
                _ => None,
            };
            json!({"n":i.saturating_add(1),"id":n.id,"seconds":n.start.seconds(),"from":from.seconds(),"to":to.seconds(),
                "what":n.target.as_ref().map_or("The frame", |t| t.name()),"text":n.text,"target":target,"reach_words":words,
                "status":serde_json::to_value(n.status).unwrap_or(Value::Null),
                "asked":n.proposal.as_ref().map(|p| p.question.as_str()).filter(|q| !q.is_empty()),
                "replies":n.replies.iter().map(|r| r.text.as_str()).collect::<Vec<_>>(),
                "moved_to":n.mark.as_ref().filter(|m| m.shape == revision::Shape::Move).and_then(|m| m.points.get(1)),"proposal":proposal,
                "caption_text":caption_text})
        })
        .collect()
}

/// The program frame at a note before (and after, when Chat proposed a change) as images fitted in `w` x `h`,
/// for the Revisions list. Rendered from isolated copies; nothing changes.
pub fn note_images(s: &Session, id: u64, w: u32, h: u32) -> Result<(assembly_render::Image, Option<assembly_render::Image>)> {
    const CMD: &str = "revision.preview";
    let q = s.active_sequence().ok_or(crate::EngineError::NoSequence)?;
    let n = note(q, CMD, id)?;
    let at = n.proposal.as_ref().map_or(n.start, |p| p.at);
    let commands = n.proposal.as_ref().map(|p| p.commands.clone()).unwrap_or_default();
    let image = |s: &Session| frame(s, s.state.active_sequence.ok_or(crate::EngineError::NoSequence)?, at, w, h);
    let before = image(s)?;
    let after = if commands.is_empty() || n.status == NoteStatus::Applied {
        None
    } else {
        let commands = check_commands(s, CMD, &commands)?;
        let mut work = crate::podcast_assistant::snapshot_session(s);
        run_all(&mut work, &commands)?;
        Some(image(&work)?)
    };
    Ok((before, after))
}

/// The program frame of sequence `seq` at `at`, fitted in `w` x `h`.
fn frame(s: &Session, seq: ItemId, at: Tick, w: u32, h: u32) -> Result<assembly_render::Image> {
    let q = s.project.sequence(seq).ok_or(crate::EngineError::NoSequence)?;
    let scale = (w as f32 / q.settings.width.max(1) as f32).min(h as f32 / q.settings.height.max(1) as f32).min(1.0);
    let provider = s.media.provider(s.project.clone(), s.services.clone());
    Ok(assembly_render::render_sequence(&s.project, seq, at, assembly_render::RenderOptions { scale, captions: true, ..Default::default() }, &provider))
}

/// Two pictures for a comment's Compare, with their labels.
pub struct Compare {
    pub before: assembly_render::Image,
    pub after: assembly_render::Image,
    pub before_label: String,
    pub after_label: String,
}

/// Compare for a comment: the version it was written on beside the open one (both at the note's frame), else, while
/// a change is proposed, now beside the change. Rendered from isolated copies; nothing changes.
pub fn compare_images(s: &Session, id: u64, w: u32, h: u32) -> Result<Compare> {
    const CMD: &str = "revision.compare";
    let seq = s.state.active_sequence.ok_or(crate::EngineError::NoSequence)?;
    let n = note(s.active_sequence().ok_or(crate::EngineError::NoSequence)?, CMD, id)?;
    if let Some(old) = written_on(s, n).filter(|o| *o != seq) {
        let name = |q: ItemId, when: &str| version_of(s, q).map_or_else(|| when.to_string(), |(_, v)| format!("v{v}, {}", when.to_lowercase()));
        return Ok(Compare {
            before: frame(s, old, n.start, w, h)?,
            after: frame(s, seq, n.start, w, h)?,
            before_label: name(old, "When written"),
            after_label: name(seq, "Now"),
        });
    }
    match note_images(s, id, w, h)? {
        (before, Some(after)) => Ok(Compare { before, after, before_label: "Now".into(), after_label: "With the change".into() }),
        _ => Err(bad(CMD, "nothing to compare yet: this comment has no proposed change and was written on this version")),
    }
}

/// The version a note was written on: `written_on`, or, for a note saved before that was recorded and applied since,
/// the version its change was applied from (the parent of the version it landed in).
pub fn written_on(s: &Session, n: &RevisionNote) -> Option<ItemId> {
    if let Some(w) = n.written_on {
        return Some(ItemId(w)).filter(|w| s.project.sequence(*w).is_some());
    }
    let (edit, _) = version_of(s, s.state.active_sequence?)?;
    let find = |v: u32| {
        s.project.sequences().find(|it| it.metadata.get("appa.edit") == Some(&edit) && it.metadata.get("appa.version").and_then(|x| x.parse().ok()) == Some(v))
    };
    let parent = find(n.applied_in?)?.metadata.get("appa.versionParent")?.parse().ok()?;
    find(parent).map(|it| it.id)
}

fn set_status(s: &mut Session, cmd: &'static str, label: &str, p: &Value, from: NoteStatus, to: NoteStatus) -> Result<Value> {
    let id = id_p(cmd, p)?;
    let n = note(s.active_sequence().ok_or(crate::EngineError::NoSequence)?, cmd, id)?;
    if n.status != from {
        return Err(bad(cmd, format!("note {id} has no change waiting")));
    }
    s.edit_sequence(label, move |q, _, _| {
        let n = note_mut(q, cmd, id)?;
        n.status = to;
        if to == NoteStatus::Open {
            n.proposal = None;
        }
        Ok(())
    })?;
    Ok(json!({"note":id}))
}

/// The open sequence's edit and version number, when it is a version (ui-egui `edit_versions` reads the same
/// metadata: `appa.edit`, `appa.version`).
pub(crate) fn version_of(s: &Session, seq: ItemId) -> Option<(String, u32)> {
    let it = s.project.item(seq)?;
    let edit = it.metadata.get("appa.edit").filter(|e| !e.trim().is_empty())?.clone();
    Some((edit, it.metadata.get("appa.version")?.parse().ok()?))
}

/// The next version of the open sequence, made in an isolated copy of the session (`work`, where the copy is the
/// active sequence): clip and caption ids stay the same, so every note keeps its object. A sequence that is not a
/// version yet becomes v1 of an edit named after it. `label` names the new version.
pub(crate) struct VersionCopy {
    pub work: Session,
    pub copy: ItemId,
    pub edit: String,
    pub number: u32,
    pub next: u32,
}

pub(crate) fn version_copy(s: &Session, label: &str) -> Result<VersionCopy> {
    version_copy_with_gap(s, label, 0)
}

/// [`version_copy`] whose new ids start `gap` ahead, so a copy made while the user goes on editing never takes an id
/// the user's edits take meanwhile.
pub(crate) fn version_copy_with_gap(s: &Session, label: &str, gap: u64) -> Result<VersionCopy> {
    let seq = s.state.active_sequence.ok_or(crate::EngineError::NoSequence)?;
    let mut work = crate::podcast_assistant::snapshot_session(s);
    let (copy, edit, number, next) = work.edit("Apply Notes", |p, _| {
        p.next_id = p.next_id.saturating_add(gap);
        next_version(p, seq, &[("appa.versionName", label.to_string()), ("appa.versionNote", label.to_string())])
    })?;
    work.state.active_sequence = Some(copy);
    Ok(VersionCopy { work, copy, edit, number, next })
}

/// Copy sequence `seq` as the next version of its edit, in `p`: clip and caption ids stay the same, the copy starts
/// with no recorded changes, and its fields are the source's plus `appa.edit` / `appa.version` / `appa.versionParent`
/// and `fields` (name, note, stage). A sequence that is not a version yet becomes v1 of an edit named after it.
/// Returns (copy, edit, source number, new number). Used by `revision.apply` and `bobblehead.make`.
pub(crate) fn next_version(p: &mut assembly_project::Project, seq: ItemId, fields: &[(&str, String)]) -> Result<(ItemId, String, u32, u32)> {
    let it = p.item(seq).cloned().ok_or(crate::EngineError::NoSequence)?;
    let name = it.name.clone();
    let tagged = it.metadata.get("appa.edit").filter(|e| !e.trim().is_empty()).cloned().zip(it.metadata.get("appa.version").and_then(|v| v.parse().ok()));
    let (edit, number) = tagged.unwrap_or_else(|| (name.clone(), 1));
    let next = p
        .items
        .values()
        .filter(|it| it.metadata.get("appa.edit") == Some(&edit) && it.as_sequence().is_some())
        .filter_map(|it| it.metadata.get("appa.version")?.parse::<u32>().ok())
        .max()
        .unwrap_or(number)
        .max(number)
        .saturating_add(1);
    // "Goat v1" becomes "Goat v2", not "Goat v1 v2".
    let base = name.rsplit_once(" v").filter(|(_, n)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit())).map_or(name.as_str(), |(b, _)| b);
    let nid = crate::commands::duplicate_item(p, seq, &format!("{base} v{next}")).ok_or(crate::EngineError::NoSequence)?;
    // The new version records its own round's changes, not its parent's.
    if let Some(q) = p.sequence_mut(nid) {
        q.changes.clear();
    }
    if let Some(src) = p.items.get_mut(&seq)
        && !src.metadata.contains_key("appa.version")
    {
        src.metadata.insert("appa.edit".into(), edit.clone());
        src.metadata.insert("appa.version".into(), number.to_string());
    }
    if let Some(c) = p.items.get_mut(&nid) {
        c.metadata = it.metadata.clone();
        for (k, v) in
            [("appa.edit", edit.clone()), ("appa.version", next.to_string()), ("appa.versionParent", number.to_string()), ("appa.setAside", String::new())]
        {
            c.metadata.insert(k.into(), v);
        }
        for (k, v) in fields {
            c.metadata.insert((*k).into(), v.clone());
        }
        // made from an option, it is the next version, not another option (ui-egui edit_versions.rs)
        c.metadata.remove("appa.option");
        c.metadata.remove("appa.optionPicked");
    }
    Ok((nid, edit, number, next))
}

/// A graphic the changes touched (in `project`, against `base`) becomes the new version's own copy, so the old
/// version keeps its look.
pub(crate) fn own_graphics(base: &assembly_project::Project, project: &mut assembly_project::Project, copy: ItemId, next: u32) {
    let touched: Vec<ItemId> =
        project.podcast_graphics.iter().filter(|(id, g)| base.podcast_graphics.get(id).is_some_and(|old| old != *g)).map(|(id, _)| *id).collect();
    for id in touched {
        let name = project.item(id).map(|it| format!("{} v{next}", it.name)).unwrap_or_default();
        let (Some(own), Some(old)) = (crate::commands::duplicate_item(project, id, &name), base.podcast_graphics.get(&id)) else { continue };
        project.podcast_graphics.insert(id, old.clone());
        if let Some(meta) = project.item(id).map(|it| it.metadata.clone())
            && let Some(it) = project.items.get_mut(&own)
        {
            it.metadata = meta;
        }
        if let Some(q) = project.sequence_mut(copy) {
            for c in q.all_tracks_mut().flat_map(|t| t.items.iter_mut()).filter(|c| c.item == id) {
                c.item = own;
            }
        }
    }
}

/// `revision.apply {ids?, all?}`: confirmed changes land together as ONE new version of the edit (one undo step).
/// `all: true` first confirms every note whose change is shown ("Confirm all"); `ids` limits it to those notes.
/// The open sequence is copied as the next version (clip and caption ids stay the same, so every note keeps its
/// object), the changes run on the copy in note order, the notes are marked applied in both, and the copy opens
/// in place of the old one. A sequence that is not a version yet becomes v1 of an edit named after it.
fn apply(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "revision.apply";
    let seq = s.state.active_sequence.ok_or(crate::EngineError::NoSequence)?;
    let q = s.active_sequence().ok_or(crate::EngineError::NoSequence)?;
    let only: Option<Vec<u64>> = p["ids"].as_array().map(|a| a.iter().filter_map(Value::as_u64).collect());
    let all = p["all"] == true;
    let chosen: Vec<&RevisionNote> = q
        .notes
        .iter()
        .filter(|n| only.as_ref().is_none_or(|ids| ids.contains(&n.id)))
        .filter(|n| n.status == NoteStatus::Confirmed || (all && n.status == NoteStatus::Shown))
        .filter(|n| n.proposal.as_ref().is_some_and(|p| !p.commands.is_empty()))
        .collect();
    if chosen.is_empty() {
        return Err(bad(CMD, "no confirmed changes to apply"));
    }
    let ids: Vec<u64> = chosen.iter().map(|n| n.id).collect();
    let mut commands = Vec::new();
    for n in &chosen {
        commands.extend(check_commands(s, CMD, n.proposal.as_ref().map(|p| p.commands.as_slice()).unwrap_or_default())?);
    }
    let label = format!("Revisions: {} note{}", ids.len(), if ids.len() == 1 { "" } else { "s" });
    let VersionCopy { mut work, copy, edit, number, next, .. } = version_copy(s, &label)?;
    run_all(&mut work, &commands).map_err(|e| bad(CMD, format!("a change did not run: {e}")))?;
    let mut project = (*work.project).clone();
    own_graphics(&s.project, &mut project, copy, next);
    for sid in [seq, copy] {
        if let Some(q) = project.sequence_mut(sid) {
            for n in q.notes.iter_mut().filter(|n| ids.contains(&n.id)) {
                n.status = NoteStatus::Applied;
                n.applied_in = Some(next);
            }
        }
    }
    s.edit("Apply Notes", |p, st| {
        *p = project;
        for open in st.open_sequences.iter_mut().filter(|o| **o == seq) {
            *open = copy;
        }
        if !st.open_sequences.contains(&copy) {
            st.open_sequences.push(copy);
        }
        st.active_sequence = Some(copy);
        let at = st.playheads.get(&seq).copied().unwrap_or_default();
        st.playheads.insert(copy, at);
        st.selection.clear();
        Ok(())
    })?;
    Ok(json!({"applied":ids,"sequence":copy.0,"from":seq.0,"edit":edit,"version":next,"parent":number}))
}

pub fn commands() -> Vec<CommandSpec> {
    macro_rules! spec {
        ($id:literal, $label:literal, $params:literal, $run:expr) => {
            CommandSpec { id: $id, label: $label, menu: &[], shortcut: None, params: $params, enabled: has_seq, run: $run, journal: true }
        };
    }
    macro_rules! read {
        ($id:literal, $label:literal, $params:literal, $run:expr) => {
            CommandSpec { id: $id, label: $label, menu: &[], shortcut: None, params: $params, enabled: always, run: $run, journal: false }
        };
    }
    vec![
        spec!(
            "revision.add",
            "Add Note",
            r#"{"start":ticks? (default playhead),"duration":ticks? (a range),"text":str?,"reach":"frame|shot|scene|video|likeThis"? (default: suggested),"target":{"kind":"clip|caption","id":id}?,"mark":{"shape":"pen|arrow|circle|box|pin|move","points":[[x,y]] (frame 0..1)}?,"refs":[str]?,"keep":bool?,"source":"voice|typed|sketch|transcript|ai"?,"author":str?,"attachments":[{"kind":"sketch|image|frame","path":str,"board":"whiteboard|canvas|storyboard|motion"?,"frames":int?}]?,"round":int? (default: the review round under way)}"#,
            add
        ),
        spec!(
            "revision.set",
            "Edit Note",
            r#"{"id":id,"text":str?,"reach":str?,"target":{"kind","id"}|null?,"mark":{}?,"refs":[str]?,"start":ticks?,"duration":ticks?,"keep":bool?,"source":str?,"attachments":[{}]?}"#,
            set
        ),
        spec!("revision.remove", "Delete Note", r#"{"id":id}"#, remove),
        spec!("revision.close", "Close Note", r#"{"id":id,"done":bool? (false reopens)}"#, close),
        spec!("revision.reply", "Reply to Note", r#"{"id":id,"text":str}"#, reply),
        read!("revision.list", "List Notes", r#"{"open":bool? (only open to-dos)}"#, list),
        read!("revision.objects", "What Is Under the Pen", r#"{"time":ticks?,"area":[x0,y0,x1,y1]? (frame 0..1)}"#, objects),
        read!("revision.reaches", "Note Reach Options", r#"{"id":id}"#, reaches),
        read!("revision.preview", "Note Before and After", r#"{"id":id,"width":int?,"height":int?}"#, preview),
        spec!(
            "revision.propose",
            "Answer a Note",
            r#"{"id":id,"summary":str (one plain sentence),"commands":[{"id":str,"params":{}}] | "question":str | "cannot":str,"at":ticks? (frame for before/after)}"#,
            propose
        ),
        spec!("revision.confirm", "Confirm Note Change", r#"{"id":id}"#, |s, p| set_status(
            s,
            "revision.confirm",
            "Confirm Note Change",
            p,
            NoteStatus::Shown,
            NoteStatus::Confirmed
        )),
        spec!("revision.skip", "Skip Note Change", r#"{"id":id}"#, |s, p| {
            let id = id_p("revision.skip", p)?;
            let from = note(s.active_sequence().ok_or(crate::EngineError::NoSequence)?, "revision.skip", id)?.status;
            let from = if from == NoteStatus::Confirmed { NoteStatus::Confirmed } else { NoteStatus::Shown };
            set_status(s, "revision.skip", "Skip Note Change", p, from, NoteStatus::Open)
        }),
        spec!("revision.apply", "Apply Confirmed Notes", r#"{"ids":[id]?,"all":bool? (confirm every shown change first)}"#, apply),
    ]
}
