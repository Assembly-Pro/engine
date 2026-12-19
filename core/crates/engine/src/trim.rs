//! Trim mode: selected edit points and keyboard trimming (the reference editor's trim workflow).
//!
//! An edit point is one edge of a clip plus a trim kind. Trim and Ripple act on that edge; Roll acts
//! on the edge shared with the adjacent clip on the same track. Trimming delegates to the
//! `timeline.trim` / `timeline.roll` commands so linked partners and sync locks behave the same as
//! with the mouse.
//!
//! **Trim Monitor** ([`monitor_info`]): while edit points are selected the Program monitor shows the
//! outgoing clip's last frame and the incoming clip's first frame, with the Out/In shift counters
//! ([`TrimShift`]) that count how far each side moved since the edit point was selected.
//!
//! **Dynamic trimming** ([`TrimPlayback`]): in trim mode J/L "play" the edit point — it moves at the
//! shuttle speed (L forward, J backward, pressing again doubles the speed up to 8×, Shift = slow)
//! and the sequence updates live. K stops and commits: the whole dynamic trim is **one** undo step.
//! Space loops playback around the edit (Preferences ▸ Playback preroll/postroll). Everything is
//! driven by a caller-supplied clock (`clock`, seconds): the UI passes its frame time, tests pass
//! exact values, so dynamic trims are deterministic.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use assembly_project::{ClipId, Project, Sequence, TrackId, TrackKind};
use assembly_time::{Tick, TimeRange};

use crate::{EngineError, Result, Session};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TrimKind {
    /// Regular trim: the edge moves, leaving a gap or covering a neighbour's gap.
    Trim,
    /// Ripple: the edge moves and later material shifts to close/open the difference.
    Ripple,
    /// Roll: the shared edge between two adjacent clips moves; duration is unchanged.
    Roll,
}

impl TrimKind {
    fn next(self) -> Self {
        match self {
            TrimKind::Ripple => TrimKind::Roll,
            TrimKind::Roll => TrimKind::Trim,
            TrimKind::Trim => TrimKind::Ripple,
        }
    }
}

/// Trim Monitor counters: how far the outgoing clip's Out point and the incoming clip's In point
/// moved since the edit point was selected.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrimShift {
    pub out_shift: Tick,
    pub in_shift: Tick,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditPoint {
    pub clip: ClipId,
    /// The clip's Out edge (else its In edge).
    pub out: bool,
    pub kind: TrimKind,
    /// Option-click: trim only this clip, not its linked partners.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unlinked: bool,
}

/// Time of an edit point in the sequence.
pub fn edit_time(seq: &Sequence, ep: &EditPoint) -> Option<Tick> {
    let (_, it) = seq.find_item(ep.clip)?;
    Some(if ep.out { it.end() } else { it.start })
}

/// The (left, right) clips of a roll at this edit point.
pub fn roll_pair(seq: &Sequence, ep: &EditPoint) -> Option<(ClipId, ClipId)> {
    let (tid, it) = seq.find_item(ep.clip)?;
    let track = seq.track(tid)?;
    if ep.out {
        let right = track.items.iter().find(|o| o.start == it.end())?;
        Some((it.id, right.id))
    } else {
        let left = track.items.iter().find(|o| o.end() == it.start)?;
        Some((left.id, it.id))
    }
}

fn kind_p(p: &Value) -> Option<TrimKind> {
    serde_json::from_value(p.get("kind")?.clone()).ok()
}

/// `trim.selectEditPoint {clip, edge: "in"|"out", kind, add?, linked?}` (`linked: false` =
/// Option-click: the edit point trims only this side of a linked clip)
pub fn select(s: &mut Session, p: &Value) -> Result<Value> {
    let clip = p.get("clip").and_then(Value::as_u64).map(ClipId).ok_or_else(|| EngineError::Other("need `clip`".into()))?;
    let out = p.get("edge").and_then(Value::as_str) != Some("in");
    let kind = kind_p(p).unwrap_or(TrimKind::Trim);
    s.active_sequence().and_then(|q| q.find_item(clip)).ok_or_else(|| EngineError::Other(format!("no clip {}", clip.0)))?;
    let unlinked = p.get("linked").and_then(Value::as_bool) == Some(false);
    let ep = EditPoint { clip, out, kind, unlinked };
    if p.get("add").and_then(Value::as_bool).unwrap_or(false) {
        if let Some(i) = s.state.edit_points.iter().position(|e| e.clip == clip && e.out == out) {
            s.state.edit_points.remove(i);
        } else {
            s.state.edit_points.push(ep);
        }
    } else {
        s.state.edit_points = vec![ep];
    }
    s.state.selection.clear();
    reset_shift(s);
    Ok(json!({"editPoints": s.state.edit_points}))
}

