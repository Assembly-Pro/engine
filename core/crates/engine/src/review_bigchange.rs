//! Big changes in the review quiz (Assembly Pro app design notes: review-vision-20261120.md "Cost for big changes";
//! review-vision-interview-20261120.md round 4 "Structural changes"): a structural note ("open cold with the $40
//! story, then the intro") becomes its own new version in a new order.
//!
//! The quiz offers two depths, labelled and costed by the app: **Rough cut only** (one structural AI request, made
//! only when the user picked it and approved) and **Full redo** (the rough cut, then the linked workflow's finishing
//! steps; only when a workflow run is linked to the sequence, else disabled with a templated reason).
//!
//! - [`prompt`] builds the structural request from the sequence (sections from the transcript's paragraphs, else
//!   the main track's clips, with times, speakers and the words with time marks; the graphics on top) and the note.
//! - [`segments`] reads the reply: an ordered list of parts of the current timeline to keep, with short reasons.
//!   Parts are checked (in the edit, in order, no overlaps, at least half a second) and snapped off words.
//! - `sequence.reorderRanges` (an engine command, risk "big", so it passes the same gate and dry-run as every plan
//!   change) lays the parts out in the new order from the start in ONE undo step: clips cut at the part edges and
//!   moved with their part (their sound, effects, transitions inside the part too), captions and markers follow;
//!   what no part keeps goes after the new order, disabled (never deleted); graphics (and beds over most of the
//!   edit) that cross a part edge stay where they are, or are set aside disabled at the end when their place is
//!   taken. The report lists each.

use std::collections::HashSet;

use assembly_edit as edit;
use assembly_project::{ClipId, ItemId, ItemKind, Sequence, TrackId, TrackItem};
use assembly_time::{TICKS_PER_SECOND, Tick};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, bad, has_seq};
use crate::{Result, Session};

/// The option tags the app gives a Big item's two options.
pub const ROUGH: &str = "rough";
pub const FULL: &str = "full";
pub const ROUGH_LABEL: &str = "Rough cut only";
pub const FULL_LABEL: &str = "Full redo";
pub const NO_WORKFLOW: &str = "No workflow is linked to this sequence; only the rough cut can run";
const NOTHING: &str = "This sequence has nothing to put in a new order";
pub const REORDER: &str = "sequence.reorderRanges";

const MAX_SECTIONS: usize = 80;
const MAX_SEGMENTS: usize = 60;
const MAX_WORDS: usize = 9000;
const MAX_GRAPHICS: usize = 40;
/// A time mark every this many words in a section's text.
const MARK_EVERY: usize = 12;
/// Words shown at each end of a section when the transcript is too long to send whole.
const ENDS: usize = 25;
const PARAGRAPH_GAP_S: f64 = 1.0;
const MIN_PART_S: f64 = 0.5;
/// How far past the edit's ends a part may reach (rounding in the model's seconds) before it is refused.
const SLACK_S: f64 = 0.5;
const MAX_REPLY: usize = 256 * 1024;

fn secs(t: Tick) -> f64 {
    (t.seconds() * 100.0).round() / 100.0
}

