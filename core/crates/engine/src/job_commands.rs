//! Job commands: a whole deliverable in one call and one Undo. The caller passes only the creative choices
//! (which ranges, the hook words, names and chapter titles); the command runs the ordinary commands
//! (sequence.makeShort, clip.createMulticam, multicam.autoSwitch, sequence.cutList, transcript.createCaptions,
//! graphics.make.*, qc.sequence) and answers with what was placed, so no read is needed afterwards.
//! The result is plain clips, captions and graphics: every later change uses the usual commands.
//!
//! - `shorts.make`: one finished vertical short per pick (fill reframe, phrase captions with a key word, a hook
//!   title, an optional end card), as separate sequences or laid out on one review timeline.
//! - `episode.make`: the edited interview: synced cameras cut to whoever talks, dead air and fillers out,
//!   intro card, lower thirds at each person's first words, chapter cards, end card.
//! - `social.finish`: the finishing pass for any vertical cut: captions clear of the app UI, hook, end card.
use serde_json::{Value, json};

use assembly_edit::transcript as tx;
use assembly_project::ItemId;

use crate::commands::{CommandSpec, always, bad, f64_p, str_p, u64_p};
use crate::{Result, Session};

const SHORTS: &str = "shorts.make";
const EPISODE: &str = "episode.make";
const SOCIAL: &str = "social.finish";

/// Readable short-form captions: the `vertical` preset as it is (phrases on 2 short lines, large, one key word in
/// colour, placed and sized so qc agrees). A named preset keeps its own grouping and size.
fn caption_call(preset: Option<&str>, p: &Value) -> Value {
    let mut q = match preset {
        Some(name) => json!({"preset": name}),
        None => json!({"preset": "vertical"}),
    };
    if let Some(st) = p.get("captionStyle").and_then(Value::as_object) {
        let o = q["style"].as_object().cloned().unwrap_or_default();
        q["style"] = Value::Object(o.into_iter().chain(st.clone()).collect());
    }
    if let Some(h) = p.get("highlight") {
        q["highlight"] = h.clone();
    }
    q
}

/// `captions`: absent = the readable default, a preset id, or false.
fn captions_p(p: &Value, cmd: &str) -> Result<Option<Option<String>>> {
    match p.get("captions") {
        None | Some(Value::Bool(true)) => Ok(Some(None)),
        Some(Value::Bool(false)) => Ok(None),
        Some(Value::String(c)) => Ok(Some(Some(c.clone()))),
        Some(v) => Err(bad(cmd, format!("`captions` is a captions.presets id or false, not {v}"))),
    }
}

/// The height (share of the frame) of the captions' centre that keeps them clear of the platform's buttons.
fn safe_caption_y(zone: &str, cmd: &str) -> Result<f32> {
    use assembly_project::safe_zone::SafePlatform;
    let z = SafePlatform::from_id(zone).ok_or_else(|| bad(cmd, format!("unknown safeZone `{zone}` (tiktok, reels, shorts, all)")))?;
    // a two-line block of the vertical preset reaches about 0.12 of the frame height below `y`; never lower than
    // the preset's own place (0.64)
    Ok((1.0 - z.insets(1080, 1920).bottom - 0.12).min(0.64))
}

fn set_caption_y(s: &mut Session, y: f32) -> Result<()> {
    s.edit_sequence("Caption Position", |q, _, _| {
        if let Some(t) = q.caption_tracks.first_mut() {
            t.style.y = Some(y);
        }
        Ok(())
    })
}

/// A graphics.make.* call on the active sequence. The look: `style` when given, else the project's (graphics or
/// captions), else the neutral "Clean" look (named in the reply, so it is never a silent brand choice).
fn graphic(s: &mut Session, id: &str, mut q: Value, style: Option<&str>, notes: &mut Vec<String>) -> Result<Value> {
    if let Some(st) = style {
        q["look"] = json!(st);
        return s.execute(id, q);
    }
    match s.execute(id, q.clone()) {
        Err(e) if e.to_string().contains("look") => {
            q["look"] = json!("Clean");
            if !notes.iter().any(|n| n.starts_with("Look:")) {
                notes.push("Look: Clean (neutral default; pass style: \"Boxed\" | \"Serif\" to change)".into());
            }
            s.execute(id, q)
        }
        r => r,
    }
}

fn words_at(text: &str, n: usize, last: bool) -> String {
    let w: Vec<&str> = text.split_whitespace().collect();
    let pick = if last { &w[w.len().saturating_sub(n)..] } else { &w[..w.len().min(n)] };
    pick.join(" ")
}

fn r2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

fn qc_findings(s: &mut Session, out: &mut Vec<String>) -> Result<()> {
    let qc = s.execute("qc.sequence", json!({}))?;
    out.extend(qc["findings"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string));
    Ok(())
}

fn compact(mut findings: Vec<String>, max: usize) -> Value {
    let n = findings.len();
    findings.truncate(max);
    if n > max {
        findings.push(format!("... {} more (qc.sequence lists all)", n - max));
    }
    json!(findings)
}

/// One report line: what was made, what was placed, the first check findings (or "qc ok").
fn line(head: String, placed: &Value, findings: &Value) -> String {
    let placed: Vec<&str> = placed.as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let f: Vec<&str> = findings.as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let qc = if f.is_empty() { "qc ok".to_string() } else { format!("qc: {}", f.iter().take(2).copied().collect::<Vec<_>>().join(" | ")) };
    if placed.is_empty() { format!("{head}; {qc}") } else { format!("{head}; placed {}; {qc}", placed.join(", ")) }
}

// ---------------------------------------------------------------- shorts.make

/// A pick's source range: `from`/`to` each a quote (words in the transcript) or source seconds.
fn pick_range(s: &Session, item: ItemId, pick: &Value, i: usize) -> Result<(f64, f64)> {
    let at = |e: crate::EngineError| bad(SHORTS, format!("picks[{i}]: {e}"));
    let one = |e: Value| crate::edit_list::keep_ranges(s, &json!({"item": item.0, "keep": [e], "pad": 0.1})).map_err(at).map(|r| (r[0].1, r[0].2));
    let (f, t) = (pick.get("from").or_else(|| pick.get("start")), pick.get("to").or_else(|| pick.get("end")));
    match (f, t) {
        (Some(Value::String(a)), Some(Value::String(b))) => one(json!({"from": a, "to": b})),
        (Some(a), Some(b)) if a.is_number() && b.is_number() => one(json!([a, b])),
        (Some(a), Some(b)) => {
            let start = match a.as_str() {
                Some(q) => one(json!(q))?.0,
                None => a.as_f64().ok_or_else(|| bad(SHORTS, format!("picks[{i}]: `from` is a quote or seconds")))?,
            };
            let end = match b.as_str() {
                Some(q) => one(json!(q))?.1,
                None => b.as_f64().ok_or_else(|| bad(SHORTS, format!("picks[{i}]: `to` is a quote or seconds")))?,
            };
            if end <= start {
                return Err(bad(SHORTS, format!("picks[{i}]: `to` must come after `from`")));
            }
            one(json!([start, end]))
        }
        _ => Err(bad(SHORTS, format!("picks[{i}]: needs `from` and `to` (a quote or source seconds each)"))),
    }
}

/// A pick's pieces in source order: one range, or `keep: [{from, to} | [s, e], ...]` (one short of several pieces),
/// and, when `keep` lists them in another order (a cold open), the playing order (indices into the source order).
fn pick_pieces(s: &Session, item: ItemId, pick: &Value, i: usize) -> Result<(Vec<(f64, f64)>, Option<Vec<usize>>)> {
    let Some(keep) = pick.get("keep") else { return Ok((vec![pick_range(s, item, pick, i)?], None)) };
    let list =
        keep.as_array().filter(|a| !a.is_empty()).ok_or_else(|| bad(SHORTS, format!("picks[{i}]: `keep` is [{{from, to}}, ...]: the pieces of one short")))?;
    let v = list
        .iter()
        .map(|k| match k {
            Value::Array(se) => pick_range(s, item, &json!({"from": se.first(), "to": se.get(1)}), i),
            k => pick_range(s, item, k, i),
        })
        .collect::<Result<Vec<_>>>()?;
    let mut order: Vec<usize> = (0..v.len()).collect();
    order.sort_by(|a, b| v[*a].0.total_cmp(&v[*b].0));
    let v: Vec<(f64, f64)> = if order.windows(2).all(|w| w[0] < w[1]) {
        if v.windows(2).any(|w| w[1].0 <= w[0].0) {
            return Err(bad(SHORTS, format!("picks[{i}]: two pieces start at the same point")));
        }
        order.clear();
        v
    } else {
        let sorted: Vec<(f64, f64)> = order.iter().map(|k| v[*k]).collect();
        // pieces played in another order are whole stretches of the source: none may hold part of another
        if sorted.windows(2).any(|w| w[1].0 < w[0].1 - 0.05) {
            return Err(bad(SHORTS, format!("picks[{i}]: pieces played out of source order may not overlap")));
        }
        sorted
    };
    if v[v.len() - 1].1 - v[0].0 > 600.0 {
        return Err(bad(SHORTS, format!("picks[{i}]: the pieces of one short lie within 10 minutes of the source")));
    }
    // the playing order as positions in the source order
    let play = (!order.is_empty()).then(|| {
        let mut rank = vec![0; order.len()];
        for (pos, k) in order.iter().enumerate() {
            rank[*k] = pos;
        }
        rank
    });
    Ok((v, play))
}