/// `trim.selectNearest {kind: "rippleIn"|"rippleOut"|"roll"|"trimIn"|"trimOut"}`: the edit point
/// nearest the playhead on each targeted track (all tracks when none are targeted).
pub fn select_nearest(s: &mut Session, p: &Value) -> Result<Value> {
    let which = p.get("kind").and_then(Value::as_str).unwrap_or("roll");
    let (kind, want_out) = match which {
        "rippleIn" => (TrimKind::Ripple, Some(false)),
        "rippleOut" => (TrimKind::Ripple, Some(true)),
        "trimIn" => (TrimKind::Trim, Some(false)),
        "trimOut" => (TrimKind::Trim, Some(true)),
        _ => (TrimKind::Roll, None),
    };
    let ph = s.playhead();
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let targeted = s.state.active_sequence.and_then(|id| s.state.targeting.get(&id)).map(|t| t.targeted.clone()).unwrap_or_default();
    let mut points = Vec::new();
    for tr in seq.video_tracks.iter().chain(seq.audio_tracks.iter()) {
        if !targeted.is_empty() && !targeted.contains(&tr.id) {
            continue;
        }
        // nearest edge on this track
        let mut best: Option<(i64, EditPoint)> = None;
        for it in &tr.items {
            for out in [false, true] {
                if want_out.is_some_and(|w| w != out) {
                    continue;
                }
                let t = if out { it.end() } else { it.start };
                let ep = EditPoint { clip: it.id, out, kind, unlinked: false };
                if kind == TrimKind::Roll && roll_pair(seq, &ep).is_none() {
                    continue;
                }
                let d = (t - ph).0.abs();
                if best.is_none_or(|(bd, _)| d < bd) {
                    best = Some((d, ep));
                }
            }
        }
        if let Some((_, ep)) = best {
            // one roll point per edge: skip the partner's mirror of an edge already chosen
            if kind == TrimKind::Roll
                && points.iter().any(|e: &EditPoint| {
                    let (Some((left, right)), Some((next_left, next_right))) = (roll_pair(seq, e), roll_pair(seq, &ep)) else { return false };
                    if (left, right) == (next_left, next_right) {
                        return true;
                    }
                    let (Some((_, a)), Some((_, b)), Some((_, c)), Some((_, d))) =
                        (seq.find_item(left), seq.find_item(right), seq.find_item(next_left), seq.find_item(next_right))
                    else {
                        return false;
                    };
                    a.link.is_some() && b.link.is_some() && a.link == c.link && b.link == d.link && a.end() == c.end()
                })
            {
                continue;
            }
            points.push(ep);
        }
    }
    s.state.edit_points = points;
    s.state.selection.clear();
    reset_shift(s);
    Ok(json!({"editPoints": s.state.edit_points}))
}

/// `trim.toggleType`: cycle Ripple → Roll → Trim for every selected edit point.
pub fn toggle_type(s: &mut Session) -> Result<Value> {
    for e in s.state.edit_points.iter_mut() {
        e.kind = e.kind.next();
    }
    Ok(json!({"editPoints": s.state.edit_points}))
}

/// Trim every selected edit point by `delta` (edit point movement; positive = later).
fn trim_all(s: &mut Session, delta: Tick) -> Result<Value> {
    let applied = trim_all_raw(s, delta)?;
    let first = applied.first().and_then(Value::as_i64).map(Tick).unwrap_or_default();
    add_shift(s, first);
    Ok(json!({"applied": applied}))
}

/// Add an applied movement of the primary edit point to the Trim Monitor's shift counters.
fn add_shift(s: &mut Session, d: Tick) {
    let Some(ep) = s.state.edit_points.first() else { return };
    match (ep.kind, ep.out) {
        (TrimKind::Roll, _) => {
            s.state.trim_shift.out_shift += d;
            s.state.trim_shift.in_shift += d;
        }
        (_, true) => s.state.trim_shift.out_shift += d,
        (_, false) => s.state.trim_shift.in_shift += d,
    }
}