fn clock(t: Tick) -> String {
    let s = t.seconds().max(0.0) as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

fn tick_s(x: f64) -> Tick {
    Tick((x * TICKS_PER_SECOND as f64).clamp(i64::MIN as f64, i64::MAX as f64) as i64)
}

/// Items that stay whole at a part edge: native graphics and anything that is not footage (titles, adjustment
/// layers, generated graphics).
fn graphic_items(s: &Session) -> HashSet<ItemId> {
    s.project
        .items
        .iter()
        .filter(|(id, it)| {
            s.project.podcast_graphics.contains_key(id) || !matches!(it.kind, ItemKind::Media(_) | ItemKind::Sequence(_) | ItemKind::Subclip { .. })
        })
        .map(|(id, _)| *id)
        .collect()
}

/// A bed: a clip under most of the edit (background, sidebar, music) stays where it is.
fn bed(it: &TrackItem, duration: Tick) -> bool {
    it.duration.0.saturating_mul(2) >= duration.0 && duration.0 > 0
}

fn active(s: &Session) -> Result<(ItemId, &Sequence)> {
    let id = s.state.active_sequence.ok_or(crate::EngineError::NoSequence)?;
    Ok((id, s.project.sequence(id).ok_or(crate::EngineError::NoSequence)?))
}

/// The sections the request shows: transcript paragraphs (merged to at most [`MAX_SECTIONS`]), else the main
/// track's clips. Each: {n, from_s, to_s, speaker?, shows?, text?}.
fn sections(s: &Session, q: &Sequence) -> Vec<Value> {
    let words = crate::transcript::sequence_words(s);
    if !words.is_empty() {
        let paras = edit::transcript::paragraphs(&words, tick_s(PARAGRAPH_GAP_S));
        let chunk = paras.len().div_ceil(MAX_SECTIONS).max(1);
        let total: usize = words.len();
        let mut out = Vec::new();
        for group in paras.chunks(chunk) {
            let (Some(first), Some(last)) = (group.first(), group.last()) else { continue };
            let range = first.start..last.end;
            let Some(ws) = words.get(range) else { continue };
            let (Some(a), Some(b)) = (ws.first(), ws.last()) else { continue };
            let mut speakers: Vec<&str> = Vec::new();
            for w in ws {
                let sp = w.speaker.as_deref().unwrap_or("");
                if !sp.is_empty() && !speakers.contains(&sp) {
                    speakers.push(sp);
                }
            }
            let marked = |k: usize, w: &edit::transcript::SeqWord| {
                if k.is_multiple_of(MARK_EVERY) { format!("[{}] {}", secs(w.start), w.text) } else { w.text.clone() }
            };
            let text = if total <= MAX_WORDS || ws.len() <= ENDS * 2 {
                ws.iter().enumerate().map(|(k, w)| marked(k, w)).collect::<Vec<_>>().join(" ")
            } else {
                let head: Vec<String> = ws.iter().take(ENDS).enumerate().map(|(k, w)| marked(k, w)).collect();
                let skip = ws.len() - ENDS;
                let tail: Vec<String> =
                    ws.iter().enumerate().skip(skip).map(|(k, w)| if k == skip { format!("[{}] {}", secs(w.start), w.text) } else { w.text.clone() }).collect();
                format!("{} ... {}", head.join(" "), tail.join(" "))
            };
            out.push(json!({"n":out.len() + 1,"from_s":secs(a.start),"to_s":secs(b.end),"speaker":speakers.join(", "),"text":text}));
        }
        return out;
    }
    // No transcript: the clips of the lowest video track that has footage, as they play.
    let graphics = graphic_items(s);
    let dur = q.duration();
    let Some(track) = q.video_tracks.iter().find(|t| t.items.iter().any(|c| !graphics.contains(&c.item) && !bed(c, dur))) else { return Vec::new() };
    let clips: Vec<&TrackItem> = track.items.iter().filter(|c| !graphics.contains(&c.item) && !bed(c, dur)).collect();
    let chunk = clips.len().div_ceil(MAX_SECTIONS).max(1);
    clips
        .chunks(chunk)
        .enumerate()
        .filter_map(|(k, g)| {
            let (a, b) = (g.first()?, g.last()?);
            let names: Vec<&str> = g.iter().map(|c| c.name.as_str()).take(4).collect();
            Some(json!({"n":k + 1,"from_s":secs(a.start),"to_s":secs(b.end()),"shows":names.join(", ")}))
        })
        .collect()
}

/// Graphics on top (they stay with their part when inside one): {name, from_s, to_s}.
fn graphics_json(s: &Session, q: &Sequence) -> Vec<Value> {
    let graphics = graphic_items(s);
    let mut out: Vec<(Tick, Value)> = q
        .video_tracks
        .iter()
        .flat_map(|t| &t.items)
        .filter(|c| graphics.contains(&c.item) && !bed(c, q.duration()))
        .map(|c| (c.start, json!({"name":c.name,"from_s":secs(c.start),"to_s":secs(c.end())})))
        .collect();
    out.sort_by_key(|(t, _)| *t);
    out.into_iter().take(MAX_GRAPHICS).map(|(_, v)| v).collect()
}

const INSTRUCTIONS: &str = "You restructure a video edit from the user's note. Return ONLY one JSON object, no prose:\n\
{\"segments\":[{\"from_s\":seconds,\"to_s\":seconds,\"why\":\"short reason\"}]}\n\
The segments ARE the new edit, in their new order: each is a range of the CURRENT timeline, in seconds. \
Everything no segment keeps is left out of the new order (the app keeps it at the end, disabled). Rules:\n\
- Times come from `sections`: [12.3] marks the time of the word after it. Start and end each segment between words, \
at the end of a sentence or a section where you can.\n\
- Segments must not overlap, each at least 1 second. Keep what the note does not ask to change, in its current order.\n\
- Do only what the note asks. Graphics inside a segment move with it.\n\
- why: a few plain words (\"the $40 story as a cold open\"). No emojis, nothing cute.";

/// The structural request for the active sequence and a big item (`note`: {what, why, heard: [...]}): the prompt
/// and how many sections it shows. Errors when there is nothing to reorder.
pub fn prompt(s: &Session, note: &Value) -> std::result::Result<(String, usize), String> {
    let (id, q) = active(s).map_err(|e| e.to_string())?;
    let sections = sections(s, q);
    if sections.len() < 2 {
        return Err(NOTHING.into());
    }
    let name = s.project.item(id).map(|it| it.name.clone()).unwrap_or_default();
    let context = json!({"note":note,"sequence":{"name":name,"duration_s":secs(q.duration()),"fps":q.settings.frame_rate.as_f64()},
        "sections":sections,"graphics":graphics_json(s, q)});
    let n = sections.len();
    Ok((format!("{INSTRUCTIONS}\n\n{}", serde_json::to_string_pretty(&context).unwrap_or_default()), n))
}

/// Thousands of tokens a structural request will use: the prompt (about 4 characters a token) and a reply of about
/// 40 tokens a part (a part every few sections), at least 1.
pub fn estimate_k(prompt: &str, sections: usize) -> u32 {
    let reply = sections.div_ceil(3).clamp(4, MAX_SEGMENTS) * 40;
    ((prompt.len() / 4 + reply).div_ceil(1000)).clamp(1, 5000) as u32
}

/// The two options of a Big item for the active sequence: (rough, full), labelled, costed and with why one cannot
/// run. `note` as in [`prompt`].
pub fn options(s: &Session, note: &Value) -> (assembly_project::PlanOption, assembly_project::PlanOption) {
    let mut rough = assembly_project::PlanOption { label: ROUGH_LABEL.into(), tag: ROUGH.into(), ..Default::default() };
    let mut full = assembly_project::PlanOption { label: FULL_LABEL.into(), tag: FULL.into(), ..Default::default() };
    match prompt(s, note) {
        Ok((p, n)) => {
            rough.cost = estimate_k(&p, n);
            full.cost = rough.cost;
        }
        Err(e) => {
            rough.problem = e.clone();
            full.problem = e;
        }
    }
    if full.problem.is_empty() && workflow(s).is_none() {
        full.problem = NO_WORKFLOW.into();
    }
    (rough, full)
}

/// The workflow run linked to the active sequence or another version of its edit, by name.
pub fn workflow(s: &Session) -> Option<String> {
    let seq = s.state.active_sequence?;
    let mut ids = vec![seq.0];
    if let Some((edit, _)) = crate::revisions::version_of(s, seq) {
        ids.extend(s.project.sequences().filter(|it| it.metadata.get("appa.edit") == Some(&edit)).map(|it| it.id.0));
    }
    crate::workflow::graph_runtime::linked_run(s, &ids)
}

/// One part of the new order: a range of the current timeline and the model's short reason.
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub from: Tick,
    pub to: Tick,
    pub why: String,
}

