//! Scene alternatives (2026-11-30, lane SCENES; vision "Vision update 2026-11-30" point 3).
//!
//! One main timeline; one stretch (start–end) carries two or more alternatives (A, B …). The ACTIVE option is the
//! real material on the timeline, so playback, render, export and every edit command just work; inactive options
//! are stored on the sequence as snapshots of the stretch (`assembly_project::scene_alt`). Everything outside the
//! stretch is shared. Options may differ in length: switching ripples the rest of the sequence (tracks, captions,
//! markers, later groups) by the difference.
//!
//! Commands (each change is one Undo step):
//! - `alternatives.create {sequence?, start, end, name?, options:[{label?, note?, commands:[...]}]}`: A is the current
//!   content of the stretch; each entry of `options` is a further option made from a copy of the stretch with its
//!   commands applied (commands are checked like Chat's; they must keep to the stretch). Returns `{group, options}`.
//! - `alternatives.switch {group, option}`: put that option on the timeline (no merge).
//! - `alternatives.pick {group, option?}`: keep that option (default the active one) as normal timeline; the others
//!   are dropped (Undo brings them back).
//! - `alternatives.play {group, option}`: switch, and return the stretch with 2 s pre/post-roll (the app plays it).
//! - `alternatives.list {sequence?}`.
//!
//! `option` is an option id, or its label ("A", "B").

use std::collections::HashMap;

use assembly_edit::{EditCtx, split_track_at};
use assembly_project::{ClipId, ItemId, OptionCaptions, OptionTrack, Project, SceneAlternatives, SceneOption, Sequence, TransitionId};
use assembly_time::{TICKS_PER_SECOND, Tick, TimeRange};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, bad, has_seq, str_p, u64_p};
use crate::{EngineError, Result, Session};

/// Most options in one group (A plus seven more).
const MAX_OPTIONS: usize = 8;
/// Pre/post-roll when an option plays.
const ROLL: Tick = Tick(2 * TICKS_PER_SECOND);
const LETTERS: [&str; MAX_OPTIONS] = ["A", "B", "C", "D", "E", "F", "G", "H"];

fn end_of(start: Tick, dur: Tick) -> Tick {
    Tick(start.0.saturating_add(dur.0))
}

// ------------------------------------------------------------------ pure sequence operations

/// Split every video/audio track at `t` (locks ignored: the stretch is the group's own).
fn split_all(q: &mut Sequence, t: Tick, ctx: &mut EditCtx) {
    let mut links = HashMap::new();
    for tr in q.all_tracks_mut() {
        split_track_at(tr, t, ctx, &mut links);
    }
    assembly_edit::captions::split_captions_at(q, &[], t, ctx);
}

/// The captions fully inside `[start, start+dur)`, times relative to `start`.
fn capture_captions(q: &Sequence, start: Tick, dur: Tick) -> Vec<OptionCaptions> {
    let end = end_of(start, dur);
    q.caption_tracks
        .iter()
        .filter_map(|ct| {
            let captions: Vec<_> = ct
                .captions
                .iter()
                .filter(|c| c.start >= start && c.end() <= end)
                .map(|c| {
                    let mut c = c.clone();
                    c.start -= start;
                    c
                })
                .collect();
            (!captions.is_empty()).then_some(OptionCaptions { track: ct.id, captions })
        })
        .collect()
}

/// The material of `[start, start+dur)`, times relative to `start` (clips cut to the stretch).
fn capture(q: &Sequence, start: Tick, dur: Tick) -> Vec<OptionTrack> {
    let range = TimeRange::new(start, dur);
    let end = range.end();
    let mut out = Vec::new();
    for t in q.all_tracks() {
        let mut items = Vec::new();
        for c in &t.items {
            if let Some(mut c) = assembly_edit::through::clip_item_to(c, range) {
                c.start -= start;
                items.push(c);
            }
        }
        let ids: Vec<ClipId> = items.iter().map(|c| c.id).collect();
        let transitions: Vec<_> = t
            .transitions
            .iter()
            .filter(|tr| tr.start >= start && tr.end() <= end)
            .filter(|tr| tr.from.is_none_or(|c| ids.contains(&c)) && tr.to.is_none_or(|c| ids.contains(&c)))
            .map(|tr| {
                let mut tr = tr.clone();
                tr.start -= start;
                tr
            })
            .collect();
        if !items.is_empty() || !transitions.is_empty() {
            out.push(OptionTrack { track: t.id, items, transitions });
        }
    }
    out
}

