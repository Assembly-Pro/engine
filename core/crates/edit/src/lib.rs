//! Timeline edit algebra.
//!
//! Every function takes a `&mut Sequence` (the engine passes a copy-on-write clone) and either
//! applies the whole edit or returns an error leaving the sequence untouched (functions validate
//! first, or work on a clone). Track items never overlap afterwards (checked in tests).
//!
//! Semantics follow the reference editor:
//! - **Overwrite** replaces whatever is under the new item on its track.
//! - **Insert** pushes material right on the target tracks *and every sync-locked, unlocked track*.
//! - **Lift** leaves a gap; **Extract** closes it (ripple) on targeted + sync-locked tracks.
//! - **Ripple delete** removes items and closes the gap; fails if a sync-locked track has material in
//!   the gap (it would lose sync).
//! - Trims: regular, ripple, roll, slip, slide and rate stretch, all limited by media handles and
//!   neighbouring items.
//!
//! Keyframes are stored in media time, so trims and splits never need to move them.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable))]

pub mod caption_speech;
pub mod captions;
pub mod multicam;
pub mod through;
pub mod transcript;

use std::collections::{BTreeMap, HashMap, HashSet};

use assembly_project::{ClipId, ItemId, Sequence, Track, TrackId, TrackItem, Transition, TransitionId};
use assembly_time::{Tick, TimeRange};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EditError {
    #[error("no such track item {0:?}")]
    NoItem(ClipId),
    #[error("no such track {0:?}")]
    NoTrack(TrackId),
    #[error("track is locked")]
    Locked,
    #[error("this edit would break sync on a sync-locked track")]
    SyncLockConflict,
    #[error("not enough media (handles) for this trim")]
    NoHandles,
    #[error("edit would make a clip shorter than one frame")]
    TooShort,
    #[error("nothing to do")]
    Nothing,
    #[error("{0}")]
    Other(String),
}

pub type Result<T> = std::result::Result<T, EditError>;

/// Supplies fresh ids and media durations to edits.
pub struct EditCtx<'a> {
    pub next_id: &'a mut u64,
    /// Media duration of a project item (None = unlimited, e.g. stills / adjustment layers): the
    /// latest media time its clips may show.
    pub media_duration: &'a dyn Fn(ItemId) -> Option<Tick>,
    /// The earliest media time clips of a project item may show (a subclip that restricts trims
    /// starts at its In point; everything else at 0).
    pub media_start: &'a dyn Fn(ItemId) -> Tick,
    /// Minimum item duration (one sequence frame).
    pub min_duration: Tick,
}