/// Read and check a structural reply against the active sequence: the parts in their new order, snapped off words
/// and onto frames. Errors are templated and say which part.
pub fn segments(s: &Session, reply: &str) -> std::result::Result<Vec<Part>, String> {
    if reply.len() > MAX_REPLY {
        return Err("The reply is too long".into());
    }
    let (Some(a), Some(b)) = (reply.find('{'), reply.rfind('}')) else { return Err("The reply has no JSON object".into()) };
    let v: Value = serde_json::from_str(reply.get(a..=b).ok_or("The reply has no JSON object")?).map_err(|e| format!("The reply is not valid JSON: {e}"))?;
    let raw = v["segments"].as_array().ok_or("The reply has no `segments` list")?;
    if raw.is_empty() {
        return Err("The reply has no parts".into());
    }
    if raw.len() > MAX_SEGMENTS {
        return Err(format!("The reply has more than {MAX_SEGMENTS} parts"));
    }
    let (_, q) = active(s).map_err(|e| e.to_string())?;
    let dur = q.duration();
    let rate = q.settings.frame_rate;
    let words = crate::transcript::sequence_words(s);
    // Off a word: a time inside a word moves to its nearer edge.
    let off_word = |t: Tick| -> Tick {
        match edit::transcript::word_at(&words, t).and_then(|i| words.get(i)) {
            Some(w) if t > w.start => {
                if t - w.start <= w.end - t {
                    w.start
                } else {
                    w.end
                }
            }
            _ => t,
        }
    };
    let mut parts = Vec::new();
    for (k, p) in raw.iter().enumerate() {
        let n = k + 1;
        let (Some(from), Some(to)) = (p["from_s"].as_f64(), p["to_s"].as_f64()) else { return Err(format!("Part {n} has no from_s and to_s")) };
        if !from.is_finite() || !to.is_finite() {
            return Err(format!("Part {n} has no from_s and to_s"));
        }
        if from < -SLACK_S || to > dur.seconds() + SLACK_S {
            return Err(format!("Part {n} ({}-{}) is outside the edit (0:00-{})", clock(tick_s(from.max(0.0))), clock(tick_s(to.max(0.0))), clock(dur)));
        }
        let snap = |t: Tick| rate.snap_nearest(off_word(t)).clamp(Tick::ZERO, dur);
        let (a, b) = (snap(tick_s(from.max(0.0))), snap(tick_s(to.min(dur.seconds()))));
        if b <= a {
            return Err(format!("Part {n} starts after it ends"));
        }
        if (b - a).seconds() < MIN_PART_S {
            return Err(format!("Part {n} is shorter than half a second"));
        }
        let why: String = p["why"].as_str().unwrap_or_default().trim().chars().take(200).collect();
        parts.push(Part { from: a, to: b, why });
    }
    let mut sorted: Vec<(usize, &Part)> = parts.iter().enumerate().collect();
    sorted.sort_by_key(|(_, p)| p.from);
    for w in sorted.windows(2) {
        if let [(i, x), (j, y)] = w
            && y.from < x.to
        {
            return Err(format!("Parts {} and {} overlap", (*i).min(*j) + 1, (*i).max(*j) + 1));
        }
    }
    let same_order = sorted.iter().enumerate().all(|(k, (i, _))| k == *i);
    let whole = parts.first().is_some_and(|p| p.from <= rate.frame_duration()) && parts.last().is_some_and(|p| p.to >= dur - rate.frame_duration());
    let gaps = sorted.windows(2).any(|w| matches!(w, [(_, x), (_, y)] if y.from > x.to));
    if same_order && whole && !gaps {
        return Err("The new order is the same as the current one".into());
    }
    Ok(parts)
}

