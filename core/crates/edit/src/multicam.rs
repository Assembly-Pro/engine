//! Multi-camera editing: switching angles, recording cuts live, healing through edits and
//! flattening multi-camera clips into the clips they show.
//!
//! A multi-camera clip is a track item whose [`TrackItem::multicam`] is set; it refers to a
//! multi-camera source sequence. Its angle is a camera index of that source.

use std::collections::HashMap;

use assembly_project::{ClipId, EffectInstance, ItemId, MulticamSel, Sequence, Track, TrackId, TrackItem};
use assembly_time::{Tick, TimeRange};

use crate::{EditCtx, EditError, Result, remove_orphan_transitions, split_track_at};

/// Whether `it` is a multi-camera clip (enabled or not).
pub fn is_multicam(it: &TrackItem) -> bool {
    it.multicam.is_some()
}

/// Set the angle of multi-camera clips. Returns how many changed.
pub fn set_angle(seq: &mut Sequence, clips: &[ClipId], angle: u32) -> usize {
    let mut n = 0;
    for t in seq.all_tracks_mut() {
        if t.locked {
            continue;
        }
        for it in t.items.iter_mut().filter(|i| clips.contains(&i.id)) {
            if let Some(m) = &mut it.multicam
                && m.angle != angle
            {
                m.angle = angle;
                n += 1;
            }
        }
    }
    n
}

/// Enable or disable multi-camera behaviour of clips (Multi-Camera ▸ Enable). Clips that are not
/// multi-camera clips are left alone. Returns how many changed.
pub fn set_enabled(seq: &mut Sequence, clips: &[ClipId], enabled: bool) -> usize {
    let mut n = 0;
    for t in seq.all_tracks_mut() {
        for it in t.items.iter_mut().filter(|i| clips.contains(&i.id)) {
            if let Some(m) = &mut it.multicam
                && m.enabled != enabled
            {
                m.enabled = enabled;
                n += 1;
            }
        }
    }
    n
}

/// Two adjacent pieces of one multi-camera clip that a cut between them would not change.
fn continuous(a: &TrackItem, b: &TrackItem) -> bool {
    a.end() == b.start
        && a.item == b.item
        && a.multicam.is_some()
        && a.multicam == b.multicam
        && a.speed == b.speed
        && !a.reverse
        && !b.reverse
        && a.frame_hold.is_none()
        && b.frame_hold.is_none()
        && a.source_out() == b.source_in
        && a.enabled == b.enabled
        && a.gain_db == b.gain_db
        && a.effects == b.effects
}

/// Remove through edits between pieces of the same multi-camera clip showing the same angle,
/// for edit points in `range` (inclusive of its ends). Returns the ids of the removed pieces.
pub fn heal_track(track: &mut Track, range: TimeRange) -> Vec<ClipId> {
    let mut removed = Vec::new();
    let mut i = 0;
    while i + 1 < track.items.len() {
        let (a, b) = (&track.items[i], &track.items[i + 1]);
        let at = b.start;
        if at >= range.start && at <= range.end() && continuous(a, b) {
            let (aid, bid) = (a.id, b.id);
            let dur = b.duration;
            track.items[i].duration += dur;
            track.items.remove(i + 1);
            track.transitions.retain(|tr| !(tr.from == Some(aid) && tr.to == Some(bid)));
            for tr in &mut track.transitions {
                if tr.from == Some(bid) {
                    tr.from = Some(aid);
                }
                if tr.to == Some(bid) {
                    tr.to = Some(aid);
                }
            }
            removed.push(bid);
        } else {
            i += 1;
        }
    }
    remove_orphan_transitions(track);
    removed
}

/// One live switch: from `time` on, show `angle`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cut {
    pub time: Tick,
    pub angle: u32,
}

/// Cuts before `end`, sorted; two presses at one time: the later wins.
fn sorted_cuts(cuts: &[Cut], end: Tick) -> Vec<Cut> {
    let mut cuts: Vec<Cut> = cuts.iter().copied().filter(|c| c.time < end).collect();
    cuts.sort_by_key(|c| c.time);
    let mut dedup: Vec<Cut> = Vec::new();
    for c in cuts {
        match dedup.last_mut() {
            Some(l) if l.time == c.time => *l = c,
            _ => dedup.push(c),
        }
    }
    dedup
}