/// Moves the pieces of the open short (laid out in source order, `pieces`, the gaps between them cut out; the short
/// starts at source `s0`) into the playing order `play` (source-order positions): each piece moves whole, its clips,
/// framing, captions and markers with it, cut only where pieces meet.
fn play_in_order(s: &mut Session, pieces: &[(f64, f64)], play: &[usize], s0: f64) -> Result<()> {
    use assembly_time::{Tick, TimeRange};
    let rate = s.sequence_rate();
    let q = s.active_sequence().ok_or(crate::EngineError::NoSequence)?;
    let end = q.duration();
    // where each piece sits now: a cut-out gap is where the sound jumps in the source (the ripple delete puts its
    // edges on frames and words); pieces that meet in the source: where the sound clip after the last edge plays
    // the next piece's source start
    let mut sound: Vec<&assembly_project::TrackItem> = q.audio_tracks.first().map(|t| t.items.iter().collect()).unwrap_or_default();
    sound.sort_by_key(|c| c.start);
    let jumps: Vec<Tick> = sound
        .windows(2)
        .filter(|w| w[0].item != w[1].item || ((w[0].source_in + w[0].duration).seconds() - w[1].source_in.seconds()).abs() > 0.05)
        .map(|w| w[1].start)
        .collect();
    let gapped = pieces.windows(2).filter(|w| w[1].0 > w[0].1 + 0.05).count();
    let (mut cut, mut k, mut at) = (0.0, 0, vec![Tick::ZERO]);
    for w in pieces.windows(2) {
        let gap = w[1].0 > w[0].1 + 0.05;
        if gap {
            cut += w[1].0 - w[0].1;
        }
        let last = at[at.len() - 1];
        let played = sound.iter().find(|c| c.start >= last && c.source_in.seconds() <= w[1].0 && w[1].0 < (c.source_in + c.duration).seconds());
        let t = match played {
            Some(c) => c.start + Tick::from_seconds_f64(w[1].0 - c.source_in.seconds()),
            None => Tick::from_seconds_f64((w[1].0 - s0 - cut).max(0.0)),
        };
        let t = crate::notes::snap_edge(q, rate.snap_nearest(t), rate.frame_duration());
        let t = if gap && jumps.len() == gapped { jumps[k] } else { t };
        k += usize::from(gap);
        at.push(t.min(end));
    }
    at.push(end);
    let mut spans: Vec<(Tick, Tick)> = at.windows(2).map(|w| (w[0], w[1] - w[0])).collect();
    s.edit_sequence_copies("Pieces In Order", |q, ctx, _| {
        let mut cursor = Tick::ZERO;
        for &k in play {
            let (a, len) = spans[k];
            if a != cursor && len > Tick::ZERO {
                let r = TimeRange::from_bounds(a, a + len);
                crate::notes::move_range(q, r, cursor, ctx);
                for sp in spans.iter_mut() {
                    sp.0 = crate::notes::remap(sp.0, a, a + len, cursor);
                }
            }
            cursor += len;
        }
        Ok(())
    })
}

/// An existing short of the same moment: a sequence of the short's frame size whose main picture (V1) all
/// comes from `item` and shares at least half of the shorter of its source span and `range`.
fn same_short(s: &Session, item: ItemId, size: (u32, u32), range: (f64, f64), skip: &[u64]) -> Option<ItemId> {
    let media = crate::transcript::media_item(s, item);
    let mut best: Option<(f64, ItemId)> = None;
    for it in s.project.sequences() {
        let Some(q) = it.as_sequence() else { continue };
        if skip.contains(&it.id.0) || (q.settings.width, q.settings.height) != size {
            continue;
        }
        let Some(v1) = q.video_tracks.first().filter(|t| !t.items.is_empty()) else { continue };
        if media.is_none() || v1.items.iter().any(|c| crate::transcript::media_item(s, c.item) != media) {
            continue;
        }
        let a = v1.items.iter().map(|c| c.source_in.seconds()).fold(f64::INFINITY, f64::min);
        let b = v1.items.iter().map(|c| c.source_out().seconds()).fold(0.0, f64::max);
        let shared = (b.min(range.1) - a.max(range.0)).max(0.0);
        let k = shared / (b - a).min(range.1 - range.0).max(0.01);
        if k >= 0.5 && best.is_none_or(|(x, _)| k > x) {
            best = Some((k, it.id));
        }
    }
    best.map(|(_, id)| id)
}

/// Empties a short so it can be rebuilt in place (same sequence, so every timeline it is nested on keeps it);
/// renames it. Returns its old length.
fn clear_short(s: &mut Session, id: ItemId, name: &str) -> Result<assembly_time::Tick> {
    let project = std::sync::Arc::make_mut(&mut s.project);
    let q = project.sequence_mut(id).ok_or_else(|| bad(SHORTS, "the short to replace is gone"))?;
    let old = q.duration();
    for t in q.video_tracks.iter_mut().chain(q.audio_tracks.iter_mut()) {
        t.items.clear();
    }
    q.caption_tracks.clear();
    if let Some(it) = project.item_mut(id) {
        it.name = name.to_string();
    }
    Ok(old)
}

/// Nest clips that showed the whole replaced short follow its new length (up to the next clip on their track);
/// a review timeline made by shorts.make is laid out again ([`relay_review`]). One line per timeline it sits on.
fn fit_nests(s: &mut Session, id: ItemId, old: assembly_time::Tick) -> Vec<String> {
    let new = s.project.sequence(id).map_or(old, |q| q.duration());
    let frame = assembly_time::Tick::from_seconds_f64(0.05);
    let mut out = vec![];
    let project = std::sync::Arc::make_mut(&mut s.project);
    let ids: Vec<ItemId> = project.sequences().map(|i| i.id).filter(|x| *x != id).collect();
    for sid in ids {
        let on = project.sequence(sid).is_some_and(|q| q.video_tracks.iter().flat_map(|t| t.items.iter()).any(|c| c.item == id));
        if on && let Some(line) = relay_review(project, sid, Some((id, old))) {
            out.push(line);
            continue;
        }
        let name = project.item(sid).map(|i| i.name.clone()).unwrap_or_default();
        let Some(q) = project.sequence_mut(sid) else { continue };
        let mut at = vec![];
        for t in q.video_tracks.iter_mut().chain(q.audio_tracks.iter_mut()) {
            let starts: Vec<assembly_time::Tick> = t.items.iter().map(|c| c.start).collect();
            for c in t.items.iter_mut().filter(|c| c.item == id) {
                let whole = c.source_in == assembly_time::Tick::ZERO && (c.duration - old).abs() <= frame && c.speed == 1.0;
                if whole {
                    let next = starts.iter().copied().filter(|x| *x > c.start).min();
                    c.duration = next.map_or(new, |n| new.min(n - c.start));
                }
                at.push((c.start.seconds(), c.duration.seconds(), whole));
            }
        }
        at.dedup_by(|a, b| (a.0 - b.0).abs() < 0.01);
        for (start, d, whole) in at {
            let how = if whole { format!("nest now {d:.1}s") } else { format!("nest {d:.1}s, not resized (trim it to fit)") };
            out.push(format!("on \"{name}\" at {start:.1}s ({how})"));
        }
    }
    out
}

/// Where a review timeline made by shorts.make keeps its layout (item metadata, JSON {gap, starts, length, pad}).
pub(crate) const REVIEW_LAYOUT: &str = "assembly.reviewLayout";