/// The command that makes `parts` (see [`REORDER`]).
pub fn command(parts: &[Part]) -> Value {
    json!({"id":REORDER,"params":{"ranges":parts.iter().map(|p| json!({"from":p.from.0,"to":p.to.0})).collect::<Vec<_>>()}})
}

/// Ranges in play order: the kept parts (new order), then what no part keeps (in its old order); each with where it
/// starts now.
struct Layout {
    order: Vec<(Tick, Tick)>,
    at: Vec<Tick>,
    kept: usize,
    end: Tick,
}

impl Layout {
    fn new(kept: &[(Tick, Tick)], dur: Tick) -> Layout {
        let mut sorted = kept.to_vec();
        sorted.sort_by_key(|r| r.0);
        let mut rest = Vec::new();
        let mut t = Tick::ZERO;
        for (a, b) in &sorted {
            if *a > t {
                rest.push((t, *a));
            }
            t = t.max(*b);
        }
        if t < dur {
            rest.push((t, dur));
        }
        let order: Vec<(Tick, Tick)> = kept.iter().copied().chain(rest).collect();
        let mut at = Vec::with_capacity(order.len());
        let mut x = Tick::ZERO;
        for (a, b) in &order {
            at.push(x);
            x += *b - *a;
        }
        Layout { order, at, kept: kept.len(), end: x }
    }
    fn range_of(&self, t: Tick) -> Option<usize> {
        self.order.iter().position(|(a, b)| *a <= t && t < *b)
    }
    fn map(&self, i: usize, t: Tick) -> Tick {
        match (self.order.get(i), self.at.get(i)) {
            (Some((a, _)), Some(at)) => *at + (t - *a),
            _ => t,
        }
    }
    fn boundaries(&self, dur: Tick) -> Vec<Tick> {
        let mut b: Vec<Tick> = self.order.iter().take(self.kept).flat_map(|(a, b)| [*a, *b]).filter(|t| *t > Tick::ZERO && *t < dur).collect();
        b.sort();
        b.dedup();
        b
    }
}