/// Reset the Trim Monitor counters (a new edit point selection starts a new trim session).
fn reset_shift(s: &mut Session) {
    s.state.trim_shift = TrimShift::default();
}

fn trim_all_raw(s: &mut Session, delta: Tick) -> Result<Vec<Value>> {
    use crate::commands::{roll_linked, trim_linked, with_links};
    use assembly_edit::{Edge, TrimMode};
    if s.state.edit_points.is_empty() {
        return Err(EngineError::Other("no edit points selected".into()));
    }
    let pts = s.state.edit_points.clone();
    let linked = s.state.linked_selection;
    // each point's clips (its clip or roll pair, plus linked partners unless Option-selected)
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let partners: Vec<Vec<ClipId>> = pts
        .iter()
        .map(|ep| {
            let own = match roll_pair(seq, ep).filter(|_| ep.kind == TrimKind::Roll) {
                Some((l, r)) => vec![l, r],
                None => vec![ep.clip],
            };
            if ep.unlinked { own } else { with_links(s, &own) }
        })
        .collect();
    // One edit for every point: one undo step, and a failure anywhere leaves nothing trimmed.
    let label = if pts.iter().all(|e| e.kind == TrimKind::Roll) { "Rolling Edit" } else { "Trim" };
    s.edit_sequence(label, |q, ctx, st| {
        let mut done: Vec<ClipId> = Vec::new();
        let mut applied = vec![Value::Null; pts.len()];
        // Ripple points of one side ripple as one group so linked partners and sync-locked tracks
        // shift once, not once per selected point. Asymmetric trims (TRM-035: ripple Out on one
        // track, ripple In on another) give each track one net shift: its own side's, and
        // sync-locked tracks without a point follow the Out side only.
        let side_tracks = |out: bool| -> Vec<TrackId> {
            (0..pts.len())
                .filter(|i| pts[*i].kind == TrimKind::Ripple && pts[*i].out == out)
                .flat_map(|i| partners[i].iter())
                .filter_map(|c| q.find_item(*c).map(|(t, _)| t))
                .collect()
        };
        let (out_tracks, in_tracks) = (side_tracks(true), side_tracks(false));
        for out in [true, false] {
            let idx: Vec<usize> = (0..pts.len()).filter(|i| pts[*i].kind == TrimKind::Ripple && pts[*i].out == out).collect();
            let mut group: Vec<ClipId> = Vec::new();
            for c in idx.iter().flat_map(|i| partners[*i].iter()) {
                if !group.contains(c) && !done.contains(c) {
                    group.push(*c);
                }
            }
            if group.is_empty() {
                continue;
            }
            let edge = if out { Edge::Out } else { Edge::In };
            let before = q.find_item(group[0]).map(|(_, i)| i.range());
            let first_side = out || out_tracks.is_empty();
            let other = if out { &in_tracks } else { &out_tracks };
            let d = assembly_edit::ripple_trim_group_following(q, &group, edge, delta, ctx, |t| first_side && !other.contains(&t))?;
            if st.ripple_sequence_markers
                && let Some(r) = before
            {
                let (from, shift) = match edge {
                    Edge::In if d > Tick::ZERO => (r.start + d, -d),
                    Edge::In => (r.start, -d),
                    Edge::Out => (r.end(), d),
                };
                crate::sequence_tools::ripple_markers(&mut q.markers, from, shift);
            }
            idx.iter().for_each(|i| applied[*i] = json!(d.0));
            done.extend(group);
        }
        for (i, ep) in pts.iter().enumerate() {
            if ep.kind == TrimKind::Ripple || done.contains(&ep.clip) {
                continue;
            }
            let d = if ep.kind == TrimKind::Roll {
                let Some((l, r)) = roll_pair(q, ep) else { continue };
                roll_linked(q, ctx, l, r, delta, linked && !ep.unlinked)?
            } else {
                trim_linked(q, ctx, ep.clip, &partners[i], if ep.out { Edge::Out } else { Edge::In }, TrimMode::Regular, delta)?
            };
            applied[i] = json!(d.0);
            done.extend(partners[i].iter().copied());
        }
        Ok(applied)
    })
}