/// Remove everything in `[start, end)` (after [`split_all`] at both ends).
fn clear(q: &mut Sequence, start: Tick, end: Tick) {
    for t in q.all_tracks_mut() {
        t.items.retain(|c| !(c.start >= start && c.end() <= end));
        assembly_edit::remove_orphan_transitions(t);
    }
    for ct in &mut q.caption_tracks {
        ct.captions.retain(|c| !(c.start >= start && c.end() <= end));
    }
}

/// Ripple the sequence from `at` by `delta`: tracks, captions, markers and later groups.
fn shift_after(q: &mut Sequence, at: Tick, delta: Tick, except: usize) {
    if delta == Tick::ZERO {
        return;
    }
    for t in q.all_tracks_mut() {
        assembly_edit::shift_track_from(t, at, delta);
    }
    for ct in &mut q.caption_tracks {
        assembly_edit::captions::shift_from(ct, at, delta);
        ct.captions.sort_by_key(|c| c.start);
    }
    for m in q.markers.iter_mut().filter(|m| m.start >= at) {
        m.start += delta;
    }
    for (i, g) in q.alternatives.iter_mut().enumerate() {
        if i != except && g.start >= at {
            g.start += delta;
        }
    }
}

/// Place an option's material at `start` with fresh clip, link and transition ids. Returns tracks it could not find.
fn place(q: &mut Sequence, start: Tick, tracks: &[OptionTrack], ctx: &mut EditCtx) -> usize {
    let mut links: HashMap<u64, u64> = HashMap::new();
    let mut groups: HashMap<u64, u64> = HashMap::new();
    let mut missing = 0;
    for ot in tracks {
        let Some(t) = q.track_mut(ot.track) else {
            missing += 1;
            continue;
        };
        let mut ids: HashMap<ClipId, ClipId> = HashMap::new();
        for c in &ot.items {
            let mut c = c.clone();
            let id = ClipId(ctx.alloc());
            ids.insert(c.id, id);
            c.id = id;
            c.start += start;
            c.link = c.link.map(|l| *links.entry(l).or_insert_with(|| ctx.alloc()));
            c.group = c.group.map(|g| *groups.entry(g).or_insert_with(|| ctx.alloc()));
            t.items.push(c);
        }
        for tr in &ot.transitions {
            let mut tr = tr.clone();
            tr.id = TransitionId(ctx.alloc());
            tr.start += start;
            tr.from = tr.from.and_then(|c| ids.get(&c).copied());
            tr.to = tr.to.and_then(|c| ids.get(&c).copied());
            if tr.from.is_some() || tr.to.is_some() {
                t.transitions.push(tr);
            }
        }
        t.sort();
    }
    missing
}

/// Place an option's captions at `start` with fresh ids; a caption that would overlap one already there is left out.
fn place_captions(q: &mut Sequence, start: Tick, list: &[OptionCaptions], ctx: &mut EditCtx) -> usize {
    let mut skipped = 0;
    for oc in list {
        let Some(ct) = q.caption_tracks.iter_mut().find(|t| t.id == oc.track) else {
            skipped += oc.captions.len();
            continue;
        };
        for c in &oc.captions {
            let mut c = c.clone();
            c.id = ClipId(ctx.alloc());
            c.start += start;
            if ct.captions.iter().any(|o| o.start < c.end() && c.start < o.end()) {
                skipped += 1;
                continue;
            }
            ct.captions.push(c);
        }
        ct.captions.sort_by_key(|c| c.start);
    }
    skipped
}

/// Anchors that keep the bracket on its stretch when edits elsewhere move it: the first clip inside (start) and the
/// first clip after the stretch (end).
fn anchor(q: &Sequence, g: &mut SceneAlternatives) {
    let (start, end) = (g.start, g.end());
    let inside = q.all_tracks().flat_map(|t| &t.items).filter(|c| c.start >= start && c.start < end).min_by_key(|c| c.start);
    g.first = inside.map(|c| (c.id, c.start - start));
    let after = q.all_tracks().flat_map(|t| &t.items).filter(|c| c.start >= end).min_by_key(|c| c.start);
    g.last = after.map(|c| (c.id, c.start - end));
}