fn mid(a: Tick, b: Tick) -> Tick {
    Tick(a.0 + (b.0 - a.0) / 2)
}

/// Lay `kept` out in that order in `q` (see the module docs). The report: {parts, notUsed, leftInPlace, setAside}.
fn layout(q: &mut Sequence, kept: &[(Tick, Tick)], graphics: &HashSet<ItemId>, ctx: &mut edit::EditCtx) -> Result<Value> {
    const CMD: &str = REORDER;
    let dur = q.duration();
    let l = Layout::new(kept, dur);
    let whole = |c: &TrackItem| graphics.contains(&c.item) || bed(c, dur);
    // Cut footage at the part edges (graphics and beds stay whole).
    for b in l.boundaries(dur) {
        let ids: Vec<ClipId> =
            q.video_tracks.iter().chain(&q.audio_tracks).flat_map(|t| &t.items).filter(|c| c.start < b && b < c.end() && !whole(c)).map(|c| c.id).collect();
        if !ids.is_empty() {
            edit::razor_items(q, &ids, b, ctx);
        }
    }
    // Where everything goes.
    let mut moves: Vec<(ClipId, TrackId, Tick)> = Vec::new();
    let mut placed: Vec<(TrackId, Tick, Tick)> = Vec::new();
    let mut stay: Vec<(TrackId, TrackItem)> = Vec::new();
    let mut off: Vec<ClipId> = Vec::new();
    for t in q.video_tracks.iter().chain(&q.audio_tracks) {
        if t.locked && !t.items.is_empty() {
            return Err(bad(CMD, format!("track {} is locked", t.name)));
        }
        for c in &t.items {
            let (first, last) = (l.range_of(c.start), l.range_of(Tick(c.end().0.saturating_sub(1))));
            if whole(c) && first != last {
                stay.push((t.id, c.clone()));
                continue;
            }
            let Some(i) = l.range_of(mid(c.start, c.end())).or(first) else {
                placed.push((t.id, c.start, c.end()));
                continue;
            };
            let to = l.map(i, c.start);
            if i >= l.kept && c.enabled {
                off.push(c.id);
            }
            placed.push((t.id, to, to + c.duration));
            if to != c.start {
                moves.push((c.id, t.id, to));
            }
        }
    }
    // Graphics across a part edge keep their time when it is free on their track; else they are set aside.
    let mut left = Vec::new();
    let mut aside = Vec::new();
    let mut tail = l.end.max(dur);
    for (tid, c) in stay {
        let free = !placed.iter().any(|(t, a, b)| *t == tid && *a < c.end() && c.start < *b);
        if free {
            placed.push((tid, c.start, c.end()));
            left.push(json!({"name":c.name,"at":c.start.0}));
        } else {
            moves.push((c.id, tid, tail));
            if c.enabled {
                off.push(c.id);
            }
            aside.push(json!({"name":c.name,"at":tail.0}));
            tail += c.duration;
        }
    }
    // Transitions inside one part move with it; the rest are dropped with their edit point.
    let mut transitions = Vec::new();
    for t in q.video_tracks.iter_mut().chain(q.audio_tracks.iter_mut()) {
        for tr in std::mem::take(&mut t.transitions) {
            if let Some(i) = l.range_of(tr.start).filter(|i| l.range_of(Tick((tr.start + tr.duration).0.saturating_sub(1))) == Some(*i)) {
                let mut tr = tr;
                tr.start = l.map(i, tr.start);
                transitions.push((t.id, tr));
            }
        }
    }
    if !moves.is_empty() {
        edit::move_items_with_lineage(q, &moves, false, ctx)?;
    }
    for t in q.video_tracks.iter_mut().chain(q.audio_tracks.iter_mut()) {
        for c in t.items.iter_mut().filter(|c| off.contains(&c.id)) {
            c.enabled = false;
        }
        t.transitions.extend(transitions.iter().filter(|(id, _)| *id == t.id).map(|(_, tr)| tr.clone()));
        edit::remove_orphan_transitions(t);
    }
    // Captions follow their part (cut to it when they cross an edge); markers too.
    for tr in q.caption_tracks.iter_mut() {
        if tr.locked && !tr.captions.is_empty() {
            return Err(bad(CMD, format!("caption track {} is locked", tr.name)));
        }
        for c in tr.captions.iter_mut() {
            let Some(i) = l.range_of(mid(c.start, c.end())) else { continue };
            let Some((ra, rb)) = l.order.get(i).copied() else { continue };
            let (a, b) = (c.start.max(ra), c.end().min(rb));
            if b <= a {
                continue;
            }
            if !c.media.is_empty() {
                c.media = c.media_window(a - c.start, b - c.start);
            }
            c.start = l.map(i, a);
            c.duration = b - a;
        }
        tr.sort();
        tr.check().map_err(|e| bad(CMD, format!("captions would overlap: {e}")))?;
    }
    for m in q.markers.iter_mut() {
        if let Some(i) = l.range_of(m.start) {
            m.start = l.map(i, m.start);
        }
    }
    q.markers.sort_by_key(|m| m.start);
    let parts: Vec<Value> = l.order.iter().zip(&l.at).take(l.kept).map(|((a, b), at)| json!({"from":a.0,"to":b.0,"at":at.0})).collect();
    let unused: Vec<Value> = l.order.iter().zip(&l.at).skip(l.kept).map(|((a, b), at)| json!({"from":a.0,"to":b.0,"at":at.0})).collect();
    let length = l.at.get(l.kept).copied().unwrap_or(l.end);
    Ok(json!({"parts":parts,"notUsed":unused,"leftInPlace":left,"setAside":aside,"length":length.0}))
}