/// `trim.nudge {frames}`: Trim Forward/Backward (±1), Many (±5 by default).
pub fn nudge(s: &mut Session, p: &Value) -> Result<Value> {
    let frames = p.get("frames").and_then(Value::as_i64).unwrap_or(1);
    let d = s.sequence_rate().tick_of(frames);
    trim_all(s, d)
}

/// `trim.extendToPlayhead`: move each selected edit point to the playhead.
pub fn extend_to_playhead(s: &mut Session) -> Result<Value> {
    let ph = s.playhead();
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let first = s.state.edit_points.first().and_then(|e| edit_time(seq, e)).ok_or_else(|| EngineError::Other("no edit points selected".into()))?;
    trim_all(s, ph - first)
}

/// `trim.toPlayhead {side: "previous"|"next", ripple}` (Q/W, ⌥Q/⌥W): remove the material between
/// the playhead and the previous (Q) or next (W) edit point on the targeted tracks. Ripple variants
/// extract the range (later material moves left, sync locks respected); the others lift it.
/// A targeted track whose playhead sits in a gap takes part too, and the gap's edges are edit points:
/// W in a gap removes only the rest of the gap (product decision 2026-11-30: W in a 1 s gap on Speaker removed
/// 28 s, up to the music's end, because only tracks with a clip under the playhead were looked at).
pub fn to_playhead(s: &mut Session, p: &Value) -> Result<Value> {
    let next = p.get("side").and_then(Value::as_str) == Some("next");
    let ripple = p.get("ripple").and_then(Value::as_bool).unwrap_or(true);
    let ph = s.playhead();
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let targeted = s.targeting().targeted;
    // A clip under the playhead, or the playhead in a gap: material before it and after it on the track.
    let takes_part = |t: &assembly_project::Track| {
        let under = t.items.iter().any(|i| i.start < ph && ph < i.end());
        let playing = t.items.iter().any(|i| i.start <= ph && ph < i.end());
        let gap = !playing && t.items.iter().any(|i| i.end() <= ph) && t.items.iter().any(|i| i.start > ph);
        under || gap
    };
    let tracks: Vec<TrackId> =
        seq.video_tracks.iter().chain(seq.audio_tracks.iter()).filter(|t| targeted.contains(&t.id) && !t.locked && takes_part(t)).map(|t| t.id).collect();
    if tracks.is_empty() {
        return Err(EngineError::Other("no clip under the playhead on the targeted tracks".into()));
    }
    // nearest edit point on those tracks (a gap's end is a clip's start, its start a clip's end)
    let edits =
        seq.video_tracks.iter().chain(seq.audio_tracks.iter()).filter(|t| tracks.contains(&t.id)).flat_map(|t| t.items.iter().flat_map(|i| [i.start, i.end()]));
    let edge = if next { edits.filter(|e| *e > ph).min() } else { edits.filter(|e| *e < ph).max() };
    let edge = edge.ok_or_else(|| EngineError::Other("no edit point".into()))?;
    let range = if next { TimeRange::from_bounds(ph, edge) } else { TimeRange::from_bounds(edge, ph) };
    let label = match (next, ripple) {
        (true, true) => "Ripple Trim Next Edit to Playhead",
        (false, true) => "Ripple Trim Previous Edit to Playhead",
        (true, false) => "Trim Next Edit to Playhead",
        (false, false) => "Trim Previous Edit to Playhead",
    };
    crate::podcast_sources::atomic(s, label, |work| {
        let seq = work.state.active_sequence.ok_or(EngineError::NoSequence)?;
        let lineage = work.edit_sequence(label, |q, ctx, _| {
            let (_, lineage) =
                if ripple { assembly_edit::extract_with_lineage(q, &tracks, range, ctx) } else { assembly_edit::lift_with_lineage(q, &tracks, range, ctx) };
            Ok(lineage)
        })?;
        crate::podcast_panel_media::retain_fragments(work, seq, &lineage)?;
        Ok(Value::Null)
    })?;
    if !next && ripple {
        // the head before the playhead was removed; park on the new edit (as the reference editor does)
        s.set_playhead(edge);
    }
    Ok(json!({"range": [range.start.0, range.end().0]}))
}