/// Follow the anchors: where the stretch is now, and how long the active option is.
fn refresh(q: &mut Sequence, gi: usize) {
    let Some(g) = q.alternatives.get(gi) else { return };
    let find = |id: ClipId| q.find_item(id).map(|(_, c)| c.start);
    let start = g.first.and_then(|(id, off)| find(id).map(|s| s - off)).unwrap_or(g.start);
    let end = g.last.and_then(|(id, off)| find(id).map(|s| s - off)).unwrap_or_else(|| end_of(start, g.active_option().map_or(Tick::ZERO, |o| o.duration)));
    let (active, ok) = (g.active, end > start);
    if let Some(g) = q.alternatives.get_mut(gi) {
        g.start = start;
        if ok && let Some(o) = g.options.get_mut(active) {
            o.duration = end - start;
        }
    }
}

/// Put option `target` of group `gi` on the timeline.
fn switch_in(q: &mut Sequence, gi: usize, target: usize, ctx: &mut EditCtx) -> std::result::Result<usize, String> {
    refresh(q, gi);
    let g = q.alternatives.get(gi).cloned().ok_or("no such group")?;
    let incoming = g.options.get(target).cloned().ok_or("no such option")?;
    if target == g.active {
        return Ok(0);
    }
    let dur_a = g.active_option().map_or(Tick::ZERO, |o| o.duration);
    let (start, end_a) = (g.start, end_of(g.start, dur_a));
    split_all(q, start, ctx);
    split_all(q, end_a, ctx);
    let snap = capture(q, start, dur_a);
    let snap_captions = capture_captions(q, start, dur_a);
    clear(q, start, end_a);
    shift_after(q, end_a, incoming.duration - dur_a, gi);
    let missing = place(q, start, &incoming.tracks, ctx) + place_captions(q, start, &incoming.captions, ctx);
    let mut g = g;
    if let Some(o) = g.options.get_mut(g.active) {
        o.tracks = snap;
        o.captions = snap_captions;
    }
    if let Some(o) = g.options.get_mut(target) {
        o.tracks.clear();
        o.captions.clear();
    }
    g.active = target;
    anchor(q, &mut g);
    if let Some(slot) = q.alternatives.get_mut(gi) {
        *slot = g;
    }
    Ok(missing)
}

/// The material outside `[start, end)` in `base` must be the same in `new`, the part after it moved by `delta`.
fn outside_same(base: &Sequence, new: &Sequence, start: Tick, end: Tick, delta: Tick) -> bool {
    let key = |c: &assembly_project::TrackItem, shift: Tick| (c.item, c.start + shift, c.duration, c.source_in, c.enabled);
    base.all_tracks().all(|bt| {
        let Some(nt) = new.track(bt.id) else { return bt.items.is_empty() };
        let before = |t: &assembly_project::Track| t.items.iter().filter(|c| c.end() <= start).map(|c| key(c, Tick::ZERO)).collect::<Vec<_>>();
        let after_b: Vec<_> = bt.items.iter().filter(|c| c.start >= end).map(|c| key(c, delta)).collect();
        let after_n: Vec<_> = nt.items.iter().filter(|c| c.start >= end + delta && c.start >= start).map(|c| key(c, Tick::ZERO)).collect();
        before(bt) == before(nt) && after_b == after_n
    })
}

// ------------------------------------------------------------------ params

fn seq_of(s: &Session, p: &Value, cmd: &str) -> Result<ItemId> {
    match u64_p(p, "sequence") {
        Some(id) => s.project.sequence(ItemId(id)).map(|_| ItemId(id)).ok_or_else(|| bad(cmd, format!("{id} is not a sequence"))),
        None => s.state.active_sequence.ok_or(EngineError::NoSequence),
    }
}

/// The group named by `group` (default: the only group, or the one under the playhead), as (sequence, index).
fn group_of(s: &Session, p: &Value, cmd: &str) -> Result<(ItemId, usize)> {
    let seq = seq_of(s, p, cmd)?;
    let q = s.project.sequence(seq).ok_or(EngineError::NoSequence)?;
    if q.alternatives.is_empty() {
        return Err(bad(cmd, "this sequence has no scene alternatives"));
    }
    let gi = match u64_p(p, "group") {
        Some(id) => q.alternatives.iter().position(|g| g.id == id).ok_or_else(|| bad(cmd, format!("no scene alternatives group {id}")))?,
        None if q.alternatives.len() == 1 => 0,
        None => {
            let at = s.state.playheads.get(&seq).copied().unwrap_or(Tick::ZERO);
            q.alternatives.iter().position(|g| g.start <= at && at < g.end()).ok_or_else(|| bad(cmd, "name the `group` (see alternatives.list)"))?
        }
    };
    Ok((seq, gi))
}