/// Lays review timeline `sid` out again from its remembered layout: each short at its asked start (else `gap` after
/// the one before), never over the one before, at its own length (`changed` = a short and its length before, for a
/// nest that showed all of it); other clips keep their place unless pushed; the black pad ends at `length`.
/// Linked clips move together. None when `sid` is no such timeline. One line: where the shorts sit now.
fn relay_review(project: &mut assembly_project::Project, sid: ItemId, changed: Option<(ItemId, assembly_time::Tick)>) -> Option<String> {
    use assembly_time::Tick;
    let lay: Value = serde_json::from_str(project.item(sid)?.metadata.get(REVIEW_LAYOUT)?).ok()?;
    let gap = lay["gap"].as_f64().unwrap_or(2.0);
    let starts: Vec<f64> = lay["starts"].as_array().into_iter().flatten().filter_map(Value::as_f64).collect();
    let length = lay["length"].as_f64();
    let pad = lay["pad"].as_u64().map(ItemId);
    let lens: std::collections::HashMap<ItemId, (Tick, String)> =
        project.sequences().filter(|i| i.id != sid).filter_map(|i| Some((i.id, (project.sequence(i.id)?.duration(), i.name.clone())))).collect();
    let name = project.item(sid).map(|i| i.name.clone()).unwrap_or_default();
    let q = project.sequence_mut(sid)?;
    let mut v1: Vec<_> = q.video_tracks.first()?.items.iter().map(|c| (c.id, c.link, c.item, c.start, c.duration, c.source_in, c.speed)).collect();
    v1.sort_by_key(|c| c.3);
    let near = |a: Tick, b: Tick| (a - b).abs() <= Tick::from_seconds_f64(0.05);
    let (mut cursor, mut k, mut moves, mut at) = (Tick::ZERO, 0, vec![], vec![]);
    for (clip, link, item, start, dur, src_in, speed) in v1 {
        let (start, dur) = if let Some((len, short)) = lens.get(&item) {
            let was = changed.filter(|c| c.0 == item).map_or(*len, |c| c.1);
            let d = if src_in == Tick::ZERO && speed == 1.0 && near(dur, was) { *len } else { dur };
            let asked = starts.get(k).copied().unwrap_or(if k == 0 { 0.0 } else { cursor.seconds() + gap });
            k += 1;
            let t = Tick::from_seconds_f64(asked).max(cursor);
            at.push(format!("\"{short}\" {:.1}-{:.1}", t.seconds(), (t + d).seconds()));
            (t, d)
        } else if Some(item) == pad
            && let Some(l) = length
        {
            ((Tick::from_seconds_f64(l) - dur).max(cursor), dur)
        } else {
            (start.max(cursor), dur)
        };
        cursor = start + dur;
        moves.push((clip, link, start, dur));
    }
    for t in q.video_tracks.iter_mut().chain(q.audio_tracks.iter_mut()) {
        for c in t.items.iter_mut() {
            if let Some(m) = moves.iter().find(|m| m.0 == c.id || (m.1.is_some() && m.1 == c.link)) {
                (c.start, c.duration) = (m.2, m.3);
            }
        }
    }
    Some(format!("review timeline \"{name}\" ({}) laid out again: {} s; {:.1} s long", sid.0, at.join(", "), q.duration().seconds()))
}

/// The spacing of evenly spaced starts (two or more, sorted, all steps equal within 0.05 s); None otherwise.
fn grid_step(starts: &[f64]) -> Option<f64> {
    let d = starts.get(1)? - starts.first()?;
    (d > 0.5 && starts.windows(2).all(|w| (w[1] - w[0] - d).abs() <= 0.05)).then_some(d)
}

/// Reply lines: of several "review timeline ... laid out again" lines for one review (each step of a call lays it
/// out), only the last stays.
pub fn last_layouts(lines: &mut Vec<String>) {
    let key = |l: &str| l.trim_start().starts_with("review timeline ").then(|| l.split(" laid out again").next().map(str::to_string)).flatten();
    let mut i = 0;
    while i < lines.len() {
        match key(&lines[i]) {
            Some(k) if lines[i + 1..].iter().any(|l| key(l).as_ref() == Some(&k)) => {
                lines.remove(i);
            }
            _ => i += 1,
        }
    }
}

/// Gives sequence `seq` its caption track made of the captions of the shorts nested on it (one implementation:
/// [`crate::caption_edits::make_nest_copy`], which caption edits also keep up to date). Returns the count.
fn nest_captions(s: &mut Session, seq: ItemId) -> usize {
    crate::caption_edits::make_nest_copy(std::sync::Arc::make_mut(&mut s.project), seq)
}

/// Short `id` was edited on its own (not through shorts.make) and is nested on another timeline (a review timeline
/// made by shorts.make or one placed by hand): whole-short nests follow its new length (the clips after them stay
/// where they are; a review timeline made by shorts.make is laid out again) and a review's caption copy is made
/// again. Returns the lines for the reply (a review laid out again).
pub(crate) fn follow_short_edit(s: &mut Session, id: ItemId, old: assembly_time::Tick) -> Vec<String> {
    let nested = s
        .project
        .sequences()
        .filter(|i| i.id != id)
        .any(|i| s.project.sequence(i.id).is_some_and(|q| q.video_tracks.iter().flat_map(|t| t.items.iter()).any(|c| c.item == id)));
    if !nested {
        return vec![];
    }
    let lines = if s.project.sequence(id).is_some_and(|q| q.duration() != old) {
        fit_nests(s, id, old).into_iter().filter(|l| l.starts_with("review timeline")).collect()
    } else {
        vec![]
    };
    refresh_nest_captions(s, id);
    s.bump();
    lines
}

/// After short `id` changed: every timeline that nests it and carries a nest caption track gets that track remade.
fn refresh_nest_captions(s: &mut Session, id: ItemId) {
    let on: Vec<ItemId> = s
        .project
        .sequences()
        .filter(|i| i.id != id)
        .filter(|i| {
            s.project.sequence(i.id).is_some_and(|q| {
                q.caption_tracks.iter().any(|t| t.name == crate::caption_edits::NEST_CAPTIONS)
                    && q.video_tracks.iter().flat_map(|t| t.items.iter()).any(|c| c.item == id)
            })
        })
        .map(|i| i.id)
        .collect();
    for q in on {
        nest_captions(s, q);
    }
}

/// The review timeline made earlier for `item`'s shorts (the newest): a sequence with the nest caption track (or the
/// layout shorts.make keeps, when its captions were remade) that nests a short of `item`. Sequences in `skip` (the
/// shorts just made) are not one.
fn review_of(s: &Session, item: ItemId, skip: &[u64]) -> Option<ItemId> {
    let media = crate::transcript::media_item(s, item)?;
    let short_of_item = |id: ItemId| {
        s.project
            .sequence(id)
            .and_then(|q| q.video_tracks.first())
            .is_some_and(|t| !t.items.is_empty() && t.items.iter().all(|c| crate::transcript::media_item(s, c.item) == Some(media)))
    };
    s.project
        .sequences()
        .filter(|i| !skip.contains(&i.id.0))
        .filter(|i| {
            s.project.sequence(i.id).is_some_and(|q| {
                (q.caption_tracks.iter().any(|t| t.name == crate::caption_edits::NEST_CAPTIONS) || i.metadata.contains_key(REVIEW_LAYOUT))
                    && q.video_tracks.iter().flat_map(|t| t.items.iter()).any(|c| short_of_item(c.item))
            })
        })
        .map(|i| i.id)
        .max_by_key(|id| id.0)
}

/// Chat reads `item` off its "Looking at" line, which names a timeline clip. Clip and item ids come from one
/// project counter, so an id that is no project item but a clip (open sequence first) means that clip's item.
fn clip_or_item(s: &Session, id: ItemId) -> ItemId {
    if s.project.item(id).is_some() {
        return id;
    }
    let clip = assembly_project::ClipId(id.0);
    s.active_sequence().into_iter().chain(s.project.sequences().filter_map(|it| it.as_sequence())).find_map(|q| q.find_item(clip)).map_or(id, |(_, c)| c.item)
}