// ------------------------------------------------------------------ Trim Monitor

/// One side of the Trim Monitor: the clip and the frame shown for it.
fn side_json(s: &Session, seq: &Sequence, clip: ClipId, outgoing: bool) -> Option<Value> {
    let (tid, it) = seq.find_item(clip)?;
    let rate = seq.settings.frame_rate;
    let fd = rate.frame_duration();
    let t = if outgoing { it.end() - fd } else { it.start };
    let media_time = it.source_time_at(t.clamp(it.start, it.end() - Tick(1)));
    let track = seq.track(tid)?;
    let tracks = seq.tracks(track.kind);
    let idx = tracks.iter().position(|x| x.id == tid).unwrap_or(0) + 1;
    let track_name = format!("{}{idx}", if track.kind == TrackKind::Video { "V" } else { "A" });
    let item_rate = s.project.item(it.item).map(|i| i.frame_rate()).unwrap_or(rate);
    Some(json!({
        "clip": it.id.0, "item": it.item.0, "name": it.name, "track": track_name, "video": track.kind == TrackKind::Video,
        "time": t.0, "mediaTime": media_time.0, "mediaFrame": item_rate.frame_at(media_time),
        "sourceIn": it.source_in.0, "sourceOut": it.source_out().0,
    }))
}

/// The (outgoing, incoming) clips at an edit point.
pub fn sides(seq: &Sequence, ep: &EditPoint) -> (Option<ClipId>, Option<ClipId>) {
    match roll_pair(seq, ep) {
        Some((l, r)) => (Some(l), Some(r)),
        None if ep.out => (Some(ep.clip), None),
        None => (None, Some(ep.clip)),
    }
}

/// `trim.monitor`: everything the Trim Monitor shows, for the primary (first) edit point.
pub fn monitor_info(s: &Session) -> Value {
    let Some(seq) = s.active_sequence() else { return Value::Null };
    let Some(ep) = s.state.edit_points.first() else { return json!({"active": false}) };
    let rate = seq.settings.frame_rate;
    let (out_c, in_c) = sides(seq, ep);
    let tp = &s.trim_play;
    json!({
        "active": true,
        "kind": ep.kind,
        "edge": if ep.out { "out" } else { "in" },
        "editTime": edit_time(seq, ep).map(|t| t.0),
        "editPoints": s.state.edit_points.len(),
        "outgoing": out_c.and_then(|c| side_json(s, seq, c, true)),
        "incoming": in_c.and_then(|c| side_json(s, seq, c, false)),
        "outShift": rate.frame_at(s.state.trim_shift.out_shift),
        "inShift": rate.frame_at(s.state.trim_shift.in_shift),
        "largeTrimOffset": s.prefs.trim.large_trim_offset,
        "dynamic": tp.dynamic.as_ref().map(|d| json!({"offsetFrames": rate.frame_at(d.offset), "offset": d.offset.0, "speed": d.speed, "atLimit": d.at_limit})),
        "playAround": tp.around.as_ref().map(|a| json!({"start": a.start.0, "end": a.end.0, "loop": a.looping})),
    })
}

/// `trim.applyDefaultTransition` (Apply Default Transitions to Selection, Trim Monitor button): the
/// default video/audio transition at every selected edit point. With linked selection on, a
/// point's linked partners get theirs at the same edge too (a clicked video cut also gets the
/// audio transition; product decision, 2026-11-28), unless the point was Option-clicked. One per cut.
pub fn apply_default_transitions(s: &mut Session) -> Result<Value> {
    let pts = s.state.edit_points.clone();
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    // (clip, Out edge, video, track, cut time)
    let mut cuts: Vec<(ClipId, bool, bool, TrackId, Tick)> = Vec::new();
    for ep in &pts {
        let clips = if ep.unlinked { vec![ep.clip] } else { crate::commands::with_links(s, &[ep.clip]) };
        for c in clips {
            let Some((tid, it)) = seq.find_item(c) else { continue };
            let at = if ep.out { it.end() } else { it.start };
            if !cuts.iter().any(|x| x.3 == tid && x.4 == at) {
                cuts.push((c, ep.out, seq.track(tid).is_some_and(|t| t.kind == TrackKind::Video), tid, at));
            }
        }
    }
    let mut ids = Vec::new();
    let mut warning = None;
    for (clip, out, video, _, _) in cuts {
        let cmd = if video { "sequence.applyVideoTransition" } else { "sequence.applyAudioTransition" };
        if let Ok(r) = s.execute(cmd, json!({"clip": clip.0, "edge": if out { "out" } else { "in" }})) {
            warning = warning.or(r.get("warning").cloned());
            ids.push(r["transition"].clone());
        }
    }
    if ids.is_empty() {
        return Err(EngineError::Other("no transition could be applied at the selected edit points".into()));
    }
    let mut out = json!({"transitions": ids});
    if let Some(w) = warning {
        out["warning"] = w;
    }
    Ok(out)
}