fn option_of(g: &SceneAlternatives, p: &Value, cmd: &str) -> Result<usize> {
    let found = match p.get("option") {
        None | Some(Value::Null) => Some(g.active),
        Some(Value::String(l)) => g.options.iter().position(|o| o.label.eq_ignore_ascii_case(l.trim())),
        Some(v) => v.as_u64().and_then(|id| g.options.iter().position(|o| o.id == id)),
    };
    found.ok_or_else(|| bad(cmd, format!("no option {} in \u{201c}{}\u{201d} (options: {})", p["option"], g.name, labels(g))))
}

fn labels(g: &SceneAlternatives) -> String {
    g.options.iter().map(|o| o.label.as_str()).collect::<Vec<_>>().join(", ")
}

fn secs(t: Tick) -> f64 {
    (t.seconds() * 1000.0).round() / 1000.0
}

fn describe(seq: ItemId, g: &SceneAlternatives) -> Value {
    let options: Vec<Value> = g
        .options
        .iter()
        .enumerate()
        .map(|(i, o)| json!({"id":o.id,"label":o.label,"note":o.note,"duration":secs(o.duration),"active":i == g.active}))
        .collect();
    json!({"group":g.id,"sequence":seq.0,"name":g.name,"start":secs(g.start),"end":secs(g.end()),"active":g.active_option().map(|o| o.label.clone()),"options":options})
}

/// Run `f` on sequence `seq` as the active sequence (put back after).
fn on_seq<R>(s: &mut Session, seq: ItemId, f: impl FnOnce(&mut Session) -> Result<R>) -> Result<R> {
    let was = s.state.active_sequence;
    s.state.active_sequence = Some(seq);
    let r = f(s);
    s.state.active_sequence = was.filter(|w| s.project.sequence(*w).is_some());
    r
}

// ------------------------------------------------------------------ commands

/// A time param in seconds (`start`, `end`), or ticks under `startTime` / `endTime`.
fn time(p: &Value, k: &str) -> Option<Tick> {
    p.get(format!("{k}Time"))
        .and_then(Value::as_i64)
        .map(Tick)
        .or_else(|| p.get(k).and_then(Value::as_f64).filter(|x| x.is_finite()).map(Tick::from_seconds_f64))
}