fn shorts_make(s: &mut Session, p: &Value) -> Result<Value> {
    let item = u64_p(p, "item").map(ItemId).ok_or_else(|| bad(SHORTS, "need `item` (the long video, with its transcript)"))?;
    let item = clip_or_item(s, item);
    let picks = p
        .get("picks")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty() && a.len() <= 30)
        .ok_or_else(|| bad(SHORTS, "need `picks`: 1-30 of {from: \"first words\" | seconds, to: \"last words\" | seconds, title?: \"hook\"}"))?;
    let (pieces, plays): (Vec<_>, Vec<_>) = picks.iter().enumerate().map(|(i, k)| pick_pieces(s, item, k, i)).collect::<Result<Vec<_>>>()?.into_iter().unzip();
    // each short's whole source span (a short of several pieces: first to last, the gaps taken out after)
    let ranges: Vec<(f64, f64)> = pieces.iter().map(|v| (v[0].0, v[v.len() - 1].1)).collect();
    let captions = captions_p(p, SHORTS)?;
    let focus = match p.get("focus") {
        None => json!("speaker"),
        Some(Value::String(f)) if f == "speaker" || f == "auto" => json!(f),
        Some(Value::String(f)) if f == "center" || f == "centre" => Value::Null,
        Some(v @ Value::Array(_)) => v.clone(),
        Some(v) => return Err(bad(SHORTS, format!("`focus` is \"speaker\", \"center\" or [x, y] source px, not {v}"))),
    };
    // the review timeline: gap between shorts, or fixed `starts`; `length` pads it with black to that length
    // (`review: {at?, gap?, length?}` or `review: true` is the same, the way callers guess it)
    let review = match p.get("review") {
        Some(Value::Bool(true)) => Some(json!({"reviewTimeline": {}})),
        Some(r @ Value::Object(_)) => Some(json!({"reviewTimeline": r})),
        _ => None,
    };
    let review_p = match review.as_ref().or(p.get("layout")) {
        None => None,
        Some(Value::String(l)) if l == "separate" => None,
        Some(l) => {
            let r = l
                .get("reviewTimeline")
                .filter(|r| r.is_object())
                .ok_or_else(|| bad(SHORTS, "`layout` is \"separate\" or {reviewTimeline: {gap?: seconds, starts?: [seconds], length?: seconds}}"))?;
            let starts: Vec<f64> =
                r.get("starts").or(r.get("at")).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_f64).filter(|x| *x >= 0.0).collect();
            let gap = r.get("gap").and_then(Value::as_f64).unwrap_or(2.0).clamp(0.0, 60.0);
            Some((gap, starts, r.get("length").and_then(Value::as_f64).filter(|x| *x > 0.0)))
        }
    };
    let end_card = p.get("endCard").filter(|v| v.is_object()).cloned();
    let style = str_p(p, "style");
    let hook_secs = f64_p(p, "hookSeconds").unwrap_or(3.0).clamp(1.0, 10.0);
    // captions clear of every app's buttons unless a platform is named
    let zone = str_p(p, "safeZone").unwrap_or("all");
    safe_caption_y(zone, SHORTS)?;
    let size = match str_p(p, "aspect").unwrap_or("9:16") {
        "4:5" => (1080, 1350),
        "1:1" => (1080, 1080),
        _ => (1080, 1920),
    };
    let replace = p.get("replace") != Some(&json!(false));
    let mut notes: Vec<String> = vec![];
    let r = crate::podcast_sources::atomic(s, "Make Shorts", |work| {
        let mut shorts = vec![];
        let mut made_ids: Vec<u64> = vec![];
        for (i, (pick, (start, end))) in picks.iter().zip(&ranges).enumerate() {
            let mut q = json!({"item": item.0, "start": start, "end": end, "aspect": p.get("aspect").cloned().unwrap_or(json!("9:16"))});
            let given = str_p(pick, "name").map(str::to_string);
            let mut name = given.clone().unwrap_or_else(|| format!("Short {}", i + 1));
            // a short of the same moment is rebuilt in place, not made twice
            let old = match replace.then(|| same_short(work, item, size, (*start, *end), &made_ids)).flatten() {
                Some(id) => {
                    let was = work.project.item(id).map(|x| x.name.clone()).unwrap_or_default();
                    // it keeps its name unless the pick gives one (a rebuilt "Short 2" stayed "Short 1" before)
                    if given.is_none() && !was.is_empty() {
                        name = was.clone();
                    }
                    let len = clear_short(work, id, &name)?;
                    q["into"] = json!(id.0);
                    q["at"] = json!(0.0);
                    Some((id, was, len))
                }
                None => None,
            };
            // a new short never takes the name of one made earlier ("Short 1" again on a later call): the next free number
            if old.is_none() && given.is_none() {
                let taken = |n: &str| work.project.sequences().any(|it| it.name == n);
                let mut k = i + 1;
                while taken(&name) {
                    k += 1;
                    name = format!("Short {k}");
                }
            }
            q["name"] = json!(name);
            for k in ["sentenceStart", "snap"] {
                if let Some(v) = p.get(k) {
                    q[k] = v.clone();
                }
            }
            // pieces played in another order: the opening is the piece listed first, as picked (the sentence-start rule
            // would add the line before the first piece of the source, which no longer opens the short)
            if plays[i].is_some() && p.get("sentenceStart").is_none() {
                q["sentenceStart"] = json!(false);
            }
            if !focus.is_null() {
                q["focus"] = focus.clone();
            }
            match &captions {
                None => q["captions"] = json!(false),
                Some(preset) => {
                    let c = caption_call(preset.as_deref(), p);
                    for (k, v) in c.as_object().into_iter().flatten() {
                        q[if k == "preset" { "captions" } else { k.as_str() }] = v.clone();
                    }
                }
            }
            let made = work.execute("sequence.makeShort", q)?;
            made_ids.extend(made["sequence"].as_u64());
            // a short of several pieces: the source between them comes out (joins snapped and crossfaded like any cut)
            if pieces[i].len() > 1 {
                let s0 = made["source"][0].as_f64().unwrap_or(*start);
                let gaps: Vec<Value> = pieces[i]
                    .windows(2)
                    .filter(|w| w[1].0 > w[0].1 + 0.05)
                    .map(|w| json!({"from": (w[0].1 - s0).max(0.0), "to": (w[1].0 - s0).max(0.0)}))
                    .collect();
                if !gaps.is_empty() {
                    work.execute("sequence.rippleDelete", json!({"ranges": gaps}))?;
                }
                // listed in another order: the pieces move into it (clips, framing, captions with them)
                if let Some(play) = &plays[i] {
                    play_in_order(work, &pieces[i], play, s0)?;
                }
            }
            if made["captions"].as_u64().unwrap_or(0) > 0 {
                // clear of the faces and inside the platform's safe zone, as drawn (the check flags them otherwise)
                work.execute("captions.position", json!({"at": "auto", "platform": zone}))?;
            }
            // the start may have moved to a sentence start, the edges to whole words and clean points: the cards go
            // by the short as cut
            let start = made["source"][0].as_f64().unwrap_or(*start);
            let end = &made["source"][1].as_f64().unwrap_or(*end);
            let seconds = work.active_sequence().map_or(end - start, |q| q.duration().seconds());
            let mut placed = vec![];
            if let Some(title) = str_p(pick, "title").map(str::trim).filter(|t| !t.is_empty()) {
                let d = hook_secs.min(seconds);
                graphic(work, "graphics.make.title", json!({"title": title, "start": 0, "duration": d, "position": "top"}), style, &mut notes)?;
                placed.push(format!("hook 0-{d:.1}s"));
            }
            if let Some(card) = &end_card {
                // after the last word, so no caption or speech runs under it
                let d = card.get("duration").and_then(Value::as_f64).unwrap_or(3.0).clamp(1.0, 10.0);
                let mut c = card.clone();
                c["duration"] = json!(d);
                c["start"] = json!(seconds);
                graphic(work, "graphics.make.endCard", c, style, &mut notes)?;
                placed.push(format!("end card {seconds:.1}-{:.1}s", seconds + d));
            }
            let said = plays[i].as_ref().map(|_| crate::transcript::sequence_words(work).iter().map(|w| w.text.clone()).collect::<Vec<_>>().join(" "));
            let text = said.as_deref().unwrap_or_else(|| made["text"].as_str().unwrap_or(""));
            // makeShort already ran qc.sequence on the picture and captions; the cards are laid out inside the
            // safe area by construction, and a second qc pass would double the run time on long sources
            let mut findings: Vec<String> = made["findings"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
            // (a short of several pieces: the length makeShort measured is the whole span, before the gaps came out)
            if pieces[i].len() > 1 {
                findings.retain(|f| !f.starts_with("Length:"));
            }
            if made["captions"].as_u64().unwrap_or(0) > 0 {
                // the captions moved after makeShort's check: check their placement again (cheap: captions only)
                findings.retain(|f| !f.contains("interface"));
                let qc = work.execute("qc.captions", json!({}))?;
                let n = qc["findings"].as_array().into_iter().flatten().filter(|f| f["kind"] == "safeZone" || f["kind"] == "offscreen").count();
                if n > 0 {
                    findings.push(format!("Captions: {n} edge(s) in the app interface (qc.captions lists them)"));
                }
            }
            let total = work.active_sequence().map_or(seconds, |q| q.duration().seconds());
            // after the cards: the nests follow the short as finished
            let replaced = match &old {
                Some((id, was, len)) => {
                    let on = fit_nests(work, *id, *len);
                    refresh_nest_captions(work, *id);
                    let on = if on.is_empty() { String::new() } else { format!("; {}", on.join("; ")) };
                    json!(format!("replaces \"{was}\" (same moment; rebuilt in place, same sequence{on}; replace: false keeps both)"))
                }
                None => Value::Null,
            };
            let mut short = json!({
                "sequence": made["sequence"], "seconds": r2(total), "source": [r2(start), r2(*end)],
                "first": words_at(text, 6, false), "last": words_at(text, 6, true),
                "captions": made["captions"], "placed": placed, "findings": compact(findings, 4),
            });
            let asked: f64 = pieces[i].iter().map(|p| p.1 - p.0).sum();
            if pieces[i].len() > 1 && (total - asked).abs() >= 0.5 {
                short["asked"] = json!(r2(asked));
            } else if pieces[i].len() == 1 && ((*end - start) - (*end - ranges[i].0)).abs() >= 0.5 {
                short["asked"] = json!(r2(*end - ranges[i].0));
            }
            if !replaced.is_null() {
                short["replaced"] = replaced;
            }
            shorts.push(short);
        }
        let mut review = Value::Null;
        // a review timeline made earlier for this video's shorts is the one: never a second one
        let earlier = review_of(work, item, &made_ids);
        if let (Some((gap, starts, length)), None) = (&review_p, earlier) {
            let first = shorts[0]["sequence"].as_u64().unwrap_or(0);
            let (w, h, fps) = work
                .project
                .sequence(ItemId(first))
                .map(|q| (q.settings.width, q.settings.height, q.settings.frame_rate.num as f64 / q.settings.frame_rate.den.max(1) as f64))
                .unwrap_or((1080, 1920, 30.0));
            let seq = work.execute("file.newSequence", json!({"name": "Shorts review", "width": w, "height": h, "fps": fps}))?["sequence"].clone();
            let mut t = 0.0;
            let mut end = 0.0f64;
            let mut at = vec![];
            for (i, sh) in shorts.iter().enumerate() {
                // a fixed start, unless the short before still plays there
                if let Some(x) = starts.get(i) {
                    t = x.max(end);
                }
                work.execute("timeline.place", json!({"item": sh["sequence"], "track": "V1", "seconds": t, "insert": false}))?;
                at.push(r2(t));
                end = t + sh["seconds"].as_f64().unwrap_or(0.0);
                t = end + gap;
            }
            // black after the last short, so the timeline runs `length` (made even when the shorts run past it: once
            // they are cut shorter, the review is laid out again and the black ends at `length`)
            let mut lay = json!({"gap": gap, "starts": starts, "length": length});
            if let Some(len) = *length {
                let d = (len - end).clamp(0.1, 1.0);
                let blk = work.execute("file.newBlackVideo", json!({"seconds": d}))?["item"].clone();
                work.execute("timeline.place", json!({"item": blk, "track": "V1", "seconds": (len - d).max(end), "durationSeconds": d}))?;
                lay["pad"] = blk;
            }
            if let Some(id) = seq.as_u64().map(ItemId) {
                // the layout is kept, so the review follows its shorts when they change ([`relay_review`])
                let project = std::sync::Arc::make_mut(&mut work.project);
                if let Some(it) = project.item_mut(id) {
                    it.metadata.insert(REVIEW_LAYOUT.into(), lay.to_string());
                }
            }
            let n = seq.as_u64().map_or(0, |id| nest_captions(work, ItemId(id)));
            review = json!({"sequence": seq, "starts": at, "captions": n});
        } else if let Some(rv) = earlier {
            // each new short goes on it (a rebuilt one is already there): at its asked `review.at` (one per pick, or
            // one per new short), else at the end; `review.length` moves the black pad; the others stay as they are
            let fresh: Vec<(usize, u64, f64)> = shorts
                .iter()
                .enumerate()
                .filter(|(_, sh)| sh["replaced"].is_null())
                .filter_map(|(i, sh)| Some((i, sh["sequence"].as_u64()?, sh["seconds"].as_f64().unwrap_or(0.0))))
                .collect();
            let asked: &[f64] = review_p.as_ref().map_or(&[], |r| &r.1);
            let length = review_p.as_ref().and_then(|r| r.2);
            let mut at = vec![];
            if !fresh.is_empty() || length.is_some() {
                let project = std::sync::Arc::make_mut(&mut work.project);
                let mut lay = project.item(rv).and_then(|it| serde_json::from_str::<Value>(it.metadata.get(REVIEW_LAYOUT)?).ok());
                let pad = lay.as_ref().and_then(|l| l["pad"].as_u64()).map(ItemId);
                let seqs: std::collections::HashSet<ItemId> = project.sequences().map(|i| i.id).collect();
                let v1 = project.sequence(rv).and_then(|q| q.video_tracks.first()).map(|t| t.items.clone()).unwrap_or_default();
                let mut shorts_at: Vec<f64> = v1.iter().filter(|c| seqs.contains(&c.item)).map(|c| c.start.seconds()).collect();
                shorts_at.sort_by(f64::total_cmp);
                let mut end = v1.iter().filter(|c| seqs.contains(&c.item)).map(|c| c.end().seconds()).fold(0.0, f64::max);
                // after the last clip, the black pad included (straight after it), else the usual gap after a short
                let mut t = v1.iter().max_by_key(|c| c.end()).map_or(0.0, |c| c.end().seconds() + if seqs.contains(&c.item) { 2.0 } else { 0.0 });
                // shorts on evenly spaced starts (the layout's, else where they sit): a new one takes the next slot
                let mut kept: Vec<f64> = lay.as_ref().and_then(|l| l["starts"].as_array()).into_iter().flatten().filter_map(Value::as_f64).collect();
                kept.sort_by(f64::total_cmp);
                let grid = grid_step(if kept.is_empty() { &shorts_at } else { &kept });
                let mut slot = if kept.is_empty() { &shorts_at } else { &kept }.iter().copied().fold(0.0, f64::max);
                // (x, the slot it asked for: the layout keeps the slot, so it goes back there once the shorts before it shrink)
                let place: Vec<(u64, f64, f64)> = fresh
                    .iter()
                    .enumerate()
                    .map(|(j, (i, id, secs))| {
                        let want = if asked.len() == picks.len() { asked.get(*i) } else { asked.get(j) };
                        let want = want.copied().or_else(|| grid.map(|d| slot + d));
                        let x = want.map_or(t, |a| a.max(end));
                        slot = want.unwrap_or(x);
                        end = x + secs;
                        t = end + 2.0;
                        (*id, r2(x), r2(slot))
                    })
                    .collect();
                // a review of fixed length grows by whole slots to hold them (unless the call gave a length)
                let length = length.or_else(|| {
                    let (d, l) = (grid?, lay.as_ref()?["length"].as_f64()?);
                    let last = place.iter().map(|p| p.2).fold(0.0, f64::max);
                    (last + d > l + 0.01).then(|| r2(last + d))
                });
                // the pad goes after the new shorts (the review lays it out again below), so none lands on it
                if let Some(q) = project.sequence_mut(rv)
                    && let Some(c) = q.video_tracks.first_mut().and_then(|tr| tr.items.iter_mut().find(|c| Some(c.item) == pad))
                {
                    c.start = c.start.max(assembly_time::Tick::from_seconds_f64(end + 1.0));
                }
                let back = work.state.active_sequence;
                work.state.active_sequence = Some(rv);
                for (id, x, _) in &place {
                    work.execute("timeline.place", json!({"item": id, "track": "V1", "seconds": x, "insert": false}))?;
                    at.push(*x);
                }
                work.state.active_sequence = back;
                // its layout keeps these starts too (fixed starts, or the asked ones), and the asked length
                if let Some(l) = lay.as_mut() {
                    let st = l["starts"].as_array().cloned().unwrap_or_default();
                    if !st.is_empty() || !asked.is_empty() {
                        let mut st: Vec<Value> = if st.is_empty() { shorts_at.iter().map(|x| json!(x)).collect() } else { st };
                        st.extend(place.iter().map(|p| json!(p.2)));
                        l["starts"] = json!(st);
                    }
                    if let Some(len) = length {
                        l["length"] = json!(len);
                    }
                    let project = std::sync::Arc::make_mut(&mut work.project);
                    if let Some(it) = project.item_mut(rv) {
                        it.metadata.insert(REVIEW_LAYOUT.into(), l.to_string());
                    }
                    // the black pad (moved out of the way above) goes back to its place at `length`
                    if pad.is_some() {
                        relay_review(project, rv, None);
                    }
                }
                // its copy of the shorts' captions follows; captions made on it by hand are left as they are
                let copy = work.project.sequence(rv).is_some_and(|q| q.caption_tracks.iter().any(|t| t.name == crate::caption_edits::NEST_CAPTIONS));
                let n = if copy { json!(nest_captions(work, rv)) } else { Value::Null };
                let name = work.project.item(rv).map(|i| i.name.clone()).unwrap_or_default();
                let long = work.project.sequence(rv).map_or(0.0, |q| q.duration().seconds());
                review = json!({"sequence": rv.0, "name": name, "added": at, "slots": place.iter().map(|p| p.2).collect::<Vec<_>>(), "captions": n, "seconds": r2(long)});
            }
        }
        Ok(json!({"shorts": shorts, "review": review}))
    })?;
    let open = r["review"]["starts"].is_array().then(|| r["review"]["sequence"].as_u64()).flatten().or_else(|| r["shorts"][0]["sequence"].as_u64());
    if let Some(id) = open {
        s.events.push(crate::Event::OpenSequence(ItemId(id)));
    }
    let mut r = r;
    if r["review"].is_null() {
        r.as_object_mut().map(|o| o.remove("review"));
    }
    let mut report: Vec<String> = r["shorts"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(i, sh)| {
            let asked = sh["asked"].as_f64().map(|a| format!(" (asked {a}s)")).unwrap_or_default();
            let replaced = sh["replaced"].as_str().map(|r| format!(" ({r})")).unwrap_or_default();
            // the short's own name (a later call's first short is "Short 4", not "Short 1")
            let name = sh["sequence"].as_u64().and_then(|id| s.project.item(ItemId(id))).map_or_else(|| format!("Short {}", i + 1), |it| it.name.clone());
            let head = format!(
                "{name} = sequence {}{replaced}: {}s{asked} (source {}-{}), {} captions, \"{} ...{}\"",
                sh["sequence"],
                sh["seconds"],
                sh["source"][0],
                sh["source"][1],
                sh["captions"],
                sh["first"].as_str().unwrap_or(""),
                sh["last"].as_str().unwrap_or("")
            );
            line(head, &sh["placed"], &sh["findings"])
        })
        .collect();
    // first: how many shorts this call made (one per `shorts` entry; an entry of several pieces is one short)
    let all = r["shorts"].as_array().cloned().unwrap_or_default();
    let named = |f: &dyn Fn(&Value) -> bool| -> Vec<String> {
        all.iter().filter(|sh| f(sh)).filter_map(|sh| s.project.item(ItemId(sh["sequence"].as_u64()?)).map(|it| format!("\"{}\"", it.name))).collect()
    };
    let (new, rebuilt) = (named(&|sh| sh["replaced"].is_null()), named(&|sh| !sh["replaced"].is_null()));
    let parts = pieces.iter().map(Vec::len).max().unwrap_or(1);
    let head = match (all.len(), parts) {
        (1, n) if n > 1 => Some(format!("1 short from {n} pieces")),
        _ if new.len() < 2 => None,
        _ => Some(format!(
            "{} new shorts ({}), one per `shorts` entry{}{}",
            new.len(),
            new.join(", "),
            if rebuilt.is_empty() { String::new() } else { format!("; {} rebuilt in place ({})", rebuilt.len(), rebuilt.join(", ")) },
            if parts == 1 && new.len() > 1 { "; one short of several pieces: {\"keep\":[{from,to},...]}" } else { "" }
        )),
    };
    if let Some(h) = head {
        report.insert(0, h);
    }
    if let Some(rv) = r.get("review").filter(|rv| rv["added"].as_array().is_some_and(|a| a.is_empty())) {
        report.push(format!("Review timeline \"{}\" (sequence {}) kept, now {} s long", rv["name"].as_str().unwrap_or(""), rv["sequence"], rv["seconds"]));
    } else if let Some(rv) = r.get("review").filter(|rv| rv.get("added").is_some()) {
        let names: Vec<String> = r["shorts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|sh| sh["replaced"].is_null())
            .filter_map(|sh| s.project.item(ItemId(sh["sequence"].as_u64()?)).map(|it| format!("\"{}\"", it.name)))
            .collect();
        let caps = match rv["captions"].as_u64() {
            Some(n) => format!("its caption track shows the shorts' {n} captions"),
            None => "its own captions (made on it, not a copy of the shorts') are unchanged: caption it again to include the new short".into(),
        };
        let kept = r["shorts"].as_array().into_iter().flatten().all(|sh| sh["replaced"].is_null());
        let kept = if kept { "; the other shorts stay as they were" } else { "" };
        // a short pushed past its slot (the one before still plays there) goes back to it once that one ends in time
        let at: Vec<String> = rv["added"]
            .as_array()
            .into_iter()
            .flatten()
            .zip(rv["slots"].as_array().into_iter().flatten())
            .map(|(x, slot)| match (x.as_f64(), slot.as_f64()) {
                (Some(a), Some(b)) if a > b + 0.05 => format!("{a} (its slot {b} s, taken once the short before ends there)"),
                _ => x.to_string(),
            })
            .collect();
        report.push(format!(
            "Added {} at {} s on review timeline \"{}\" (sequence {}), now {} s long{kept}; {caps}",
            names.join(", "),
            at.join(", "),
            rv["name"].as_str().unwrap_or(""),
            rv["sequence"],
            rv["seconds"],
        ));
    } else if let Some(rv) = r.get("review") {
        report.push(format!(
            "Review timeline = sequence {}: shorts start at {} s; its own caption track shows the shorts' {} captions (nested captions do not show through nests)",
            rv["sequence"], rv["starts"], rv["captions"]
        ));
    }
    report.extend(notes.iter().cloned());
    r["report"] = json!(report);
    if !notes.is_empty() {
        r["notes"] = json!(notes);
    }
    Ok(r)
}

// ---------------------------------------------------------------- episode.make

/// The speaker name a `lowerThirds[].speaker` means: a 0-based number (as transcripts number them) or a name.
fn speaker_name(s: &Session, item: Option<ItemId>, v: &Value) -> Option<String> {
    if let Some(n) = v.as_u64() {
        let t = item.and_then(|i| crate::transcript::media_item(s, i)).and_then(|m| s.project.transcripts.get(&m));
        return Some(t.and_then(|t| t.speakers.get(n as usize)).map_or_else(|| format!("Speaker {}", n + 1), |sp| sp.name.clone()));
    }
    v.as_str().map(str::to_string)
}

/// Sequence time of a source moment: the first sequence word at or after `secs` in its transcript.
fn seq_time_of_source(s: &Session, words: &[tx::SeqWord], secs: f64) -> Option<f64> {
    words
        .iter()
        .find(|w| {
            crate::transcript::media_item(s, w.item)
                .and_then(|m| s.project.transcripts.get(&m))
                .and_then(|t| t.words.get(w.index))
                .is_some_and(|sw| sw.end.seconds() > secs)
        })
        .map(|w| w.start.seconds())
}

/// A stretch of off-air talk to drop: sequence seconds, source seconds, what it is.
struct Drop {
    at: (f64, f64),
    source: (f64, f64),
    kind: &'static str,
    why: String,
}

/// Off-air talk in the active sequence (asides off the call, answers started again), minus any stretch a
/// `keep` source second falls in. Each runs from its first word to just before the first word kept.
fn off_air_drops(s: &Session, keep: &[f64]) -> Vec<Drop> {
    let words = crate::transcript::sequence_words(s);
    let said: Vec<crate::talk::Said> =
        words.iter().map(|w| crate::talk::Said { text: &w.text, start: w.start, end: w.end, speaker: w.speaker.as_deref() }).collect();
    let source = |w: &tx::SeqWord, end: bool| {
        crate::transcript::media_item(s, w.item)
            .and_then(|m| s.project.transcripts.get(&m))
            .and_then(|t| t.words.get(w.index))
            .map_or(0.0, |x| if end { x.end.seconds() } else { x.start.seconds() })
    };
    crate::talk::off_air(&said)
        .into_iter()
        .filter_map(|o| {
            let first = words.get(o.from)?;
            let last = words.get(o.to.checked_sub(1)?)?;
            let src = (source(first, false), source(last, true));
            if keep.iter().any(|k| *k >= src.0 - 0.5 && *k <= src.1 + 0.5) {
                return None;
            }
            // from the first word to a breath before the next kept one (never into a kept word)
            let a = crate::talk::lead_in(&said, o.from);
            let b = words.get(o.to).map_or(last.end, |_| crate::talk::lead_in(&said, o.to).max(a));
            (b > a).then(|| Drop { at: (a.seconds(), b.seconds()), source: src, kind: o.kind, why: o.why })
        })
        .collect()
}

fn episode_make(s: &mut Session, p: &Value) -> Result<Value> {
    let program = u64_p(p, "program");
    let cameras: Vec<u64> = p.get("cameras").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_u64).collect()).unwrap_or_default();
    if program.is_none() && cameras.is_empty() {
        return Err(bad(EPISODE, "need `program` (the recording with the transcript) and/or `cameras` (one per person)"));
    }
    let tr_item = u64_p(p, "transcript").or(program).or(cameras.first().copied()).map(ItemId);
    // the clean-cut pause rules by class (true), or pauses over the seconds given
    let pauses = match p.get("removePauses") {
        None | Some(Value::Bool(true)) => Some(json!(true)),
        Some(Value::Bool(false)) | Some(Value::Null) => None,
        Some(v) => Some(json!({"minSeconds": v.as_f64().filter(|x| *x > 0.0).ok_or_else(|| bad(EPISODE, "`removePauses` is seconds or false"))?})),
    };
    let fillers = !matches!(p.get("removeFillers"), Some(Value::Bool(false)));
    let off_air = !matches!(p.get("removeOffAir"), Some(Value::Bool(false)));
    let keep_off_air: Vec<f64> = match p.get("keepOffAir") {
        None | Some(Value::Null) => vec![],
        Some(Value::Array(a)) => a.iter().map(|v| v.as_f64().ok_or_else(|| bad(EPISODE, "`keepOffAir` is a list of source seconds"))).collect::<Result<_>>()?,
        Some(_) => return Err(bad(EPISODE, "`keepOffAir` is a list of source seconds (any second inside a dropped stretch keeps it)")),
    };
    let name = str_p(p, "name").unwrap_or("Episode").to_string();
    let style = str_p(p, "style");
    let mut notes: Vec<String> = vec![];
    let r = crate::podcast_sources::atomic(s, "Make Episode", |work| {
        let mut out = json!({});
        // the plain cut first: off-air talk is found while the pauses around it are still there
        let single = cameras.is_empty() || (program.is_none() && cameras.len() == 1);
        if single {
            let item = program.or(cameras.first().copied()).unwrap_or(0);
            out["sequence"] = work.execute("sequence.fromTranscript", json!({"item": item, "name": name}))?["sequence"].clone();
        } else {
            let items: Vec<u64> = program.into_iter().chain(cameras.iter().copied()).collect();
            let mc = work.execute("clip.createMulticam", json!({"items": items, "method": "audio", "audio": "camera1"}))?;
            if mc["reliable"] == json!(false) {
                notes.push("Sync: clip.createMulticam says the audio match is not reliable; check a frame".into());
            }
            let mut sw = json!({"minShot": 2, "sideBySide": {"when": "quickExchange"}, "name": name});
            if let Some(t) = tr_item {
                sw["transcript"] = json!(t.0);
            }
            for (k, v) in p.get("switch").and_then(Value::as_object).into_iter().flatten() {
                sw[k] = v.clone();
            }
            let r = work.execute("multicam.autoSwitch", sw)?;
            out["sequence"] = r["sequence"].clone();
            out["cameras"] = r["percent"].clone();
            out["switches"] = r["switches"].clone();
        }
        let drops = if off_air { off_air_drops(work, &keep_off_air) } else { vec![] };
        if (pauses.is_some() || fillers || !drops.is_empty()) && !crate::transcript::sequence_words(work).is_empty() {
            let mut c = json!({"fillers": fillers});
            if let Some(x) = &pauses {
                c["pauses"] = x.clone();
            }
            if !drops.is_empty() {
                c["remove"] = json!(drops.iter().map(|d| json!({"start": d.at.0, "end": d.at.1})).collect::<Vec<_>>());
            }
            let cut = work.execute("sequence.cutList", c)?;
            out["removedSeconds"] = cut["removedSeconds"].clone();
        }
        if !drops.is_empty() {
            out["offAir"] = json!(
                drops
                    .iter()
                    .map(|d| json!({"kind": d.kind, "source": [r2(d.source.0), r2(d.source.1)], "seconds": r2(d.at.1 - d.at.0), "why": d.why}))
                    .collect::<Vec<_>>()
            );
        }
        let length = work.active_sequence().map(|q| q.duration().seconds()).unwrap_or(0.0);
        let words = crate::transcript::sequence_words(work);
        let mut placed: Vec<String> = vec![];
        let mut intro_end: f64 = 0.0;
        if let Some(intro) = p.get("intro").filter(|v| v.is_object()) {
            // a full-frame title card (the end-card layout: backdrop, title, its subtitle under it)
            let d = intro.get("duration").and_then(Value::as_f64).unwrap_or(3.0);
            let mut q = intro.clone();
            q["start"] = json!(0);
            q["duration"] = json!(d);
            q["label"] = json!("Intro");
            graphic(work, "graphics.make.endCard", q, style, &mut notes)?;
            intro_end = d;
            placed.push(format!("intro 0.0s: {}", str_p(intro, "title").unwrap_or("")));
        }
        // one lower third at a time: each waits for the intro and the one before it
        let mut free = 0.0f64;
        for (i, lt) in p.get("lowerThirds").and_then(Value::as_array).into_iter().flatten().enumerate() {
            let who = lt.get("speaker").and_then(|v| speaker_name(work, tr_item, v));
            let first = who.as_ref().and_then(|n| words.iter().find(|w| w.speaker.as_deref().is_some_and(|x| x.eq_ignore_ascii_case(n))));
            let at = match (first, lt.get("at").and_then(Value::as_f64)) {
                (_, Some(t)) => t,
                (Some(w), None) => w.start.seconds(),
                (None, None) => {
                    let known: Vec<String> = words.iter().filter_map(|w| w.speaker.clone()).fold(vec![], |mut v, n| {
                        if !v.contains(&n) {
                            v.push(n);
                        }
                        v
                    });
                    return Err(bad(EPISODE, format!("lowerThirds[{i}]: speaker {:?} never talks; the speakers are {known:?} (or 0-based numbers)", who)));
                }
            };
            let d = lt.get("duration").and_then(Value::as_f64).unwrap_or(5.0);
            let at = at.max(intro_end + 0.5).max(free).min((length - d).max(0.0));
            free = at + d + 0.5;
            let mut q = json!({"name": lt.get("name").cloned().unwrap_or(Value::Null), "start": at, "duration": d});
            if let Some(t) = lt.get("title") {
                q["title"] = t.clone();
            }
            graphic(work, "graphics.make.lowerThird", q, style, &mut notes)?;
            placed.push(format!("lower third {at:.1}s: {}", str_p(lt, "name").unwrap_or("")));
        }
        for (i, ch) in p.get("chapters").and_then(Value::as_array).into_iter().flatten().enumerate() {
            let at = match ch.get("at") {
                Some(Value::String(q)) => tx::search(&words, q).first().map(|r| words[r.start].start.seconds()),
                Some(v) => v.as_f64().and_then(|x| seq_time_of_source(work, &words, x)),
                None => None,
            }
            .ok_or_else(|| bad(EPISODE, format!("chapters[{i}]: `at` (a quote or source seconds) is not in the edited episode")))?;
            let d = ch.get("duration").and_then(Value::as_f64).unwrap_or(2.5);
            let q = json!({"title": ch.get("title").cloned().unwrap_or(Value::Null), "start": at, "duration": d, "label": "Chapter"});
            graphic(work, "graphics.make.endCard", q, style, &mut notes)?;
            placed.push(format!("chapter {at:.1}s: {}", str_p(ch, "title").unwrap_or("")));
        }
        if let Some(card) = p.get("endCard").filter(|v| v.is_object()) {
            // after the last word, so the goodbye is heard in full
            let mut c = card.clone();
            c["start"] = json!(length);
            c.as_object_mut().map(|o| o.entry("duration").or_insert(json!(5)));
            graphic(work, "graphics.make.endCard", c, style, &mut notes)?;
            placed.push(format!("end card {length:.1}s: {}", str_p(card, "title").unwrap_or("")));
        }
        let mut findings = vec![];
        qc_findings(work, &mut findings)?;
        out["seconds"] = json!(r2(work.active_sequence().map_or(length, |q| q.duration().seconds())));
        out["first"] = json!(words.iter().take(8).map(|w| w.text.as_str()).collect::<Vec<_>>().join(" "));
        out["placed"] = json!(placed);
        out["findings"] = compact(findings, 6);
        Ok(out)
    })?;
    if let Some(id) = r["sequence"].as_u64() {
        s.events.push(crate::Event::OpenSequence(ItemId(id)));
    }
    let mut r = r;
    let mut head = format!("Episode = sequence {}: {}s", r["sequence"], r["seconds"]);
    if !r["cameras"].is_null() {
        head += &format!(", {} switches, cameras {}", r["switches"], r["cameras"]);
    }
    if !r["removedSeconds"].is_null() {
        head += &format!(", {:.1}s of pauses/fillers removed", r["removedSeconds"].as_f64().unwrap_or(0.0));
    }
    let mut report = vec![line(head, &json!([]), &r["findings"])];
    for d in r["offAir"].as_array().into_iter().flatten() {
        report.push(format!(
            "dropped {} (source {}-{} s, {} s): {}; to put it back: keepOffAir: [{}]",
            d["kind"].as_str().unwrap_or(""),
            d["source"][0],
            d["source"][1],
            d["seconds"],
            d["why"].as_str().unwrap_or(""),
            d["source"][0]
        ));
    }
    report.extend(r["placed"].as_array().into_iter().flatten().filter_map(Value::as_str).map(|p| format!("placed {p}")));
    report.extend(notes.iter().cloned());
    r["report"] = json!(report);
    if !notes.is_empty() {
        r["notes"] = json!(notes);
    }
    Ok(r)
}