// ------------------------------------------------------------------ dynamic trimming

/// Trim-mode playback state (not project data; never saved).
#[derive(Clone, Debug, Default)]
pub struct TrimPlayback {
    pub dynamic: Option<DynamicTrim>,
    pub around: Option<PlayAround>,
}

impl TrimPlayback {
    pub fn active(&self) -> bool {
        self.dynamic.is_some() || self.around.is_some()
    }
}

/// A J/K/L trim in progress.
#[derive(Clone, Debug)]
pub struct DynamicTrim {
    /// The project before the trim: the one undo step pushed on commit, and the base every live
    /// update re-applies the offset to (so updates never accumulate rounding or clamping).
    before: Arc<Project>,
    shift_before: TrimShift,
    /// Edit point movement applied so far (whole frames).
    pub offset: Tick,
    /// Shuttle speed (× real time); negative = backward, 0 = held (stopped at a limit).
    pub speed: f64,
    anchor_clock: f64,
    anchor_offset: Tick,
    /// The trim ran into a limit (media handle, neighbour, sync) and stopped there.
    pub at_limit: bool,
}

/// Loop (or one-shot) playback around the edit: preroll before it to postroll after it.
#[derive(Clone, Debug)]
pub struct PlayAround {
    pub start: Tick,
    pub end: Tick,
    pub looping: bool,
    clock0: f64,
}

fn clock_p(p: &Value) -> f64 {
    p.get("clock").and_then(Value::as_f64).unwrap_or(0.0)
}

fn direction_p(p: &Value) -> f64 {
    match p.get("direction") {
        Some(Value::String(d)) if d.starts_with('r') || d.starts_with('b') || d.eq_ignore_ascii_case("j") => -1.0,
        Some(v) if v.as_f64().is_some_and(|x| x < 0.0) => -1.0,
        _ => 1.0,
    }
}

/// Whole frames of movement for `secs` of edit point travel (truncated toward zero).
fn frames_for(s: &Session, secs: f64) -> Tick {
    let rate = s.sequence_rate();
    let mag = rate.frame_at(Tick::from_seconds_f64(secs.abs()));
    rate.tick_of(if secs < 0.0 { -mag } else { mag })
}

/// `trim.shuttle {direction: "forward"|"reverse", slow?, clock}` (L / J in trim mode): start a
/// dynamic trim, speed it up (pressing the same direction again doubles the speed, up to 8×) or
/// reverse it.
pub fn shuttle(s: &mut Session, p: &Value) -> Result<Value> {
    let clock = clock_p(p);
    let dir = direction_p(p);
    let slow = p.get("slow").and_then(Value::as_bool).unwrap_or(false);
    s.trim_play.around = None;
    if s.trim_play.dynamic.is_none() {
        s.trim_play.dynamic = Some(DynamicTrim {
            before: s.project.clone(),
            shift_before: s.state.trim_shift,
            offset: Tick::ZERO,
            speed: 0.0,
            anchor_clock: clock,
            anchor_offset: Tick::ZERO,
            at_limit: false,
        });
    } else {
        // bring the offset up to date before changing speed
        tick(s, clock)?;
    }
    let rate = s.sequence_rate();
    let d = s.trim_play.dynamic.as_mut().ok_or_else(|| EngineError::Other("dynamic trimming is not active".into()))?;
    let speed = if slow {
        0.25 * dir
    } else if d.speed * dir > 0.0 && !d.at_limit {
        (d.speed * 2.0).clamp(-8.0, 8.0)
    } else {
        dir
    };
    d.speed = speed;
    d.anchor_clock = clock;
    d.anchor_offset = d.offset;
    d.at_limit = false;
    Ok(json!({"speed": speed, "offsetFrames": rate.frame_at(d.offset)}))
}