fn create(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "alternatives.create";
    let seq = seq_of(s, p, CMD)?;
    let q = s.project.sequence(seq).ok_or(EngineError::NoSequence)?;
    let rate = q.settings.frame_rate;
    let snap = |t: Tick| rate.snap_nearest(t);
    let start = time(p, "start").ok_or_else(|| bad(CMD, "need `start` (seconds)"))?.max(Tick::ZERO);
    let end = time(p, "end").ok_or_else(|| bad(CMD, "need `end` (seconds)"))?;
    let (start, end) = (snap(start), snap(end.min(q.duration())));
    if end <= start {
        return Err(bad(CMD, "`end` must be after `start`, inside the sequence"));
    }
    if let Some(g) = q.alternatives.iter().find(|g| g.start < end && start < g.end()) {
        return Err(bad(CMD, format!("{}–{} s already has scene alternatives (\u{201c}{}\u{201d}); pick one first", secs(g.start), secs(g.end()), g.name)));
    }
    let specs = p.get("options").and_then(Value::as_array).cloned().unwrap_or_default();
    if specs.is_empty() || specs.len() >= MAX_OPTIONS {
        return Err(bad(CMD, format!("give 1 to {} `options` (A is the current scene)", MAX_OPTIONS - 1)));
    }
    let name =
        str_p(p, "name").map(str::trim).filter(|n| !n.is_empty()).map(|n| n.chars().take(80).collect()).unwrap_or_else(|| format!("Scene at {}", mmss(start)));
    // the work copy: the stretch split at both ends, then each option made from it in turn
    let mut work = crate::podcast_assistant::snapshot_session(s);
    work.state.active_sequence = Some(seq);
    let a_tracks = work.edit_sequence("Scene Alternatives", |q, ctx, _| {
        split_all(q, start, ctx);
        split_all(q, end, ctx);
        Ok((capture(q, start, end - start), capture_captions(q, start, end - start)))
    })?;
    let (a_tracks, a_captions) = a_tracks;
    let label_a = str_p(p, "labelA").map(str::trim).filter(|l| !l.is_empty()).unwrap_or("A").to_string();
    let mut options = vec![SceneOption {
        id: 0,
        label: label_a,
        note: str_p(p, "noteA").unwrap_or("The scene as it is").to_string(),
        duration: end - start,
        tracks: a_tracks,
        captions: a_captions,
    }];
    let base = work.project.clone();
    let base_seq = base.sequence(seq).cloned().ok_or(EngineError::NoSequence)?;
    for (i, spec) in specs.iter().enumerate() {
        let letter = LETTERS.get(i + 1).copied().unwrap_or("Z");
        let label = str_p(spec, "label").map(str::trim).filter(|l| !l.is_empty()).map(|l| l.chars().take(24).collect()).unwrap_or_else(|| letter.to_string());
        let note = str_p(spec, "note").or_else(|| str_p(spec, "name")).unwrap_or("").trim().chars().take(200).collect::<String>();
        let mut raw = Vec::new();
        for (n, l) in spec.get("commands").or_else(|| spec.get("lines")).and_then(Value::as_array).into_iter().flatten().enumerate() {
            let (id, params) =
                crate::edit_apply::line(l).ok_or_else(|| bad(CMD, format!("option {label} command {}: expected {{\"id\", \"params\"}}", n + 1)))?;
            if id.starts_with("alternatives.") || id.starts_with("editVersion.") {
                return Err(bad(CMD, format!("option {label}: `{id}` cannot be part of an option")));
            }
            raw.push(json!({"id":id,"params":params}));
        }
        let checked = crate::revisions::check_commands(&work, CMD, &raw)?;
        crate::revisions::run_all(&mut work, &checked).map_err(|e| bad(CMD, format!("option {label}: an edit did not run: {e}")))?;
        let mut project = (*work.project).clone();
        own_graphics(&base, &mut project, seq, &label);
        let new_seq = project.sequence(seq).cloned().ok_or(EngineError::NoSequence)?;
        let delta = new_seq.duration() - base_seq.duration();
        let dur = (end - start) + delta;
        if dur <= Tick::ZERO {
            return Err(bad(CMD, format!("option {label} removes the whole scene")));
        }
        if !outside_same(&base_seq, &new_seq, start, end, delta) {
            return Err(bad(CMD, format!("option {label}'s edits change the timeline outside {}–{} s; keep them inside the scene", secs(start), secs(end))));
        }
        let tracks = capture(&new_seq, start, dur);
        let captions = capture_captions(&new_seq, start, dur);
        // back to the scene as it is; what the option made (graphics) stays in the project
        if let Some(q) = project.sequence_mut(seq) {
            *q = base_seq.clone();
        }
        work.edit("Scene Alternatives", |pr, _| {
            *pr = project;
            Ok(())
        })?;
        options.push(SceneOption { id: 0, label, note, duration: dur, tracks, captions });
    }
    let mut project = (*work.project).clone();
    for o in &mut options {
        o.id = project.alloc_id();
    }
    // the active option's material is on the timeline
    if let Some(a) = options.first_mut() {
        a.tracks.clear();
        a.captions.clear();
    }
    let mut g = SceneAlternatives { id: project.alloc_id(), name, start, options, active: 0, first: None, last: None };
    let q = project.sequence_mut(seq).ok_or(EngineError::NoSequence)?;
    anchor(q, &mut g);
    q.alternatives.push(g.clone());
    q.alternatives.sort_by_key(|g| g.start);
    s.edit("Scene Alternatives", |pr, _| {
        *pr = project;
        Ok(())
    })?;
    Ok(describe(seq, &g))
}

/// A graphic an option's edits changed becomes that option's own copy, so A keeps its look (revisions::own_graphics).
fn own_graphics(base: &Project, project: &mut Project, seq: ItemId, label: &str) {
    let touched: Vec<ItemId> =
        project.podcast_graphics.iter().filter(|(id, g)| base.podcast_graphics.get(id).is_some_and(|old| old != *g)).map(|(id, _)| *id).collect();
    for id in touched {
        let name = project.item(id).map(|it| format!("{} ({label})", it.name)).unwrap_or_default();
        let (Some(own), Some(old)) = (crate::commands::duplicate_item(project, id, &name), base.podcast_graphics.get(&id)) else { continue };
        project.podcast_graphics.insert(id, old.clone());
        if let Some(q) = project.sequence_mut(seq) {
            for c in q.all_tracks_mut().flat_map(|t| t.items.iter_mut()).filter(|c| c.item == id) {
                c.item = own;
            }
        }
    }
}

fn mmss(t: Tick) -> String {
    let s = t.0.max(0) / TICKS_PER_SECOND;
    format!("{}:{:02}", s / 60, s % 60)
}