// ---------------------------------------------------------------- social.finish

fn social_finish(s: &mut Session, p: &Value) -> Result<Value> {
    let captions = captions_p(p, SOCIAL)?;
    let zone = str_p(p, "safeZone").unwrap_or("all");
    // the preset already sits clear of every app's bars; an explicit platform moves the captions for it
    let y = str_p(p, "safeZone").map(|z| safe_caption_y(z, SOCIAL)).transpose()?;
    let style = str_p(p, "style");
    let hook = match p.get("hook") {
        Some(Value::String(t)) => Some(json!({"title": t})),
        Some(v @ Value::Object(_)) => Some(v.clone()),
        None | Some(Value::Null) => None,
        Some(v) => return Err(bad(SOCIAL, format!("`hook` is the hook text or {{title, subtitle?, duration?}}, not {v}"))),
    };
    let mut notes: Vec<String> = vec![];
    let r = crate::podcast_sources::atomic(s, "Finish For Social", |work| {
        if let Some(seq) = u64_p(p, "sequence") {
            work.execute("sequence.open", json!({"item": seq}))?;
        }
        let seq = work.state.active_sequence.map(|i| i.0);
        let (w, h, length, had) = {
            let q = work.active_sequence().ok_or(crate::EngineError::NoSequence)?;
            (q.settings.width, q.settings.height, q.duration().seconds(), !q.caption_tracks.is_empty())
        };
        if w > h {
            notes.push("Frame: this sequence is landscape; social.finish is for vertical cuts (sequence.makeShort / shorts.make first)".into());
        }
        let mut placed: Vec<String> = vec![];
        let mut n = 0;
        match &captions {
            Some(_) if had => notes.push("Captions: kept the sequence's own captions (captions.applyPreset to restyle)".into()),
            Some(preset) => {
                if crate::transcript::sequence_words(work).is_empty() {
                    notes.push("Captions: none, nothing in this sequence has a transcript (transcript.import first)".into());
                } else {
                    n = work.execute("transcript.createCaptions", caption_call(preset.as_deref(), p))?["captions"].as_u64().unwrap_or(0);
                }
            }
            None => {}
        }
        if n > 0 || had {
            if let Some(y) = y {
                set_caption_y(work, y)?;
            }
            placed.push(format!("captions ({n} new), clear of the {zone} buttons"));
        }
        if let Some(mut q) = hook {
            let d = q.get("duration").and_then(Value::as_f64).unwrap_or(3.0).min(length.max(0.5));
            q["start"] = json!(0);
            q["duration"] = json!(d);
            q.as_object_mut().map(|o| o.entry("position").or_insert(json!("top")));
            graphic(work, "graphics.make.title", q.clone(), style, &mut notes)?;
            placed.push(format!("hook 0-{d:.1}s: {}", str_p(&q, "title").unwrap_or("")));
        }
        if let Some(card) = p.get("endCard").filter(|v| v.is_object()) {
            // after the last frame of the cut, so no caption or speech runs under it
            let d = card.get("duration").and_then(Value::as_f64).unwrap_or(3.0).clamp(1.0, 10.0);
            let mut c = card.clone();
            c["duration"] = json!(d);
            c["start"] = json!(length);
            graphic(work, "graphics.make.endCard", c, style, &mut notes)?;
            placed.push(format!("end card {length:.1}-{:.1}s: {}", length + d, str_p(card, "title").unwrap_or("")));
        }
        let mut findings = vec![];
        qc_findings(work, &mut findings)?;
        let total = work.active_sequence().map_or(length, |q| q.duration().seconds());
        Ok(json!({"sequence": seq, "seconds": r2(total), "placed": placed, "findings": compact(findings, 6)}))
    })?;
    let mut r = r;
    let mut report = vec![line(format!("Finished sequence {}: {}s", r["sequence"], r["seconds"]), &r["placed"], &r["findings"])];
    report.extend(notes.iter().cloned());
    r["report"] = json!(report);
    if !notes.is_empty() {
        r["notes"] = json!(notes);
    }
    Ok(r)
}