/// `trim.drag {frames}` (dragging in the Trim Monitor): move the selected edit points live by
/// `frames` from where the drag started (timeline and monitors follow, no undo step yet);
/// `trim.shuttleStop` commits it as one undo step, `trim.cancelDynamic` restores. A drag past a
/// media / neighbour limit holds at the limit with `atLimit` set.
pub fn drag(s: &mut Session, p: &Value) -> Result<Value> {
    // hostile input: a drag never moves more than a day of frames
    let frames = p.get("frames").and_then(Value::as_i64).unwrap_or(0).clamp(-10_000_000, 10_000_000);
    s.trim_play.around = None;
    if s.trim_play.dynamic.is_none() {
        s.trim_play.dynamic = Some(DynamicTrim {
            before: s.project.clone(),
            shift_before: s.state.trim_shift,
            offset: Tick::ZERO,
            speed: 0.0,
            anchor_clock: 0.0,
            anchor_offset: Tick::ZERO,
            at_limit: false,
        });
    }
    let want = s.sequence_rate().tick_of(frames);
    let got = apply_dynamic(s, want)?;
    if let Some(d) = s.trim_play.dynamic.as_mut() {
        d.offset = got;
        d.anchor_offset = got;
        d.speed = 0.0;
        d.at_limit = got != want;
    }
    Ok(status(s))
}

/// `trim.tick {clock}`: advance dynamic trimming / loop playback to `clock` (call once per frame).
pub fn tick(s: &mut Session, clock: f64) -> Result<Value> {
    if let Some(d) = s.trim_play.dynamic.clone() {
        let want = d.anchor_offset + frames_for(s, (clock - d.anchor_clock).max(0.0) * d.speed);
        if want != d.offset {
            let got = apply_dynamic(s, want)?;
            if let Some(dd) = s.trim_play.dynamic.as_mut() {
                dd.offset = got;
                if got != want {
                    // ran into a limit: hold there (K still commits)
                    dd.at_limit = true;
                    dd.speed = 0.0;
                    dd.anchor_offset = got;
                    dd.anchor_clock = clock;
                }
            }
        }
    } else if let Some(a) = s.trim_play.around.clone() {
        let len = (a.end - a.start).seconds().max(1e-9);
        let mut el = (clock - a.clock0).max(0.0);
        if a.looping {
            el %= len;
        } else if el >= len {
            s.trim_play.around = None;
            s.set_playhead(a.end - s.sequence_rate().frame_duration());
            return Ok(status(s));
        }
        s.set_playhead(a.start + Tick::from_seconds_f64(el));
    }
    Ok(status(s))
}

fn status(s: &Session) -> Value {
    let rate = s.sequence_rate();
    let tp = &s.trim_play;
    json!({
        "playing": tp.active(),
        "dynamic": tp.dynamic.as_ref().map(|d| json!({"offsetFrames": rate.frame_at(d.offset), "speed": d.speed, "atLimit": d.at_limit})),
        "playhead": s.playhead().0,
    })
}

/// Re-apply `offset` to the project as it was before the dynamic trim, without touching the undo
/// history or the journal. Returns the offset that could actually be applied.
fn apply_dynamic(s: &mut Session, offset: Tick) -> Result<Tick> {
    let Some(d) = s.trim_play.dynamic.clone() else { return Ok(Tick::ZERO) };
    let (undo_len, journal_len, limit) = (s.history.undo.len(), s.journal.len(), s.history.limit);
    let redo = std::mem::take(&mut s.history.redo);
    s.history.limit = usize::MAX;
    s.project = d.before.clone();
    let r = if offset == Tick::ZERO { Ok(vec![json!(0)]) } else { trim_all_raw(s, offset) };
    let applied = match r {
        Ok(a) => a.first().and_then(Value::as_i64).map(Tick).unwrap_or_default(),
        Err(_) => {
            // refused outright (e.g. it would break sync): stay where we were
            s.project = d.before.clone();
            if d.offset != Tick::ZERO {
                let _ = trim_all_raw(s, d.offset);
            }
            d.offset
        }
    };
    s.history.undo.truncate(undo_len);
    s.history.limit = limit;
    s.history.redo = redo;
    s.journal.truncate(journal_len);
    s.state.trim_shift = d.shift_before;
    add_shift(s, applied);
    // the Program monitor follows the moving edit
    if let Some(t) = s.active_sequence().and_then(|q| s.state.edit_points.first().and_then(|e| edit_time(q, e))) {
        s.set_playhead(t);
    }
    Ok(applied)
}