fn switch(s: &mut Session, p: &Value, cmd: &str) -> Result<(ItemId, SceneAlternatives)> {
    let (seq, gi) = group_of(s, p, cmd)?;
    let g = s.project.sequence(seq).and_then(|q| q.alternatives.get(gi)).cloned().ok_or(EngineError::NoSequence)?;
    let target = option_of(&g, p, cmd)?;
    if target != g.active {
        on_seq(s, seq, |s| s.edit_sequence("Switch Scene Alternative", |q, ctx, _| switch_in(q, gi, target, ctx).map_err(|e| bad(cmd, e))))?;
    }
    let g = s.project.sequence(seq).and_then(|q| q.alternatives.get(gi)).cloned().ok_or(EngineError::NoSequence)?;
    Ok((seq, g))
}

fn pick(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "alternatives.pick";
    let (seq, gi) = group_of(s, p, CMD)?;
    let g = s.project.sequence(seq).and_then(|q| q.alternatives.get(gi)).cloned().ok_or(EngineError::NoSequence)?;
    let target = option_of(&g, p, CMD)?;
    let kept = g.options.get(target).map(|o| o.label.clone()).unwrap_or_default();
    let dropped: Vec<String> = g.options.iter().enumerate().filter(|(i, _)| *i != target).map(|(_, o)| o.label.clone()).collect();
    let label = format!("Keep {kept}");
    on_seq(s, seq, |s| {
        s.edit_sequence(&label, |q, ctx, _| {
            switch_in(q, gi, target, ctx).map_err(|e| bad(CMD, e))?;
            if gi < q.alternatives.len() {
                q.alternatives.remove(gi);
            }
            Ok(())
        })
    })?;
    Ok(json!({"group":g.id,"sequence":seq.0,"kept":kept,"dropped":dropped,"name":g.name}))
}

pub fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: "alternatives.create",
            label: "Try Scene Alternatives",
            menu: &[],
            shortcut: None,
            params: r#"{"sequence":id?,"start":seconds,"end":seconds,"name":str?,"labelA":str?,"noteA":str?,"options":[{"label":str?,"note":str?,"commands":[{"id":str,"params":{}}]}] (A = the scene as it is; each entry is one more option made from a copy of the scene with its commands applied)}"#,
            enabled: has_seq,
            run: create,
            journal: true,
        },
        CommandSpec {
            id: "alternatives.switch",
            label: "Switch Scene Alternative",
            menu: &[],
            shortcut: None,
            params: r#"{"sequence":id?,"group":int?,"option":str|int (label "A"/"B" or option id)}"#,
            enabled: has_seq,
            run: |s, p| switch(s, p, "alternatives.switch").map(|(seq, g)| describe(seq, &g)),
            journal: true,
        },
        CommandSpec {
            id: "alternatives.play",
            label: "Play Scene Alternative",
            menu: &[],
            shortcut: None,
            params: r#"{"sequence":id?,"group":int?,"option":str|int?}"#,
            enabled: has_seq,
            run: |s, p| {
                let (seq, g) = switch(s, p, "alternatives.play")?;
                let end = s.project.sequence(seq).map_or(g.end(), |q| q.duration());
                let from = Tick(g.start.0.saturating_sub(ROLL.0)).max(Tick::ZERO);
                let to = end_of(g.end(), ROLL).min(end);
                let mut v = describe(seq, &g);
                v["from"] = json!(from.0);
                v["to"] = json!(to.0);
                v["fromSeconds"] = json!(secs(from));
                v["toSeconds"] = json!(secs(to));
                s.events.push(crate::Event::PlayRange { from, to });
                Ok(v)
            },
            journal: true,
        },
        CommandSpec {
            id: "alternatives.pick",
            label: "Keep Scene Alternative",
            menu: &[],
            shortcut: None,
            params: r#"{"sequence":id?,"group":int?,"option":str|int? (default the one on the timeline)}"#,
            enabled: has_seq,
            run: pick,
            journal: true,
        },
        CommandSpec {
            id: "alternatives.list",
            label: "List Scene Alternatives",
            menu: &[],
            shortcut: None,
            params: r#"{"sequence":id?}"#,
            enabled: crate::commands::always,
            run: |s, p| {
                let Ok(seq) = seq_of(s, p, "alternatives.list") else { return Ok(json!({"groups":[]})) };
                let groups: Vec<Value> = s.project.sequence(seq).map(|q| q.alternatives.iter().map(|g| describe(seq, g)).collect()).unwrap_or_default();
                Ok(json!({"groups":groups}))
            },
            journal: false,
        },
    ]
}