/// Apply a recording pass: on `tracks`, the multi-camera clips of `source` get angle `cuts[i].angle`
/// from `cuts[i].time` until the next cut, the last one until `end` (video tracks take `cuts`, audio
/// tracks `audio_cuts`, so picture and sound can switch at different times). Clips are split at
/// each cut and at `end`; a split made on picture and sound at the same time keeps the new pieces
/// linked to each other, a split on one side only keeps the piece's link. Afterwards through edits
/// inside the recorded range are healed, so pressing the angle that is already showing adds no
/// edit. Locked tracks are skipped. Returns the number of edit points in the recorded range.
pub fn record(seq: &mut Sequence, tracks: &[TrackId], source: ItemId, cuts: &[Cut], audio_cuts: &[Cut], end: Tick, ctx: &mut EditCtx) -> usize {
    let (video, audio) = (sorted_cuts(cuts, end), sorted_cuts(audio_cuts, end));
    let splits = |c: &[Cut]| -> Vec<Tick> { if c.is_empty() { Vec::new() } else { c.iter().map(|c| c.time).chain([end]).collect() } };
    let (video_at, audio_at) = (splits(&video), splits(&audio));
    let mut links = HashMap::new();
    let mut points = 0;
    for tr in seq.all_tracks_mut() {
        if tr.locked || !tracks.contains(&tr.id) {
            continue;
        }
        let is_video = tr.kind == assembly_project::TrackKind::Video;
        let (dedup, own, other) = if is_video { (&video, &video_at, &audio_at) } else { (&audio, &audio_at, &video_at) };
        let Some(first) = dedup.first().map(|c| c.time) else { continue };
        let mc_at = |tr: &Track, t: Tick| tr.items.iter().any(|i| i.start < t && t < i.end() && is_multicam(i) && i.item == source);
        for &t in own {
            if !mc_at(tr, t) {
                continue;
            }
            if other.contains(&t) {
                split_track_at(tr, t, ctx, &mut links);
            } else {
                // one side only: the right piece keeps its link
                let mut keep: HashMap<u64, u64> = tr.items.iter().filter_map(|i| i.link.map(|l| (l, l))).collect();
                split_track_at(tr, t, ctx, &mut keep);
            }
        }
        for (k, c) in dedup.iter().enumerate() {
            let r_end = dedup.get(k + 1).map_or(end, |n| n.time);
            for it in tr.items.iter_mut().filter(|i| i.start >= c.time && i.end() <= r_end && i.item == source) {
                if let Some(m) = &mut it.multicam {
                    m.angle = c.angle;
                }
            }
        }
        heal_track(tr, TimeRange::from_bounds(first, end));
        points += tr.items.iter().filter(|i| i.start > first && i.start < end).count();
    }
    points
}