/// `trim.shuttleStop {clock?}` (K in trim mode): stop dynamic trimming and commit it as one undo
/// step, and stop loop playback.
pub fn stop(s: &mut Session, p: &Value) -> Result<Value> {
    if let Some(c) = p.get("clock").and_then(Value::as_f64)
        && s.trim_play.dynamic.is_some()
    {
        tick(s, c)?;
    }
    s.trim_play.around = None;
    Ok(commit(s))
}

/// Commit a dynamic trim in progress (one undo step labelled after the trim kind).
pub fn commit(s: &mut Session) -> Value {
    let Some(d) = s.trim_play.dynamic.take() else { return json!({"committed": false}) };
    let rate = s.sequence_rate();
    if d.offset == Tick::ZERO || Arc::ptr_eq(&d.before, &s.project) {
        s.project = d.before;
        s.state.trim_shift = d.shift_before;
        return json!({"committed": false, "offsetFrames": 0});
    }
    let label = match s.state.edit_points.first().map(|e| e.kind) {
        Some(TrimKind::Roll) => "Dynamic Rolling Edit",
        Some(TrimKind::Ripple) => "Dynamic Ripple Trim",
        _ => "Dynamic Trim",
    };
    s.history.undo.push((label.to_string(), d.before));
    if s.history.undo.len() > s.history.limit {
        s.history.undo.remove(0);
    }
    s.history.redo.clear();
    json!({"committed": true, "label": label, "offsetFrames": rate.frame_at(d.offset), "offset": d.offset.0})
}

/// `trim.cancelDynamic` (Esc): drop a dynamic trim in progress, restoring the edit.
pub fn cancel(s: &mut Session) -> Result<Value> {
    s.trim_play.around = None;
    if let Some(d) = s.trim_play.dynamic.take() {
        s.project = d.before;
        s.state.trim_shift = d.shift_before;
        s.fix_state();
        if let Some(t) = s.active_sequence().and_then(|q| s.state.edit_points.first().and_then(|e| edit_time(q, e))) {
            s.set_playhead(t);
        }
        s.revision += 1;
        s.events.push(crate::Event::ProjectChanged { revision: s.revision });
    }
    Ok(Value::Null)
}

/// `trim.playAround {clock, loop?: true, toggle?}` (Space / Shift+K in trim mode): play from
/// preroll before the edit (or the playhead, per Preferences ▸ Trim) to postroll after it.
pub fn play_around(s: &mut Session, p: &Value) -> Result<Value> {
    if s.trim_play.dynamic.is_some() {
        commit(s);
    }
    if s.trim_play.around.is_some() && p.get("toggle").and_then(Value::as_bool).unwrap_or(false) {
        s.trim_play.around = None;
        return Ok(status(s));
    }
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let edit = s.state.edit_points.first().and_then(|e| edit_time(seq, e));
    let center = match edit {
        Some(e) if !s.prefs.trim.playhead_determines_loop => e,
        _ => s.playhead(),
    };
    let rate = seq.settings.frame_rate;
    let dur = seq.duration();
    let start = rate.snap((center - Tick::from_seconds_f64(s.prefs.playback.preroll_seconds)).max(Tick::ZERO));
    let end = rate.snap((center + Tick::from_seconds_f64(s.prefs.playback.postroll_seconds)).min(dur.max(center + rate.frame_duration())));
    let end = end.max(start + rate.frame_duration());
    let looping = p.get("loop").and_then(Value::as_bool).unwrap_or(true);
    s.trim_play.around = Some(PlayAround { start, end, looping, clock0: clock_p(p) });
    s.set_playhead(start);
    Ok(json!({"start": start.0, "end": end.0, "loop": looping}))
}