/// `sequence.reorderRanges {ranges:[{from,to}]}`.
fn reorder(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = REORDER;
    let raw = p["ranges"].as_array().filter(|a| !a.is_empty()).ok_or_else(|| bad(CMD, "need `ranges` [{from, to}] in ticks"))?;
    if raw.len() > MAX_SEGMENTS {
        return Err(bad(CMD, format!("at most {MAX_SEGMENTS} ranges")));
    }
    let (_, q) = active(s)?;
    let dur = q.duration();
    let mut kept = Vec::new();
    for r in raw {
        let (Some(a), Some(b)) = (r["from"].as_i64(), r["to"].as_i64()) else { return Err(bad(CMD, "every range needs `from` and `to` (ticks)")) };
        let (a, b) = (Tick(a), Tick(b));
        if a < Tick::ZERO || b > dur || b <= a {
            return Err(bad(CMD, format!("range {}-{} is not inside the sequence (0:00-{})", clock(a), clock(b), clock(dur))));
        }
        kept.push((a, b));
    }
    let mut sorted = kept.clone();
    sorted.sort_by_key(|r| r.0);
    if sorted.windows(2).any(|w| matches!(w, [x, y] if y.0 < x.1)) {
        return Err(bad(CMD, "ranges overlap"));
    }
    let graphics = graphic_items(s);
    s.edit_sequence_copies("Reorder Ranges", move |q, ctx, st| {
        st.selection.clear();
        layout(q, &kept, &graphics, ctx)
    })
}

pub fn commands() -> Vec<CommandSpec> {
    vec![CommandSpec {
        id: REORDER,
        label: "Reorder Ranges",
        menu: &[],
        shortcut: None,
        params: r#"{"ranges":[{"from":ticks,"to":ticks}]} lay these ranges out in this order from the start; the rest follows, disabled; graphics across a range edge stay where they are"#,
        enabled: has_seq,
        run: reorder,
        journal: true,
    }]
}