impl EditCtx<'_> {
    pub fn alloc(&mut self) -> u64 {
        let v = *self.next_id;
        *self.next_id += 1;
        v
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    In,
    Out,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrimMode {
    Regular,
    Ripple,
}

// ---------------------------------------------------------------------------------------------
// Track-level primitives
// ---------------------------------------------------------------------------------------------

/// Split the item strictly containing `t` into two. Returns the new (right) item's id.
/// `links` maps old link groups to the new group for right-hand pieces (so linked partners split
/// in the same operation stay linked to each other).
pub fn split_track_at(track: &mut Track, t: Tick, ctx: &mut EditCtx, links: &mut HashMap<u64, u64>) -> Option<ClipId> {
    let idx = track.items.iter().position(|i| i.start < t && t < i.end())?;
    let left = &mut track.items[idx];
    let mut right = left.clone();
    let cut = t - left.start;
    right.remap_carry = left.remap_carry_after(cut);
    left.duration = cut;
    let new_id = ClipId(ctx.alloc());
    right.id = new_id;
    right.start = t;
    right.duration -= cut;
    if !right.reverse && right.frame_hold.is_none() {
        right.source_in += Tick((cut.0 as f64 * right.speed.abs()).round() as i64);
    } else if right.reverse {
        // reversed: the left piece now shows the later media; keep content continuous
        let left_ref = &mut track.items[idx];
        let consumed = Tick((cut.0 as f64 * left_ref.speed.abs()).round() as i64);
        let total_src = Tick(((cut + right.duration).0 as f64 * left_ref.speed.abs()).round() as i64);
        right.source_in = left_ref.source_in;
        left_ref.source_in += total_src - consumed;
    }
    if let Some(l) = right.link {
        let nl = *links.entry(l).or_insert_with(|| ctx.alloc());
        right.link = Some(nl);
    }
    // transitions: those after the cut that referenced the left piece now reference the right one;
    // a transition spanning the cut on this clip's interior is removed.
    let old_id = track.items[idx].id;
    track
        .transitions
        .retain(|tr| !(tr.start < t && t < tr.end() && (tr.from == Some(old_id) || tr.to == Some(old_id)) && !(tr.from.is_some() && tr.to.is_some())));
    for tr in &mut track.transitions {
        if tr.start >= t && tr.from == Some(old_id) {
            tr.from = Some(new_id);
        }
    }
    track.items.insert(idx + 1, right);
    Some(new_id)
}

/// Remove all material in `range` on a track (splitting items at the boundaries).
pub fn clear_track_range(track: &mut Track, range: TimeRange, ctx: &mut EditCtx, links: &mut HashMap<u64, u64>) -> Vec<ClipId> {
    clear_track_range_with_lineage(track, range, ctx, links).0
}

fn clear_track_range_with_lineage(
    track: &mut Track,
    range: TimeRange,
    ctx: &mut EditCtx,
    links: &mut HashMap<u64, u64>,
) -> (Vec<ClipId>, Vec<(ClipId, ClipId)>) {
    if range.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let mut lineage = Vec::new();
    for boundary in [range.start, range.end()] {
        if let Some(parent) = track.items.iter().find(|clip| clip.start < boundary && boundary < clip.end()).map(|clip| clip.id)
            && let Some(child) = split_track_at(track, boundary, ctx, links)
        {
            // The second boundary may split a first-boundary fragment that will be removed.
            let original = lineage.iter().find(|(_, right)| *right == parent).map(|(root, _)| *root).unwrap_or(parent);
            lineage.push((original, child));
        }
    }
    let mut removed = Vec::new();
    track.items.retain(|i| {
        let inside = i.start >= range.start && i.end() <= range.end();
        if inside {
            removed.push(i.id);
        }
        !inside
    });
    remove_orphan_transitions(track);
    lineage.retain(|(_, child)| track.items.iter().any(|clip| clip.id == *child));
    (removed, lineage)
}

/// Shift every item starting at or after `at` by `delta`.
pub fn shift_track_from(track: &mut Track, at: Tick, delta: Tick) {
    for i in &mut track.items {
        if i.start >= at {
            i.start += delta;
        }
    }
    for tr in &mut track.transitions {
        if tr.start >= at || (tr.end() > at && tr.from.is_none()) {
            tr.start += delta;
        }
    }
    track.sort();
}

/// Open a gap of `dur` at `at` (splitting an item that spans `at`).
pub fn insert_track_gap(track: &mut Track, at: Tick, dur: Tick, ctx: &mut EditCtx, links: &mut HashMap<u64, u64>) {
    split_track_at(track, at, ctx, links);
    shift_track_from(track, at, dur);
}

/// Whether `range` holds no items on a track.
pub fn track_range_empty(track: &Track, range: TimeRange) -> bool {
    !track.items.iter().any(|i| i.range().overlaps(&range))
}

/// How far the material starting at or after `from` on a track can ripple left: the gap between it
/// and the end of the material that stays put (unbounded when nothing would move).
fn room_before(track: &Track, from: Tick) -> Tick {
    let Some(next) = track.items.iter().filter(|i| i.start >= from).map(|i| i.start).min() else { return Tick::MAX };
    let stays = track.items.iter().filter(|i| i.start < from).map(|i| i.end()).max().unwrap_or(Tick::ZERO);
    (next - stays).max(Tick::ZERO)
}

/// TRM-041: limit a ripple-left `delta` (In: positive, Out: negative) so sync-locked tracks without
/// the trimmed clip are not overwritten; a conflict with no room at all is still refused.
fn limit_to_sync_room(delta: Tick, edge: Edge, room: Option<Tick>) -> Result<Tick> {
    let shift = if edge == Edge::In { -delta } else { delta };
    let Some(room) = room.filter(|r| shift < Tick::ZERO && -shift > *r) else { return Ok(delta) };
    if room <= Tick::ZERO {
        return Err(EditError::SyncLockConflict);
    }
    Ok(if edge == Edge::In { room } else { -room })
}

/// Drop transitions whose clips no longer exist or are no longer adjacent to them.
pub fn remove_orphan_transitions(track: &mut Track) {
    let ids: HashMap<ClipId, (Tick, Tick)> = track.items.iter().map(|i| (i.id, (i.start, i.end()))).collect();
    track.transitions.retain(|tr| {
        let from_ok = tr.from.is_none_or(|f| ids.contains_key(&f));
        let to_ok = tr.to.is_none_or(|t| ids.contains_key(&t));
        from_ok && to_ok && (tr.from.is_some() || tr.to.is_some())
    });
}

/// Where a transition sits: the incoming clip's start, or the outgoing clip's end for a fade to nothing.
pub fn transition_anchor(track: &Track, tr: &Transition) -> Option<Tick> {
    match (tr.from, tr.to) {
        (_, Some(to)) => track.item(to).map(|i| i.start),
        (Some(from), None) => track.item(from).map(|i| i.end()),
        (None, None) => None,
    }
}

/// Keep transitions on their edit points after an edit moved cuts (ripple trim, roll, slide, ripple
/// speed change): each transition shifts by as much as its anchor clip edge moved.
fn transitions_follow_cuts(before: &Sequence, after: &mut Sequence) {
    for track in after.all_tracks_mut() {
        let Some(old) = before.track(track.id) else { continue };
        let shifts: Vec<Tick> = track
            .transitions
            .iter()
            .map(|tr| match (transition_anchor(old, tr), transition_anchor(track, tr)) {
                (Some(a), Some(b)) => b - a,
                _ => Tick::ZERO,
            })
            .collect();
        for (tr, d) in track.transitions.iter_mut().zip(shifts) {
            tr.start += d;
        }
    }
}

fn place(track: &mut Track, item: TrackItem) {
    let idx = track.items.partition_point(|i| i.start <= item.start);
    track.items.insert(idx, item);
}

// ---------------------------------------------------------------------------------------------
// Sequence edits
// ---------------------------------------------------------------------------------------------

fn track_mut(seq: &mut Sequence, id: TrackId) -> Result<&mut Track> {
    seq.track_mut(id).ok_or(EditError::NoTrack(id))
}

/// Overwrite edits: each item replaces material on its track.
pub fn overwrite(seq: &mut Sequence, placements: Vec<(TrackId, TrackItem)>, ctx: &mut EditCtx) -> Result<Vec<ClipId>> {
    overwrite_with_lineage(seq, placements, ctx).map(|result| result.0)
}

/// Overwrite with exact surviving split descendants for native ownership receipts.
pub fn overwrite_with_lineage(seq: &mut Sequence, placements: Vec<(TrackId, TrackItem)>, ctx: &mut EditCtx) -> Result<(Vec<ClipId>, Vec<(ClipId, ClipId)>)> {
    let mut links = HashMap::new();
    let mut ids = Vec::new();
    let mut lineage = Vec::new();
    for (tid, _) in &placements {
        if track_mut(seq, *tid)?.locked {
            return Err(EditError::Locked);
        }
    }
    for (tid, item) in placements {
        let t = track_mut(seq, tid)?;
        for (parent, child) in clear_track_range_with_lineage(t, item.range(), ctx, &mut links).1 {
            let root = lineage.iter().find(|(_, fragment)| *fragment == parent).map(|(root, _)| *root).unwrap_or(parent);
            lineage.push((root, child));
        }
        ids.push(item.id);
        place(t, item);
    }
    lineage.retain(|(_, child)| seq.find_item(*child).is_some());
    seq.inherit_stack_fragments(&lineage);
    Ok((ids, lineage))
}

/// Insert edits: open a gap on target tracks and all sync-locked unlocked tracks, then place.
pub fn insert(seq: &mut Sequence, placements: Vec<(TrackId, TrackItem)>, ctx: &mut EditCtx) -> Result<Vec<ClipId>> {
    insert_with_lineage(seq, placements, ctx).map(|result| result.0)
}

/// Insert with exact split descendants, including sync-locked tracks.
pub fn insert_with_lineage(seq: &mut Sequence, placements: Vec<(TrackId, TrackItem)>, ctx: &mut EditCtx) -> Result<(Vec<ClipId>, Vec<(ClipId, ClipId)>)> {
    if placements.is_empty() {
        return Err(EditError::Nothing);
    }
    for (tid, _) in &placements {
        if track_mut(seq, *tid)?.locked {
            return Err(EditError::Locked);
        }
    }
    let at = placements.iter().map(|p| p.1.start).min().unwrap_or_default();
    let dur = placements.iter().map(|p| p.1.end()).max().unwrap_or_default() - at;
    insert_span_with_lineage(seq, placements, TimeRange::new(at, dur), ctx)
}

/// Insert that opens exactly `span` on the target (and sync-locked) tracks, whatever part of it
/// `placements` cover (e.g. a sequence's clips inserted individually, with gaps of their own).
pub fn insert_span_with_lineage(
    seq: &mut Sequence,
    placements: Vec<(TrackId, TrackItem)>,
    span: TimeRange,
    ctx: &mut EditCtx,
) -> Result<(Vec<ClipId>, Vec<(ClipId, ClipId)>)> {
    if placements.is_empty() {
        return Err(EditError::Nothing);
    }
    for (tid, _) in &placements {
        if track_mut(seq, *tid)?.locked {
            return Err(EditError::Locked);
        }
    }
    let (at, dur) = (span.start, span.duration);
    let targets: Vec<TrackId> = placements.iter().map(|p| p.0).collect();
    let mut links = HashMap::new();
    let mut lineage = Vec::new();
    for t in seq.all_tracks_mut() {
        if !t.locked && (targets.contains(&t.id) || t.sync_lock) {
            let parent = t.items.iter().find(|item| item.start < at && at < item.end()).map(|item| item.id);
            if let Some(child) = split_track_at(t, at, ctx, &mut links)
                && let Some(parent) = parent
            {
                lineage.push((parent, child));
            }
            shift_track_from(t, at, dur);
        }
    }
    for ct in seq.caption_tracks.iter_mut().filter(|c| !c.locked && c.sync_lock) {
        captions::insert_gap(ct, at, dur, ctx);
    }
    let mut ids = Vec::new();
    for (tid, item) in placements {
        let t = track_mut(seq, tid)?;
        ids.push(item.id);
        place(t, item);
    }
    seq.inherit_stack_fragments(&lineage);
    Ok((ids, lineage))
}

/// Add Edit (razor) at `t` on the given tracks (all unlocked tracks when empty). Returns new ids.
pub fn razor(seq: &mut Sequence, tracks: &[TrackId], t: Tick, ctx: &mut EditCtx) -> Vec<ClipId> {
    let mut links = HashMap::new();
    let mut out = Vec::new();
    let mut lineage = Vec::new();
    for tr in seq.all_tracks_mut() {
        if tr.locked || (!tracks.is_empty() && !tracks.contains(&tr.id)) {
            continue;
        }
        let parent = tr.item_at(t).map(|item| item.id);
        if let Some(id) = split_track_at(tr, t, ctx, &mut links) {
            out.push(id);
            if let Some(parent) = parent {
                lineage.push((parent, id));
            }
        }
    }
    seq.inherit_stack_fragments(&lineage);
    out
}

/// Razor only the given items (and their linked partners if listed) at `t`.
pub fn razor_items(seq: &mut Sequence, items: &[ClipId], t: Tick, ctx: &mut EditCtx) -> Vec<ClipId> {
    let tracks: Vec<TrackId> = items.iter().filter_map(|c| seq.find_item(*c).map(|(tid, _)| tid)).collect();
    let mut links = HashMap::new();
    let mut out = Vec::new();
    let mut lineage = Vec::new();
    for tr in seq.all_tracks_mut() {
        if tr.locked || !tracks.contains(&tr.id) {
            continue;
        }
        // Only split if the item at t is one of ours.
        if let Some(parent) = tr.item_at(t).filter(|item| items.contains(&item.id)).map(|item| item.id)
            && let Some(id) = split_track_at(tr, t, ctx, &mut links)
        {
            out.push(id);
            lineage.push((parent, id));
        }
    }
    seq.inherit_stack_fragments(&lineage);
    out
}

/// Lift: remove `range` on tracks, leaving a gap.
pub fn lift(seq: &mut Sequence, tracks: &[TrackId], range: TimeRange, ctx: &mut EditCtx) -> Vec<ClipId> {
    lift_with_lineage(seq, tracks, range, ctx).0
}

/// Lift with exact original-clip to surviving-fragment IDs.
pub fn lift_with_lineage(seq: &mut Sequence, tracks: &[TrackId], range: TimeRange, ctx: &mut EditCtx) -> (Vec<ClipId>, Vec<(ClipId, ClipId)>) {
    let mut links = HashMap::new();
    let mut removed = Vec::new();
    let mut lineage = Vec::new();
    for tr in seq.all_tracks_mut() {
        if !tr.locked && tracks.contains(&tr.id) {
            let (cleared, fragments) = clear_track_range_with_lineage(tr, range, ctx, &mut links);
            removed.extend(cleared);
            lineage.extend(fragments);
        }
    }
    seq.inherit_stack_fragments(&lineage);
    (removed, lineage)
}

/// Extract: remove `range` on targeted and sync-locked tracks and close the gap.
pub fn extract(seq: &mut Sequence, tracks: &[TrackId], range: TimeRange, ctx: &mut EditCtx) -> Vec<ClipId> {
    extract_with_lineage(seq, tracks, range, ctx).0
}

/// Extract with exact original-clip to surviving-fragment IDs captured before ripple.
pub fn extract_with_lineage(seq: &mut Sequence, tracks: &[TrackId], range: TimeRange, ctx: &mut EditCtx) -> (Vec<ClipId>, Vec<(ClipId, ClipId)>) {
    let mut lineage = Vec::new();
    let mut links = HashMap::new();
    let mut removed = Vec::new();
    for tr in seq.all_tracks_mut() {
        if tr.locked || !(tracks.contains(&tr.id) || tr.sync_lock) {
            continue;
        }
        let (cleared, fragments) = clear_track_range_with_lineage(tr, range, ctx, &mut links);
        removed.extend(cleared);
        lineage.extend(fragments);
        shift_track_from(tr, range.end(), -range.duration);
    }
    for ct in seq.caption_tracks.iter_mut().filter(|c| !c.locked && c.sync_lock) {
        captions::extract_range(ct, range);
    }
    seq.inherit_stack_fragments(&lineage);
    (removed, lineage)
}

/// Delete track items (leaving gaps).
pub fn delete_items(seq: &mut Sequence, items: &[ClipId]) -> usize {
    let mut n = 0;
    for tr in seq.all_tracks_mut() {
        if tr.locked {
            continue;
        }
        let before = tr.items.len();
        tr.items.retain(|i| !items.contains(&i.id));
        n += before - tr.items.len();
        remove_orphan_transitions(tr);
    }
    n
}

/// Ripple delete track items: remove them and close the resulting gaps.
pub fn ripple_delete_items(seq: &mut Sequence, items: &[ClipId]) -> Result<()> {
    // Collect per-track ranges to close (merged), processed right-to-left.
    let mut ranges: Vec<(TrackId, TimeRange)> = Vec::new();
    for c in items {
        let (tid, it) = seq.find_item(*c).ok_or(EditError::NoItem(*c))?;
        if seq.track(tid).is_some_and(|track| track.locked) {
            continue;
        }
        ranges.push((tid, it.range()));
    }
    // Linked and overlapping selections remove their shared timeline range once.
    let spans = transcript::merge_ranges(ranges.iter().map(|r| r.1).collect());
    let mut work = seq.clone();
    delete_items(&mut work, items);
    let affected: Vec<TrackId> = ranges.iter().map(|r| r.0).collect();
    for span in spans.iter().rev() {
        // the gap actually closable: from span.start to the next material on affected tracks
        for tr in work.all_tracks_mut() {
            if tr.locked {
                continue;
            }
            let on_affected = affected.contains(&tr.id);
            if !on_affected && !tr.sync_lock {
                continue;
            }
            if !on_affected && !track_range_empty(tr, *span) {
                return Err(EditError::SyncLockConflict);
            }
            shift_track_from(tr, span.end(), -span.duration);
        }
        for captions in work.caption_tracks.iter_mut().filter(|track| !track.locked && track.sync_lock) {
            captions::extract_range(captions, *span);
        }
    }
    *seq = work;
    Ok(())
}

/// Close the gap containing `t` on a track (Ripple Delete on a gap).
pub fn close_gap(seq: &mut Sequence, track: TrackId, t: Tick) -> Result<()> {
    let tr = seq.track(track).ok_or(EditError::NoTrack(track))?;
    if tr.locked {
        return Err(EditError::Locked);
    }
    if tr.item_at(t).is_some() {
        return Err(EditError::Nothing);
    }
    let prev_end = tr.items.iter().filter(|i| i.end() <= t).map(|i| i.end()).max().unwrap_or(Tick::ZERO);
    let next_start = tr.items.iter().filter(|i| i.start > t).map(|i| i.start).min().ok_or(EditError::Nothing)?;
    let gap = TimeRange::from_bounds(prev_end, next_start);
    let mut work = seq.clone();
    for tr in work.all_tracks_mut() {
        if tr.locked {
            continue;
        }
        if tr.id != track {
            if !tr.sync_lock {
                continue;
            }
            if !track_range_empty(tr, gap) {
                return Err(EditError::SyncLockConflict);
            }
        }
        shift_track_from(tr, gap.end(), -gap.duration);
    }
    for track in work.caption_tracks.iter_mut().filter(|track| !track.locked && track.sync_lock) {
        captions::extract_range(track, gap);
    }
    *seq = work;
    Ok(())
}

/// Move items by (track, time) offsets with overwrite (default drag) or insert (Cmd-drag) semantics.
/// `moves`: (item, destination track, new start).
pub fn move_items(seq: &mut Sequence, moves: &[(ClipId, TrackId, Tick)], insert_mode: bool, ctx: &mut EditCtx) -> Result<()> {
    move_items_with_lineage(seq, moves, insert_mode, ctx).map(|_| ())
}

/// Move placements while returning split descendants created at the destination.
pub fn move_items_with_lineage(seq: &mut Sequence, moves: &[(ClipId, TrackId, Tick)], insert_mode: bool, ctx: &mut EditCtx) -> Result<Vec<(ClipId, ClipId)>> {
    let mut work = seq.clone();
    let mut placed = Vec::new();
    for (c, dest, start) in moves {
        let (source, it) = work.find_item(*c).ok_or(EditError::NoItem(*c))?;
        if work.track(source).is_some_and(|track| track.locked) {
            return Err(EditError::Locked);
        }
        let mut it = it.clone();
        if work.track(*dest).ok_or(EditError::NoTrack(*dest))?.locked {
            return Err(EditError::Locked);
        }
        it.start = (*start).max(Tick::ZERO);
        placed.push((*dest, it));
    }
    // carry transitions with moved clips? The reference editor drops transitions whose partner is not moved.
    delete_items(&mut work, &moves.iter().map(|m| m.0).collect::<Vec<_>>());
    let (_, lineage) = if insert_mode { insert_with_lineage(&mut work, placed, ctx)? } else { overwrite_with_lineage(&mut work, placed, ctx)? };
    *seq = work;
    Ok(lineage)
}

/// Rearrange (Cmd+Option drag): pull the clips out, closing the gaps they leave, then insert them
/// at the drop point. `moves` times are where the clips were dropped in the sequence as it was
/// before the drag; a drop after the clips' old place lands on the same material.
pub fn rearrange_items_with_lineage(seq: &mut Sequence, moves: &[(ClipId, TrackId, Tick)], ctx: &mut EditCtx) -> Result<Vec<(ClipId, ClipId)>> {
    let mut work = seq.clone();
    let mut placed = Vec::new();
    let mut holes = Vec::new();
    for (c, dest, start) in moves {
        let (source, it) = work.find_item(*c).ok_or(EditError::NoItem(*c))?;
        if work.track(source).is_some_and(|track| track.locked) || work.track(*dest).ok_or(EditError::NoTrack(*dest))?.locked {
            return Err(EditError::Locked);
        }
        holes.push(it.range());
        let mut it = it.clone();
        it.start = (*start).max(Tick::ZERO);
        placed.push((*dest, it));
    }
    if placed.is_empty() {
        return Err(EditError::Nothing);
    }
    // ponytail: only the tracks the clips leave and land on shift (sync lock off for this edit);
    // The reference editor's sync-lock rule for rearrange is unverified
    let locks: Vec<bool> = work.all_tracks().map(|t| t.sync_lock).chain(work.caption_tracks.iter().map(|c| c.sync_lock)).collect();
    work.all_tracks_mut().for_each(|t| t.sync_lock = false);
    work.caption_tracks.iter_mut().for_each(|c| c.sync_lock = false);
    ripple_delete_items(&mut work, &moves.iter().map(|m| m.0).collect::<Vec<_>>())?;
    // the drop point, in the sequence after the gaps closed (the group keeps its spacing)
    let t0 = placed.iter().map(|p| p.1.start).min().unwrap_or_default();
    let shift = transcript::merge_ranges(holes).iter().map(|h| (t0 - h.start).clamp(Tick::ZERO, h.duration)).fold(Tick::ZERO, |a, d| a + d);
    for (_, it) in &mut placed {
        it.start -= shift;
    }
    let (_, lineage) = insert_with_lineage(&mut work, placed, ctx)?;
    for (t, l) in work.all_tracks_mut().zip(&locks) {
        t.sync_lock = *l;
    }
    let n = locks.len() - work.caption_tracks.len();
    for (c, l) in work.caption_tracks.iter_mut().zip(&locks[n..]) {
        c.sync_lock = *l;
    }
    *seq = work;
    Ok(lineage)
}

fn media_len(ctx: &EditCtx, item: &TrackItem) -> Option<Tick> {
    if item.frame_hold.is_some() {
        return None;
    }
    (ctx.media_duration)(item.item)
}

/// Media available before a clip's source In (its head handle, media ticks).
fn head(ctx: &EditCtx, item: &TrackItem) -> Tick {
    if item.frame_hold.is_some() {
        return item.source_in;
    }
    (item.source_in - (ctx.media_start)(item.item)).max(Tick::ZERO)
}

fn src_of(dur: Tick, speed: f64) -> Tick {
    Tick((dur.0 as f64 * speed.abs()).round() as i64)
}

/// Neighbours on the same track: (previous end, next start).
fn neighbours(track: &Track, id: ClipId) -> (Tick, Tick) {
    let idx = track.items.iter().position(|i| i.id == id).unwrap_or(0);
    let prev_end = if idx > 0 { track.items[idx - 1].end() } else { Tick::ZERO };
    let next_start = track.items.get(idx + 1).map(|i| i.start).unwrap_or(Tick::MAX);
    (prev_end, next_start)
}

/// Timeline duration available when extending an edge, accounting for reversed source playback.
fn edge_extension(ctx: &EditCtx, item: &TrackItem, edge: Edge) -> Tick {
    let speed = item.speed.abs().max(1e-9);
    // Frame holds retain their existing repeated-frame edge limits.
    let uses_head = if item.frame_hold.is_some() { edge == Edge::In } else { (edge == Edge::In) != item.reverse };
    if uses_head {
        Tick((head(ctx, item).0 as f64 / speed).floor() as i64)
    } else {
        media_len(ctx, item).map(|end| Tick(((end - item.source_out()).0 as f64 / speed).floor() as i64)).unwrap_or(Tick::MAX)
    }
}

/// Compute the clamped delta a trim may apply (for UI feedback while dragging).
pub fn clamp_trim(seq: &Sequence, clip: ClipId, edge: Edge, mode: TrimMode, delta: Tick, ctx: &EditCtx) -> Result<Tick> {
    let (tid, it) = seq.find_item(clip).ok_or(EditError::NoItem(clip))?;
    let tr = seq.track(tid).ok_or(EditError::NoTrack(tid))?;
    if tr.locked {
        return Err(EditError::Locked);
    }
    let (prev_end, next_start) = neighbours(tr, clip);
    let mut d = delta;
    match edge {
        Edge::In => {
            // Extending needs the playback edge's source handle; shortening needs min duration.
            let max_ext = edge_extension(ctx, it, Edge::In);
            let lo = if mode == TrimMode::Regular { (-(it.start - prev_end)).max(-max_ext) } else { -max_ext };
            let hi = it.duration - ctx.min_duration;
            d = d.clamp(if it.frame_hold.is_some() { Tick::MIN } else { lo }, hi);
        }
        Edge::Out => {
            let lo = -(it.duration - ctx.min_duration);
            let mut hi = if mode == TrimMode::Regular { next_start - it.end() } else { Tick::MAX };
            hi = hi.min(edge_extension(ctx, it, Edge::Out));
            d = d.clamp(lo, hi.max(lo));
        }
    }
    Ok(d)
}

/// Apply the same inserted or removed time to unlocked, sync-locked caption tracks.
fn ripple_captions(seq: &mut Sequence, at: Tick, shift: Tick, ctx: &mut EditCtx) {
    for track in seq.caption_tracks.iter_mut().filter(|track| !track.locked && track.sync_lock) {
        if shift > Tick::ZERO {
            captions::insert_gap(track, at, shift, ctx);
        } else if shift < Tick::ZERO {
            captions::extract_range(track, TimeRange::new(at + shift, -shift));
        }
    }
}

/// Trim one edge of an item (Selection-tool edge drag = Regular; Ripple tool = Ripple).
/// Linked partners should be trimmed by the caller with the same delta.
pub fn trim(seq: &mut Sequence, clip: ClipId, edge: Edge, mode: TrimMode, delta: Tick, ctx: &mut EditCtx) -> Result<Tick> {
    let mut d = clamp_trim(seq, clip, edge, mode, delta, ctx)?;
    if d == Tick::ZERO {
        return Ok(d);
    }
    let (tid, it) = seq.find_item(clip).ok_or(EditError::NoItem(clip))?;
    if mode == TrimMode::Ripple {
        let from = if edge == Edge::In { it.start + Tick(1) } else { it.end() };
        let room = seq.all_tracks().filter(|tr| !tr.locked && tr.sync_lock && tr.id != tid).map(|tr| room_before(tr, from)).min();
        d = limit_to_sync_room(d, edge, room)?;
    }
    let old_end = it.end();
    let old_start = it.start;
    let speed = it.speed.abs();
    let mut work = seq.clone();
    {
        let (_, it) = work.find_item_mut(clip).ok_or(EditError::NoItem(clip))?;
        match edge {
            Edge::In => {
                it.remap_carry = it.remap_carry_after_head(d);
                if !it.reverse && it.frame_hold.is_none() {
                    it.source_in += src_of(d, speed);
                }
                it.duration -= d;
                if mode == TrimMode::Regular {
                    it.start += d;
                }
            }
            Edge::Out => {
                if it.reverse {
                    it.source_in -= src_of(d, speed);
                }
                it.duration += d;
            }
        }
    }
    if mode == TrimMode::Ripple {
        let (at, shift) = match edge {
            Edge::In => (old_start + Tick(1), -d),
            Edge::Out => (old_end, d),
        };
        for tr in work.all_tracks_mut() {
            if tr.locked {
                continue;
            }
            if tr.id == tid || tr.sync_lock {
                if tr.id != tid && shift < Tick::ZERO && room_before(tr, at) < -shift {
                    return Err(EditError::SyncLockConflict);
                }
                for i in &mut tr.items {
                    if i.id != clip && i.start >= at {
                        i.start += shift;
                    }
                }
                tr.sort();
            }
        }
        transitions_follow_cuts(seq, &mut work);
        let caption_at = match edge {
            Edge::In if d > Tick::ZERO => old_start + d,
            Edge::In => old_start,
            Edge::Out => old_end,
        };
        ripple_captions(&mut work, caption_at, shift, ctx);
    }
    work.check().map_err(EditError::Other)?;
    *seq = work;
    Ok(d)
}

/// Ripple-trim one edge of a group of linked items (e.g. a clip and its audio partners) as a single
/// edit: every member's edge moves by the same delta, later material on the members' tracks and on
/// sync-locked tracks shifts by the change. Only tracks without a group member can block the edit
/// (a sync-locked track whose material would be overwritten).
pub fn ripple_trim_group(seq: &mut Sequence, clips: &[ClipId], edge: Edge, delta: Tick, ctx: &mut EditCtx) -> Result<Tick> {
    ripple_trim_group_following(seq, clips, edge, delta, ctx, |_| true)
}

/// [`ripple_trim_group`] where a sync-locked track without a group member shifts only if
/// `follows(track)`: an asymmetric trim (ripple Out on one track, ripple In on another) runs one
/// group per side and lets each track shift once.
pub fn ripple_trim_group_following(
    seq: &mut Sequence,
    clips: &[ClipId],
    edge: Edge,
    delta: Tick,
    ctx: &mut EditCtx,
    follows: impl Fn(TrackId) -> bool,
) -> Result<Tick> {
    let Some(&first) = clips.first() else { return Ok(Tick::ZERO) };
    let mut d = delta;
    for c in clips {
        let x = clamp_trim(seq, *c, edge, TrimMode::Ripple, d, ctx)?;
        if x.abs() < d.abs() {
            d = x;
        }
    }
    if d == Tick::ZERO {
        return Ok(d);
    }
    let (first_track, first_item) = seq.find_item(first).ok_or(EditError::NoItem(first))?;
    {
        let from = if edge == Edge::In { first_item.start + Tick(1) } else { first_item.end() };
        let members: Vec<TrackId> = clips.iter().filter_map(|c| seq.find_item(*c).map(|(t, _)| t)).collect();
        let room = seq
            .all_tracks()
            .filter(|tr| !tr.locked && tr.sync_lock && follows(tr.id) && !members.contains(&tr.id) && tr.id != first_track)
            .map(|tr| room_before(tr, from))
            .min();
        d = limit_to_sync_room(d, edge, room)?;
    }
    let caption_at = match edge {
        Edge::In if d > Tick::ZERO => first_item.start + d,
        Edge::In => first_item.start,
        Edge::Out => first_item.end(),
    };
    let mut work = seq.clone();
    // track → shift origin for the members on it
    let mut origins: Vec<(TrackId, Tick)> = Vec::new();
    for c in clips {
        let (tid, it) = work.find_item_mut(*c).ok_or(EditError::NoItem(*c))?;
        let speed = it.speed.abs();
        let from = match edge {
            Edge::In => it.start + Tick(1),
            Edge::Out => it.end(),
        };
        match edge {
            Edge::In => {
                it.remap_carry = it.remap_carry_after_head(d);
                if !it.reverse && it.frame_hold.is_none() {
                    it.source_in += src_of(d, speed);
                }
                it.duration -= d;
            }
            Edge::Out => {
                if it.reverse {
                    it.source_in -= src_of(d, speed);
                }
                it.duration += d;
            }
        }
        if !origins.iter().any(|(t, _)| *t == tid) {
            origins.push((tid, from));
        }
    }
    let main_from = {
        let (tid, _) = seq.find_item(first).ok_or(EditError::NoItem(first))?;
        origins.iter().find(|(t, _)| *t == tid).map(|o| o.1).unwrap_or_default()
    };
    let shift = if edge == Edge::In { -d } else { d };
    for tr in work.all_tracks_mut() {
        if tr.locked {
            continue;
        }
        let member = origins.iter().find(|(t, _)| *t == tr.id).map(|o| o.1);
        if member.is_none() && !(tr.sync_lock && follows(tr.id)) {
            continue;
        }
        let from = member.unwrap_or(main_from);
        if member.is_none() && shift < Tick::ZERO && room_before(tr, from) < -shift {
            return Err(EditError::SyncLockConflict);
        }
        for i in &mut tr.items {
            if !clips.contains(&i.id) && i.start >= from {
                i.start += shift;
            }
        }
        tr.sort();
    }
    transitions_follow_cuts(seq, &mut work);
    ripple_captions(&mut work, caption_at, shift, ctx);
    work.check().map_err(EditError::Other)?;
    *seq = work;
    Ok(d)
}

/// The clips on unlocked tracks whose `edge` sits where `clip`'s does: the whole cut (`clip` first), e.g. a speaker's
/// picture, its sound and the B-roll over it when they were cut at the same frame without being linked.
pub fn clips_at_cut(seq: &Sequence, clip: ClipId, edge: Edge) -> Result<Vec<ClipId>> {
    let (_, it) = seq.find_item(clip).ok_or(EditError::NoItem(clip))?;
    let at = if edge == Edge::In { it.start } else { it.end() };
    let mut out = vec![clip];
    for tr in seq.all_tracks().filter(|t| !t.locked) {
        for i in tr.items.iter().filter(|i| i.id != clip) {
            if (edge == Edge::In && i.start == at) || (edge == Edge::Out && i.end() == at) {
                out.push(i.id);
            }
        }
    }
    Ok(out)
}

/// Ripple-trim a whole cut (`clip`'s edge and every clip at the same cut, [`clips_at_cut`]) and keep every
/// sync-locked track in sync. Lengthening (Out later, In earlier) is one ripple group: the members grow together and
/// everything after them moves on and every sync-locked track. Shortening is an Extract of the trimmed span on the
/// members' tracks and every sync-locked track, so material spanning the cut there (a spacer, a sound effect) is
/// shortened with it instead of refusing the edit. Returns the applied delta.
pub fn ripple_trim_cut(seq: &mut Sequence, clip: ClipId, edge: Edge, delta: Tick, ctx: &mut EditCtx) -> Result<Tick> {
    let members = clips_at_cut(seq, clip, edge)?;
    let grows = (edge == Edge::Out && delta > Tick::ZERO) || (edge == Edge::In && delta < Tick::ZERO);
    if grows {
        return ripple_trim_group(seq, &members, edge, delta, ctx);
    }
    let mut d = delta;
    for c in &members {
        let x = clamp_trim(seq, *c, edge, TrimMode::Ripple, d, ctx)?;
        if x.abs() < d.abs() {
            d = x;
        }
    }
    if d == Tick::ZERO {
        return Ok(d);
    }
    let (_, it) = seq.find_item(clip).ok_or(EditError::NoItem(clip))?;
    let range = match edge {
        Edge::Out => TimeRange::from_bounds(it.end() + d, it.end()),
        Edge::In => TimeRange::from_bounds(it.start, it.start + d),
    };
    let tracks: Vec<TrackId> = members.iter().filter_map(|c| seq.find_item(*c).map(|(t, _)| t)).collect();
    let mut work = seq.clone();
    extract_with_lineage(&mut work, &tracks, range, ctx);
    work.check().map_err(EditError::Other)?;
    *seq = work;
    Ok(d)
}

/// Rolling edit between two adjacent items on one track: moves the cut by `delta`.
pub fn roll(seq: &mut Sequence, left: ClipId, right: ClipId, delta: Tick, ctx: &mut EditCtx) -> Result<Tick> {
    let (left_track, l) = seq.find_item(left).ok_or(EditError::NoItem(left))?;
    let (right_track, r) = seq.find_item(right).ok_or(EditError::NoItem(right))?;
    if [left_track, right_track].iter().any(|track| seq.track(*track).is_some_and(|track| track.locked)) {
        return Err(EditError::Locked);
    }
    if l.end() != r.start {
        return Err(EditError::Other("items are not adjacent".into()));
    }
    let mut d = delta;
    // left out-point limits
    d = d.max(-(l.duration - ctx.min_duration)).min(r.duration - ctx.min_duration);
    d = d.min(edge_extension(ctx, l, Edge::Out));
    d = d.max(-edge_extension(ctx, r, Edge::In));
    if d == Tick::ZERO {
        return Ok(d);
    }
    let (ls, rs) = (l.speed.abs(), r.speed.abs());
    let before = seq.clone();
    {
        let (_, l) = seq.find_item_mut(left).ok_or(EditError::NoItem(left))?;
        l.duration += d;
        if l.reverse && l.frame_hold.is_none() {
            l.source_in -= src_of(d, ls);
        }
    }
    {
        let (_, r) = seq.find_item_mut(right).ok_or(EditError::NoItem(right))?;
        r.remap_carry = r.remap_carry_after_head(d);
        r.start += d;
        r.duration -= d;
        if !r.reverse || r.frame_hold.is_some() {
            r.source_in += src_of(d, rs);
        }
    }
    transitions_follow_cuts(&before, seq);
    Ok(d)
}

/// Slip: change which part of the media an item shows without moving it.
pub fn slip(seq: &mut Sequence, clip: ClipId, delta_media: Tick, ctx: &mut EditCtx) -> Result<Tick> {
    let (track, it) = seq.find_item(clip).ok_or(EditError::NoItem(clip))?;
    if seq.track(track).is_some_and(|track| track.locked) {
        return Err(EditError::Locked);
    }
    let used = src_of(it.duration, it.speed);
    let max_in = media_len(ctx, it).map(|m| m - used).unwrap_or(Tick::MAX);
    let lo = if it.frame_hold.is_some() { Tick::ZERO } else { (ctx.media_start)(it.item) };
    let new_in = Tick(it.source_in.0.saturating_add(delta_media.0)).clamp(lo, max_in.max(lo));
    let d = new_in - it.source_in;
    let (_, it) = seq.find_item_mut(clip).ok_or(EditError::NoItem(clip))?;
    it.source_in = new_in;
    Ok(d)
}

/// Slide: move an item between its neighbours, trimming them to keep the gapless span.
pub fn slide(seq: &mut Sequence, clip: ClipId, delta: Tick, ctx: &mut EditCtx) -> Result<Tick> {
    let (tid, it) = seq.find_item(clip).ok_or(EditError::NoItem(clip))?;
    let it = it.clone();
    let tr = seq.track(tid).ok_or(EditError::NoTrack(tid))?;
    if tr.locked {
        return Err(EditError::Locked);
    }
    let idx = tr.items.iter().position(|i| i.id == clip).ok_or(EditError::NoItem(clip))?;
    let prev = idx.checked_sub(1).map(|i| tr.items[i].clone()).filter(|p| p.end() == it.start);
    let next = tr.items.get(idx + 1).cloned().filter(|n| n.start == it.end());
    let mut d = delta;
    if let Some(p) = &prev {
        d = d.max(-(p.duration - ctx.min_duration));
        d = d.min(edge_extension(ctx, p, Edge::Out));
    } else {
        d = d.max(-(it.start - neighbours(tr, clip).0));
    }
    if let Some(n) = &next {
        d = d.min(n.duration - ctx.min_duration);
        d = d.max(-edge_extension(ctx, n, Edge::In));
    } else {
        d = d.min(neighbours(tr, clip).1 - it.end());
    }
    if d == Tick::ZERO {
        return Ok(d);
    }
    let before = seq.clone();
    let t = seq.track_mut(tid).ok_or(EditError::NoTrack(tid))?;
    if let Some(p) = prev {
        let pi = t.item_mut(p.id).ok_or(EditError::NoItem(p.id))?;
        pi.duration += d;
        if pi.reverse && pi.frame_hold.is_none() {
            pi.source_in -= src_of(d, pi.speed);
        }
    }
    if let Some(n) = next {
        let ni = t.item_mut(n.id).ok_or(EditError::NoItem(n.id))?;
        ni.remap_carry = ni.remap_carry_after_head(d);
        ni.start += d;
        ni.duration -= d;
        if !ni.reverse || ni.frame_hold.is_some() {
            ni.source_in += src_of(d, n.speed);
        }
    }
    let me = t.item_mut(clip).ok_or(EditError::NoItem(clip))?;
    me.start += d;
    transitions_follow_cuts(&before, seq);
    Ok(d)
}

/// Compute a rate stretch's legal edge movement without changing the clip or its speed.
pub fn clamp_rate_stretch(seq: &Sequence, clip: ClipId, edge: Edge, delta: Tick, ctx: &EditCtx) -> Result<Tick> {
    let (tid, it) = seq.find_item(clip).ok_or(EditError::NoItem(clip))?;
    let tr = seq.track(tid).ok_or(EditError::NoTrack(tid))?;
    if tr.locked {
        return Err(EditError::Locked);
    }
    let (prev_end, next_start) = neighbours(tr, clip);
    Ok(match edge {
        Edge::Out => delta.clamp(-(it.duration - ctx.min_duration), next_start - it.end()),
        Edge::In => delta.clamp(-(it.start - prev_end), it.duration - ctx.min_duration),
    })
}

/// Rate stretch: change an item's duration by dragging an edge, adjusting speed to keep the same media.
pub fn rate_stretch(seq: &mut Sequence, clip: ClipId, edge: Edge, delta: Tick, ctx: &mut EditCtx) -> Result<f64> {
    let d = clamp_rate_stretch(seq, clip, edge, delta, ctx)?;
    let (_, it) = seq.find_item(clip).ok_or(EditError::NoItem(clip))?;
    let src_len = it.source_out() - it.source_in;
    let new_dur = match edge {
        Edge::Out => it.duration + d,
        Edge::In => it.duration - d,
    };
    let speed = src_len.0 as f64 / new_dur.0 as f64;
    let (_, it) = seq.find_item_mut(clip).ok_or(EditError::NoItem(clip))?;
    if edge == Edge::In {
        it.start += d;
    }
    it.duration = new_dur;
    it.speed = speed;
    Ok(speed)
}

/// A new clip length that ends on a frame (a speed change rarely divides into whole frames; an
/// end between frames left a sub-frame gap or a 1-frame sliver at the next cut).
fn on_frames(seq: &Sequence, start: Tick, duration: Tick) -> Tick {
    let rate = seq.settings.frame_rate;
    let end = rate.snap_nearest(start + duration);
    if end > start { end - start } else { duration }
}

/// Ripple selected speed changes once per original boundary, preserving independent intervals.
pub fn set_speed_group(seq: &mut Sequence, clips: &[ClipId], speed: f64, reverse: bool, ctx: &mut EditCtx) -> Result<()> {
    if !speed.is_finite() || speed <= 0.0 {
        return Err(EditError::Other("speed must be finite and positive".into()));
    }
    let mut events: BTreeMap<Tick, (Tick, Vec<(ClipId, TrackId, Tick)>)> = BTreeMap::new();
    let mut seen = HashSet::new();
    for id in clips.iter().copied().filter(|id| seen.insert(*id)) {
        let (track, item) = seq.find_item(id).ok_or(EditError::NoItem(id))?;
        if seq.track(track).is_some_and(|track| track.locked) {
            return Err(EditError::Locked);
        }
        let duration = on_frames(seq, item.start, Tick((src_of(item.duration, item.speed).0 as f64 / speed).round() as i64)).max(ctx.min_duration);
        let end = Tick(item.start.0.checked_add(item.duration.0).ok_or_else(|| EditError::Other("speed ripple exceeds timeline time range".into()))?);
        item.start.0.checked_add(duration.0).ok_or_else(|| EditError::Other("speed ripple exceeds timeline time range".into()))?;
        let delta = Tick(duration.0.checked_sub(item.duration.0).ok_or_else(|| EditError::Other("speed ripple exceeds timeline time range".into()))?);
        let event = events.entry(end).or_insert_with(|| (delta, Vec::new()));
        if event.0 != delta {
            return Err(EditError::Other("Conflicting speed changes at the same boundary; edit clips separately or disable Ripple.".into()));
        }
        event.1.push((id, track, duration));
    }
    let mut previous_removal_end = None;
    for (end, (delta, _)) in &events {
        if *delta >= Tick::ZERO {
            continue;
        }
        let start = Tick(end.0.checked_add(delta.0).ok_or_else(|| EditError::Other("speed ripple exceeds timeline time range".into()))?);
        if previous_removal_end.is_some_and(|previous| start < previous) {
            return Err(EditError::Other("Overlapping ripple speed changes; edit clips separately or disable Ripple.".into()));
        }
        previous_removal_end = Some(*end);
    }
    let mut work = seq.clone();
    for (end, (delta, members)) in events.iter().rev() {
        for (id, _, duration) in members {
            let (_, item) = work.find_item_mut(*id).ok_or(EditError::NoItem(*id))?;
            item.speed = speed;
            item.reverse = reverse;
            item.duration = *duration;
        }
        if *delta == Tick::ZERO {
            continue;
        }
        for track in work.all_tracks_mut() {
            if track.locked || !(track.sync_lock || members.iter().any(|(_, owner, _)| *owner == track.id)) {
                continue;
            }
            for item in &mut track.items {
                if members.iter().any(|(id, _, _)| *id == item.id) {
                    continue;
                }
                if item.start >= *end {
                    let start = item.start.0.checked_add(delta.0).ok_or_else(|| EditError::Other("speed ripple exceeds timeline time range".into()))?;
                    start.checked_add(item.duration.0).ok_or_else(|| EditError::Other("speed ripple exceeds timeline time range".into()))?;
                    item.start = Tick(start);
                } else if *delta < Tick::ZERO && item.end() > *end + *delta {
                    // an item over the removed time [end + delta, end) (a title over the cut) loses
                    // that time like a ripple delete, so the items after it cannot run into it
                    let cut = *end + *delta;
                    let map = |t: Tick| {
                        if t <= cut {
                            t
                        } else if t < *end {
                            cut
                        } else {
                            t + *delta
                        }
                    };
                    let (s0, e0) = (map(item.start), map(item.end()));
                    if e0 - s0 >= ctx.min_duration {
                        if item.start > cut && !item.reverse {
                            item.source_in += src_of(*end - item.start, item.speed);
                        }
                        item.start = s0;
                        item.duration = e0 - s0;
                    }
                }
            }
            track.sort();
        }
        if *delta > Tick::ZERO {
            for track in work.caption_tracks.iter().filter(|track| !track.locked && track.sync_lock) {
                for caption in track.captions.iter().filter(|caption| caption.end() > *end || caption.start >= *end) {
                    caption.end().0.checked_add(delta.0).ok_or_else(|| EditError::Other("speed ripple exceeds caption time range".into()))?;
                }
            }
        }
        ripple_captions(&mut work, *end, *delta, ctx);
    }
    transitions_follow_cuts(seq, &mut work);
    work.check().map_err(|error| EditError::Other(format!("Cannot ripple these speed changes together: {error}; edit clips separately or disable Ripple.")))?;
    *seq = work;
    Ok(())
}

/// Set speed/duration (Clip ▸ Speed/Duration…). `ripple` shifts following material.
pub fn set_speed(seq: &mut Sequence, clip: ClipId, speed: f64, reverse: bool, ripple: bool, ctx: &mut EditCtx) -> Result<()> {
    if ripple {
        return set_speed_group(seq, &[clip], speed, reverse, ctx);
    }
    if speed <= 0.0 {
        return Err(EditError::Other("speed must be positive".into()));
    }
    let (tid, it) = seq.find_item(clip).ok_or(EditError::NoItem(clip))?;
    let src_len = it.source_out() - it.source_in;
    let mut new_dur = on_frames(seq, it.start, Tick((src_len.0 as f64 / speed).round() as i64)).max(ctx.min_duration);
    let tr = seq.track(tid).ok_or(EditError::NoTrack(tid))?;
    if tr.locked {
        return Err(EditError::Locked);
    }
    let (_, next_start) = neighbours(tr, clip);
    new_dur = new_dur.min(next_start - it.start);
    {
        let (_, it) = seq.find_item_mut(clip).ok_or(EditError::NoItem(clip))?;
        it.speed = speed;
        it.reverse = reverse;
        it.duration = new_dur;
    }
    Ok(())
}

/// Add a transition at the cut between `from` and `to` (or at a single clip edge).
pub fn add_transition(seq: &mut Sequence, track: TrackId, mut tr: Transition, ctx: &mut EditCtx) -> Result<TransitionId> {
    let t = seq.track_mut(track).ok_or(EditError::NoTrack(track))?;
    if t.locked {
        return Err(EditError::Locked);
    }
    tr.id = TransitionId(ctx.alloc());
    // Replace an existing transition at the same place.
    t.transitions.retain(|x| !(x.range().overlaps(&tr.range()) && (x.from == tr.from || x.to == tr.to)));
    let id = tr.id;
    t.transitions.push(tr);
    t.sort();
    Ok(id)
}

#[cfg(test)]
mod tests;