pub(crate) fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: SHORTS,
            label: "Make Shorts",
            menu: &[],
            shortcut: None,
            params: r##"{item: the long video (with its transcript), picks: [{from: "first words"|source s, to: "last words"|source s, title?: "hook text" (big, top, first 3 s), name?} | {keep: [{from, to}, ...] (one short of several pieces, played in the order listed), title?, name?}] (1-30), aspect?: "9:16"|"4:5"|"1:1", focus?: "speaker" (default: cut at each camera change, each shot framed on whoever moves most: the talker)|"auto" (Reframe follows the subject)|"center"|[x,y] source px, captions?: preset id|false (default: phrases of up to 6 words, large, one key word in colour), captionStyle?: {captions.setStyle fields or captions.setLook fields: "active", "key", "y"...}, highlight?: bool|"#rrggbb" (light the spoken word), safeZone?: "tiktok"|"reels"|"shorts"|"all" (default all), hookSeconds?: 3, endCard?: {title, lines?, duration?} (3 s after the last word), style?: "Clean"|"Boxed"|"Serif" (graphics look; default the project's, else Clean), layout?: "separate"|{reviewTimeline: {gap?: s (2), starts?: [s] (fixed start of each short), length?: s (black after the last short up to it)}} (the review timeline nests the shorts and gets its own caption track: their captions, same style; later calls add their new shorts to that review timeline, never a second one (at review.at, else at its end; review.length moves its black end), captions included; when a short changes length the review is laid out again: asked starts kept, none overlapping, black to `length`), review?: {at?: [s], gap?, length?} | true (= layout.reviewTimeline), sentenceStart?: bool (default true: each short opens on a sentence start, forward to the next one when it stands alone, else back with the line before (at most 4 s) when the opening leans on it; the report gives the length vs the asked one; false keeps the asked start), replace?: bool (default true: a pick of the same moment as an existing short rebuilds that short in place, same sequence, nests follow its length; false makes a second one)} -> {report: [one line per short], shorts: [{sequence, seconds, asked? (s, when the opening changed the length), replaced?, source, first, last (words), captions, placed, findings}], review?: {sequence, starts (a new review timeline) | added (starts of the shorts added to the earlier one), name, seconds, captions}}; ordinary sequences, one Undo"##,
            enabled: always,
            run: shorts_make,
            journal: true,
        },
        CommandSpec {
            id: EPISODE,
            label: "Make Episode",
            menu: &[],
            shortcut: None,
            params: r##"{program?: the full recording (its transcript, speaker-labelled), cameras?: [one camera item per person] (synced to program by audio, cut to whoever talks), transcript?: item (default program), removePauses?: s|false (default: the clean-cut pause rules by class, see sequence.fromTranscript), removeFillers?: bool (default true), removeOffAir?: bool (default true: drops talk that is not part of the conversation (an aside to someone off the call: "one second", "be right back"; an answer started again after an interruption) and lists each in report/offAir), keepOffAir?: [source s] (keeps the dropped stretch that second falls in), intro?: {title, subtitle?, duration?} (full-frame card, 3 s), lowerThirds?: [{speaker: 0-based number|name, name, title?}] (at their first words), chapters?: [{at: "quote"|source s, title}] (full-frame cards, 2.5 s), endCard?: {title, lines?}, switch?: {multicam.autoSwitch fields}, style?: "Clean"|"Boxed"|"Serif", name?} -> {report: [lines], sequence, seconds, cameras (% each), switches, removedSeconds, offAir?: [{kind, source: [s, s], seconds, why}], first (words), placed: ["lower third 12.3s: Name", ...], findings}; one Undo"##,
            enabled: always,
            run: episode_make,
            journal: true,
        },
        CommandSpec {
            id: SOCIAL,
            label: "Finish For Social",
            menu: &[],
            shortcut: None,
            params: r##"{sequence?: id (default the open one), captions?: preset id|false (default: phrases of up to 6 words, large, one key word in colour; kept if the sequence has captions), captionStyle?: {captions.setStyle fields}, safeZone?: "tiktok"|"reels"|"shorts"|"all" (default all: captions clear of every app's buttons), hook?: "text"|{title, subtitle?, duration?} (big, top, first 3 s), endCard?: {title, lines?, duration?} (3 s after the cut), style?: "Clean"|"Boxed"|"Serif"} -> {report, sequence, seconds, placed, findings}; one Undo"##,
            enabled: always,
            run: social_finish,
            journal: true,
        },
    ]
}