/// The clips a multi-camera (or any nested) clip shows, as track items of the outer sequence:
/// the parts of `source_track`'s items inside the clip's source range, moved to timeline time.
/// Inner links are remapped through `links` (so a flattened video/audio pair stays linked).
/// A constant speed change on the outer clip carries into the pieces (their speed is multiplied,
/// their timeline span divided). A reversed outer clip reverses the pieces and their order; a frame
/// hold becomes one held piece of the clip showing at the held time.
pub fn flatten_items(outer: &TrackItem, source_track: &Track, ctx: &mut EditCtx, links: &mut HashMap<u64, u64>) -> Result<Vec<TrackItem>> {
    let v = outer.speed.abs();
    if !v.is_finite() || v <= 0.0 {
        return Err(EditError::Other("can't flatten a clip with zero speed".into()));
    }
    let (s0, s1) = (outer.source_in, outer.source_out());
    let rel = |d: Tick| Tick((d.0 as f64 / v).round() as i64);
    // nested range [a, b) → its outer timeline span
    let span = |a: Tick, b: Tick| {
        if outer.reverse {
            ((outer.start + rel(s1 - b)).max(outer.start), (outer.start + rel(s1 - a)).min(outer.end()))
        } else {
            (outer.start + rel(a - s0), (outer.start + rel(b - s0)).min(outer.end()))
        }
    };
    let remapped = outer.active_remap().is_some();
    let mut raw = if remapped { remapped_pieces(outer, source_track, ctx.min_duration)? } else { Vec::new() };
    for ni in source_track.items.iter().filter(|i| {
        !remapped
            && match outer.frame_hold {
                Some(h) => i.start <= h && h < i.end(),
                None => i.start < s1 && i.end() > s0,
            }
    }) {
        let mut it = ni.clone();
        if let Some(h) = outer.frame_hold {
            // the clip showing at the held time, held for the whole outer clip
            let m = ni.source_time_at(h);
            it.source_in = m;
            it.frame_hold = Some(m);
            it.hold_filters = outer.hold_filters;
            it.reverse = false;
            it.start = outer.start;
            it.duration = outer.duration;
        } else {
            let (a, b) = (ni.start.max(s0), ni.end().min(s1));
            let sp = it.speed.abs();
            // media of [a, b): a reversed piece shows it from its end down
            let lo = if ni.reverse { ni.end() - b } else { a - ni.start };
            it.source_in += Tick((lo.0 as f64 * sp).round() as i64);
            let (t0, t1) = span(a, b);
            it.start = t0;
            it.duration = t1 - t0;
            it.speed *= v;
            it.reverse = ni.reverse != outer.reverse;
        }
        raw.push(it);
    }
    let mut out = Vec::new();
    for mut it in raw {
        if it.duration <= Tick::ZERO {
            continue;
        }
        it.id = ClipId(ctx.alloc());
        it.link = it.link.map(|l| *links.entry(l).or_insert_with(|| ctx.alloc()));
        it.group = None;
        // the outer clip's look carries over: its standard effects follow the inner ones, and its
        // Motion/Opacity/Volume replace the inner ones when only the outer clip changed them
        let take_intrinsics = outer.has_modified_intrinsics() && !it.has_modified_intrinsics();
        let piece = TrackItem { effects: Vec::new(), ..it.clone() };
        let retimed = |e: &EffectInstance| {
            let mut e = e.clone();
            retime_keys(&mut e, |k| outer_key_on_piece(outer, &piece, k));
            e
        };
        for e in &outer.effects {
            let intrinsic = e.def().is_some_and(|d| d.intrinsic);
            if !intrinsic {
                it.effects.push(retimed(e));
            } else if remapped && e.effect == "time_remap" {
                // set per piece by `remapped_pieces`
            } else if take_intrinsics && let Some(i) = it.effects.iter().position(|x| x.effect == e.effect) {
                it.effects[i] = retimed(e);
            }
        }
        out.push(it);
    }
    Ok(out)
}

/// Media time on `piece` of an outer (multi-camera) clip's effect keyframe at nested time `k`: both
/// clips evaluate effects at their linear media time, so this maps through the timeline time where
/// the outer clip reaches `k`. With a frame hold and Hold Filters both stay frozen, offset by the hold.
fn outer_key_on_piece(outer: &TrackItem, piece: &TrackItem, k: Tick) -> Tick {
    if outer.hold_filters
        && let (Some(h), Some(m)) = (outer.frame_hold, piece.frame_hold)
    {
        return k + (m - h);
    }
    let (v, sp) = (outer.speed.abs(), piece.speed.abs());
    if v < 1e-9 {
        return k;
    }
    // inverse of `moving_source_time_at`, in f64 so the two steps round once
    let rel = if outer.reverse { (outer.source_in.0 as f64 + outer.duration.0 as f64 * v - 1.0 - k.0 as f64) / v } else { (k - outer.source_in).0 as f64 / v };
    let pr = (outer.start - piece.start).0 as f64 + rel;
    let m = if piece.reverse { piece.source_in.0 as f64 + piece.duration.0 as f64 * sp - pr * sp - 1.0 } else { piece.source_in.0 as f64 + pr * sp };
    Tick(m.round() as i64)
}

/// Every keyframe time of `e` (parameters and masks) through `f`.
fn retime_keys(e: &mut EffectInstance, f: impl Fn(Tick) -> Tick) {
    let masks = e.masks.iter_mut().flat_map(|m| [&mut m.path, &mut m.feather, &mut m.opacity, &mut m.expansion]);
    for p in e.params.values_mut().chain(masks) {
        for k in &mut p.keyframes {
            k.time = f(k.time);
        }
    }
}

/// [`flatten_items`] for an outer clip with Time Remapping: the outer timeline is walked a frame
/// (`frame`) at a time and cut wherever the remapped nested time moves to another inner clip. Each
/// piece shows from the inner media at the piece start and carries the outer Speed curve, its
/// keyframes moved to the piece's media time, so every frame shows what the multi-camera clip did.
fn remapped_pieces(outer: &TrackItem, source_track: &Track, frame: Tick) -> Result<Vec<TrackItem>> {
    let Some(r) = outer.active_remap().cloned() else { return Ok(Vec::new()) };
    if outer.reverse {
        return Err(EditError::Other("can't flatten a reversed clip with Time Remapping".into()));
    }
    let fd = frame.max(Tick(1));
    // ponytail: one remap evaluation per frame; cap = 4 h at 1000 fps
    let n = (outer.duration.0 / fd.0).saturating_add(1);
    if n > 14_400_000 {
        return Err(EditError::Other("clip too long to flatten with Time Remapping".into()));
    }
    let v = outer.speed.abs();
    let cover = |t: Tick| {
        let shown = outer.frame_time_at(t);
        source_track.items.iter().position(|i| i.start <= shown && shown < i.end())
    };
    // runs of frames showing the same inner clip: (inner index, start, end)
    let mut runs: Vec<(Option<usize>, Tick, Tick)> = Vec::new();
    for k in 0..n {
        let t = outer.start + Tick(fd.0.saturating_mul(k));
        if t >= outer.end() {
            break;
        }
        let c = cover(t);
        let end = (t + fd).min(outer.end());
        match runs.last_mut() {
            Some(last) if last.0 == c => last.2 = end,
            _ => runs.push((c, t, end)),
        }
    }
    let mut out = Vec::new();
    for (c, t0, t1) in runs {
        let Some(ni) = c.and_then(|i| source_track.items.get(i)) else { continue };
        if ni.reverse || ni.active_remap().is_some() {
            return Err(EditError::Other("can't flatten Time Remapping over reversed or time-remapped camera clips".into()));
        }
        let mut it = ni.clone();
        it.start = t0;
        it.duration = t1 - t0;
        it.remap_carry = Tick::ZERO;
        if ni.frame_hold.is_none() {
            let sp = ni.speed.abs();
            let shown = outer.frame_time_at(t0);
            let lin0 = outer.moving_source_time_at(t0);
            it.source_in = ni.source_in + Tick(((shown - ni.start).0 as f64 * sp).round() as i64);
            it.speed = ni.speed * v;
            // outer key at nested time K sits at the piece's media time source_in + sp·(K − lin0)
            let mut speed = r.clone();
            for k in &mut speed.keyframes {
                k.time = it.source_in + Tick(((k.time - lin0).0 as f64 * sp).round() as i64);
            }
            let Some(tr) = outer.effect("time_remap") else { continue };
            let mut fx = tr.clone();
            fx.params.insert("speed".into(), speed);
            match it.effect_mut("time_remap") {
                Some(slot) => *slot = fx,
                None => it.effects.push(fx),
            }
        }
        out.push(it);
    }
    Ok(out)
}

/// Replace a multi-camera clip on `track` by `pieces` (from [`flatten_items`]); pieces whose
/// track is not `track` go to the tracks given with them. Returns the new ids.
pub fn replace_with(seq: &mut Sequence, clip: ClipId, pieces: Vec<(TrackId, TrackItem)>, ctx: &mut EditCtx) -> Result<Vec<ClipId>> {
    let (tid, _) = seq.find_item(clip).ok_or(EditError::NoItem(clip))?;
    let t = seq.track_mut(tid).ok_or(EditError::NoTrack(tid))?;
    if t.locked {
        return Err(EditError::Locked);
    }
    t.items.retain(|i| i.id != clip);
    remove_orphan_transitions(t);
    crate::overwrite(seq, pieces, ctx)
}

/// The multi-camera selection a freshly edited multi-camera clip gets.
pub fn default_sel(angle: u32) -> MulticamSel {
    MulticamSel { enabled: true, angle }
}
