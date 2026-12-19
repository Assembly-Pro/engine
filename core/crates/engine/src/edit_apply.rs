//! What a revision changed, as a few lines of text (the CLI's `apply`: run a script, save, report).
//!
//! [`before`] keeps the project as it was; after the change [`report`] writes the cut list
//! (`cutlist.json`) and the deliverable's facts (`deliverable.json`) to an output folder, re-renders
//! only the remembered stills (`file.exportStills`) whose picture changed, and says what changed: the
//! length, the source ranges removed and added with their words (for a hand cut of 1-3 ranges, also what each
//! join now says: `join now: "...last words" | "first words..."`), picture changes, captions, and only
//! the problems the change itself created (a word cut into at a new join, black between pieces, a
//! sliver, a range past a source's end). It never audits the whole cut (`sequence.cutCheck` does).

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use assembly_project::{ItemId, ItemKind, Project};
use assembly_time::Tick;
use serde_json::{Value, json};

use crate::cut_check::{self, CutList, Scope, Seg, tc};
use crate::{EngineError, Result, Session};

/// The project before a change.
pub struct Before {
    project: Arc<Project>,
}

/// Remember the project as it is now (cheap: the project is shared, not copied).
pub fn before(s: &Session) -> Before {
    Before { project: s.project.clone() }
}

/// An earlier state of the project (an undo step, an older copy of the file) to compare against.
pub(crate) fn before_from(project: Arc<Project>) -> Before {
    Before { project }
}

/// Where the report writes and which sequence it reads.
#[derive(Clone, Debug, Default)]
pub struct Opts {
    /// Folder for `cutlist.json` and `deliverable.json` (absolute; must be an approved folder).
    pub out: Option<PathBuf>,
    /// The sequence to report on (default: the active one after the change).
    pub sequence: Option<ItemId>,
}

fn hash_of(v: impl Hash) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    v.hash(&mut h);
    h.finish()
}

fn json_hash<T: serde::Serialize>(v: &T) -> u64 {
    hash_of(serde_json::to_string(v).unwrap_or_default())
}

/// What the picture of `seq` at `t` is made of (clips, their source frame, effects, graphic
/// content), as one number: equal numbers = the same picture.
pub(crate) fn picture_sig(p: &Project, seq: ItemId, t: Tick, items: &mut HashMap<ItemId, u64>) -> u64 {
    let Some(q) = p.sequence(seq) else { return 0 };
    let mut parts: Vec<(usize, u64, i64, u64, u64)> = Vec::new();
    for (vi, tr) in q.video_tracks.iter().enumerate().filter(|(_, tr)| tr.enabled) {
        for c in tr.items.iter().filter(|c| c.enabled && c.start <= t && t < c.end()) {
            let src = ((c.source_in.seconds() + (t - c.start).seconds() * c.speed) * 100.0).round() as i64;
            let content = *items.entry(c.item).or_insert_with(|| {
                let own = match p.item(c.item).map(|i| &i.kind) {
                    // the file it reads: a relink to another file is another picture
                    Some(ItemKind::Media(m)) => json_hash(&m.media),
                    None => 0,
                    Some(k) => json_hash(k),
                };
                // a graphic's text and look live in `podcast_graphics`, not in its item
                hash_of((own, p.podcast_graphics.get(&c.item).map(json_hash)))
            });
            parts.push((vi, c.item.0, src, json_hash(&c.effects), content));
        }
    }
    hash_of(parts)
}

/// Captions and frame settings: when these change every still changes.
pub(crate) fn global_sig(p: &Project, seq: ItemId) -> u64 {
    p.sequence(seq).map_or(0, |q| hash_of((json_hash(&q.caption_tracks), json_hash(&q.settings))))
}

/// `{source: [(in, out, timeline start)]}`, merged; only heard pieces unless `all`.
fn spans(segs: &[Seg], all: bool) -> Vec<(ItemId, String, Vec<(f64, f64, f64)>)> {
    let mut out: Vec<(ItemId, String, Vec<(f64, f64, f64)>)> = Vec::new();
    for s in segs.iter().filter(|s| all || s.audio) {
        let r = (s.src_in.min(s.src_out), s.src_in.max(s.src_out), s.start);
        match out.iter_mut().find(|o| o.0 == s.item) {
            Some(o) => o.2.push(r),
            None => out.push((s.item, s.source.clone(), vec![r])),
        }
    }
    for o in &mut out {
        o.2.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut m: Vec<(f64, f64, f64)> = Vec::new();
        for &(a, b, t) in &o.2 {
            match m.last_mut() {
                Some(l) if a <= l.1 + 0.05 => l.1 = l.1.max(b),
                _ => m.push((a, b, t)),
            }
        }
        o.2 = m;
    }
    out
}

/// Parts of `a`'s ranges that `b` does not cover, at least 0.3 s: `(item, source, in, out, timeline)`.
fn minus(a: &[(ItemId, String, Vec<(f64, f64, f64)>)], b: &[(ItemId, String, Vec<(f64, f64, f64)>)]) -> Vec<(ItemId, String, f64, f64, f64)> {
    let mut res = Vec::new();
    for (item, src, ra) in a {
        let rb: &[(f64, f64, f64)] = b.iter().find(|o| o.0 == *item).map_or(&[], |o| &o.2);
        for &(x0, y0, t) in ra {
            let mut cur = vec![(x0, y0)];
            for &(c, d, _) in rb {
                let mut next = Vec::new();
                for (x, y) in cur {
                    if d <= x || c >= y {
                        next.push((x, y));
                    } else {
                        if c > x {
                            next.push((x, c));
                        }
                        if d < y {
                            next.push((d, y));
                        }
                    }
                }
                cur = next;
            }
            res.extend(cur.into_iter().filter(|(x, y)| y - x >= 0.3).map(|(x, y)| (*item, src.clone(), x, y, t + (x - x0))));
        }
    }
    res.sort_by(|a, b| a.4.total_cmp(&b.4));
    res
}

/// An output folder inside an approved folder (the project folder, the CLI's working folder,
/// Settings > Project & Media), made if missing.
fn out_dir(s: &Session, d: &Path) -> Result<PathBuf> {
    if !d.is_absolute() || d.components().any(|c| c == std::path::Component::ParentDir) {
        return Err(EngineError::Other(format!("{}: the output folder must be an absolute path without `..`", d.display())));
    }
    let roots = crate::media_import::approved_roots(s);
    let existing = d.ancestors().find(|a| a.exists()).unwrap_or(d);
    crate::media_import::resolve_any(&existing.to_string_lossy(), &roots).map_err(EngineError::Other)?;
    std::fs::create_dir_all(d).map_err(|e| EngineError::Other(format!("{}: {e}", d.display())))?;
    Ok(d.to_path_buf())
}

fn write_json(s: &Session, path: &Path, v: &Value) -> Result<()> {
    let text = serde_json::to_string_pretty(v).map_err(|e| EngineError::Other(e.to_string()))?;
    s.services.write_file(&path.to_string_lossy(), text.as_bytes()).map_err(|e| EngineError::Other(format!("{}: {e}", path.display())))
}

/// `cutlist.json` and `deliverable.json` (its other keys are kept) in `dir`.
pub(crate) fn write_out(s: &Session, dir: &Path, seq: ItemId, list: &CutList) -> Result<()> {
    let dir = out_dir(s, dir)?;
    write_json(s, &dir.join("cutlist.json"), &list.to_json())?;
    let dpath = dir.join("deliverable.json");
    let mut d = std::fs::read(&dpath).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).filter(Value::is_object).unwrap_or_else(|| json!({}));
    d["duration_s"] = json!((list.duration * 1000.0).round() / 1000.0);
    d["width"] = json!(list.size.0);
    d["height"] = json!(list.size.1);
    d["fps"] = json!(list.fps);
    d["sequence"] = json!(seq.0);
    if let Some(p) = s.path.as_deref() {
        let rel = pathdiff(Path::new(p), dir.parent().unwrap_or(&dir));
        if d.get("project").is_none() {
            d["project"] = json!(rel);
        }
        if d.get("open_with").is_none() {
            d["open_with"] = json!(format!("open {rel} in the editor, sequence \"{}\"", list.name));
        }
    }
    write_json(s, &dpath, &d)
}

/// `p` relative to `base` when it is inside it, else `p` as given.
fn pathdiff(p: &Path, base: &Path) -> String {
    p.strip_prefix(base).unwrap_or(p).to_string_lossy().into_owned()
}

/// Re-render the remembered stills of `seq` whose picture changed (all when captions or the frame
/// changed, missing files too). One line, or none when no stills are remembered.
fn stills(s: &mut Session, b: &Before, seq: ItemId, existed: bool) -> Result<Vec<String>> {
    const CMD: &str = "file.exportStills";
    let Some(req) = crate::qc::delivered(s, crate::qc::remembered(s, seq)) else { return Ok(vec![]) };
    if req.get("sequences").and_then(Value::as_array).is_some_and(|a| a.len() > 1) {
        return Ok(vec!["stills: remembered for several sequences together, not re-rendered (file.exportStills again=true)".into()]);
    }
    let Some(q) = s.project.sequence(seq) else { return Ok(vec![]) };
    let mut times = crate::qc::seconds_list(&req, "times", CMD)?.unwrap_or_default();
    times.extend(crate::qc::picked_markers(q, &req, CMD)?.iter().map(|m| m.start));
    times.sort();
    times.dedup();
    let length = q.duration();
    // pastEnd "last" (file.exportStills): a time past the end is the last frame, under its own name
    let last = req.get("pastEnd").and_then(Value::as_str) == Some("last") && length > Tick::ZERO;
    let last_frame = q.settings.frame_rate.snap(length - q.settings.frame_rate.frame_duration());
    let past: Vec<Tick> = if last { vec![] } else { times.iter().copied().filter(|t| *t >= length).collect() };
    let at = |t: Tick| if t >= length { last_frame } else { t };
    if !last {
        times.retain(|t| *t < length);
    }
    let sw = q.settings.width.max(1);
    let width = req.get("size").and_then(Value::as_u64).filter(|w| (16..=u64::from(sw)).contains(w)).map_or(crate::qc::STILL_WIDTH.min(sw), |w| w as u32);
    let dir = crate::qc::stills_dir(s, req.get("dir").and_then(Value::as_str))?;
    let name =
        crate::keyboard::sanitize(req.get("name").and_then(Value::as_str).unwrap_or_else(|| s.project.item(seq).map_or("Sequence", |i| i.name.as_str())));
    let all = !existed || global_sig(&b.project, seq) != global_sig(&s.project, seq);
    let (mut old_items, mut new_items) = (HashMap::new(), HashMap::new());
    let mut todo = Vec::new();
    for (i, &t) in times.iter().enumerate() {
        let file = match req.get("pattern").and_then(Value::as_str) {
            Some(pat) => crate::qc::still_name(pat, &name, t.seconds(), i + 1, 1)?,
            None => format!("{name}-{:08.2}s.png", t.seconds()),
        };
        let path = dir.join(file);
        // a last-frame still follows the end: a new length is a new frame
        let end_moved = t >= length && b.project.sequence(seq).map(|q| q.duration()) != Some(length);
        if all || end_moved || !path.exists() || picture_sig(&b.project, seq, at(t), &mut old_items) != picture_sig(&s.project, seq, at(t), &mut new_items) {
            todo.push((t, path));
        }
    }
    let opts = assembly_render::RenderOptions { scale: width as f32 / sw as f32, captions: true, ..Default::default() };
    let jobs: Vec<crate::qc::FrameJob> = todo.iter().map(|(t, _)| (seq, at(*t), opts)).collect();
    for ((_, path), (w, h, rgba)) in todo.iter().zip(crate::qc::render_frames(s, &jobs)) {
        crate::qc::write_png(s, path, rgba, w as u32, h as u32)?;
    }
    let mut lines = Vec::new();
    let list = |v: &[Tick]| v.iter().take(12).map(|t| format!("{:.1}", t.seconds())).collect::<Vec<_>>().join(", ");
    if !todo.is_empty() {
        let ts: Vec<Tick> = todo.iter().map(|x| x.0).collect();
        lines.push(format!("stills: re-rendered {} of {} ({}) in {}", todo.len(), times.len(), list(&ts), dir.display()));
    } else if !times.is_empty() {
        lines.push(format!("stills: none changed ({} kept)", times.len()));
    }
    if !past.is_empty() {
        lines.push(format!("stills past the end ({:.1} s), not rendered: {}", length.seconds(), list(&past)));
    }
    Ok(lines)
}

/// Problems in `after` that `before` did not have: a word cut into at a new join, black between
/// pieces, a sliver, a range past a source's end.
fn new_problems(s: &Session, b: &Before, seq: ItemId, before: &CutList, after: &CutList) -> Vec<cut_check::Issue> {
    let old_joins = cut_check::join_keys(s, &before.segs);
    let old_structure: HashSet<String> = cut_check::structure_issues(s, &b.project, seq, &before.segs).into_iter().map(|i| i.key).collect();
    let (_, issues) = cut_check::check(s, seq, &after.segs, &Scope { cuts_only: true, skip_joins: old_joins });
    issues
        .into_iter()
        .filter_map(|mut i| match i.kind {
            "join" if i.word_cut => {
                // only the word cuts: pauses, clicks and tight gaps are left to the editor
                let (head, parts) = i.msg.split_once(": ").unwrap_or(("", i.msg.as_str()));
                let words: Vec<&str> = parts.split("; ").filter(|p| cut_check::WORD_CUT.iter().any(|w| p.contains(w))).collect();
                i.msg = format!("{head}: {}", words.join("; "));
                Some(i)
            }
            "structure" if !old_structure.contains(&i.key) => Some(i),
            _ => None,
        })
        .collect()
}

/// The endings this change cut: for each piece of the timeline (pieces = stretches with at least 1 s
/// of nothing heard between them, e.g. each short on a review timeline; else the whole sequence),
/// whether its last spoken word before the change is gone now. The end of a piece is usually its
/// payoff, so this is said plainly, with the words that went, and how to shorten without it.
fn lost_endings(s: &Session, before: &[Seg], removed: &[(ItemId, String, f64, f64, f64)]) -> Vec<(f64, String)> {
    let mut heard: Vec<&Seg> = before.iter().filter(|g| g.audio).collect();
    heard.sort_by(|a, b| a.start.total_cmp(&b.start));
    let mut pieces: Vec<Vec<&Seg>> = Vec::new();
    let mut end = f64::NEG_INFINITY;
    for g in heard {
        if pieces.is_empty() || g.start > end + 1.0 {
            pieces.push(Vec::new());
        }
        end = end.max(g.end);
        if let Some(p) = pieces.last_mut() {
            p.push(g);
        }
    }
    let mut m = cut_check::Media::new(s);
    let mut out = Vec::new();
    for piece in &pieces {
        // the last word heard in the piece: the latest-ending piece of footage with words in it
        let mut by_end = piece.clone();
        by_end.sort_by(|a, b| b.end.total_cmp(&a.end));
        let last = by_end.iter().find_map(|g| {
            let w = m.words(g.item)?;
            let x = w.words_in(g.src_in.min(g.src_out), g.src_in.max(g.src_out)).last().map(|x| (x.s + x.e) / 2.0)?;
            Some((g.item, x))
        });
        let Some((item, mid)) = last else { continue };
        let Some(r) = removed.iter().find(|r| r.0 == item && r.2 <= mid && mid <= r.3) else { continue };
        let Some(w) = m.words(item) else { continue };
        let ws: Vec<&str> = w.words_in(r.2, r.3).iter().map(|x| x.text.as_str()).collect();
        let text = if ws.len() <= 60 { ws.join(" ") } else { format!("... {}", ws[ws.len() - 60..].join(" ")) };
        out.push((
            r.4,
            format!(
                "this cut the piece's ending (its last {:.1} s of speech), so it no longer ends on \"{text}\". The end is usually the payoff: unless the user asked to cut the end, shorten from the middle instead (sequence.tighten with from/to and protect, or one of its options) and keep this ending",
                r.3 - r.2
            ),
        ));
    }
    out
}

/// The report after a change (see the module docs). `Err` only when nothing can be read.
pub fn report(s: &mut Session, b: &Before, o: &Opts) -> Result<Vec<String>> {
    let open = o.sequence.or(s.state.active_sequence).ok_or(EngineError::NoSequence)?;
    // the deliverable stays the deliverable: an edit inside a sequence nested on it (a short on its review timeline)
    // reports and writes that one
    let delivered = o.sequence.is_none().then_some(o.out.as_ref()).flatten().and_then(|d| out_dir(s, d).ok()).and_then(|d| {
        let v: Value = serde_json::from_slice(&std::fs::read(d.join("deliverable.json")).ok()?).ok()?;
        v["sequence"].as_u64().map(ItemId)
    });
    let seq = delivered
        .filter(|d| *d != open && s.project.sequence(*d).is_some_and(|q| q.video_tracks.iter().flat_map(|t| t.items.iter()).any(|c| c.item == open)))
        .unwrap_or(open);
    let after = cut_check::cut_list(&s.project, seq).ok_or_else(|| EngineError::Other(format!("item {} is not a sequence", seq.0)))?;
    let before = cut_check::cut_list(&b.project, seq);
    let mut lines = Vec::new();
    if let Some(dir) = &o.out {
        write_out(s, dir, seq, &after)?;
        lines.push(format!("wrote {} and deliverable.json ({} pieces)", dir.join("cutlist.json").display(), after.segs.len()));
    }
    if seq != open {
        let name = |id: ItemId| s.project.item(id).map(|i| i.name.clone()).unwrap_or_default();
        lines.push(format!("deliverable \"{}\" ({}) nests the edited \"{}\": reported as a whole", name(seq), seq.0, name(open)));
    }
    // a stills problem (a folder no longer approved, a bad remembered request) never hides the diff
    match stills(s, b, seq, before.is_some()) {
        Ok(l) => lines.extend(l),
        Err(e) => lines.push(format!("stills skipped: {e}")),
    }
    let Some(before) = before else {
        lines.push(format!("new sequence \"{}\" ({}): {}, {} pieces", after.name, seq.0, tc(after.duration), after.segs.len()));
        return Ok(lines);
    };
    lines.extend(diff(s, b, seq, &before, &after));
    Ok(lines)
}

/// What a join on `seq` says now: the last words before timeline second `t` and the first ones from it.
fn join_words(s: &Session, seq: ItemId, t: f64) -> Option<String> {
    let q = s.project.sequence(seq)?;
    let mut words = assembly_edit::transcript::sequence_words(q, &s.project.transcripts);
    if words.is_empty() {
        words = crate::transcript::words_through_nests(&s.project, q, 0);
    }
    if words.is_empty() {
        return None;
    }
    let at = Tick::from_seconds_f64(t) - Tick::from_seconds_f64(0.05);
    let k = words.partition_point(|w| w.start < at);
    let text = |ws: &[assembly_edit::transcript::SeqWord]| ws.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ");
    let (a, z) = (k.saturating_sub(6), (k + 6).min(words.len()));
    let before = if k == 0 { "(start)".to_string() } else { format!("\"{}{}\"", if a > 0 { "..." } else { "" }, text(&words[a..k])) };
    let after = if k == words.len() { "(end)".to_string() } else { format!("\"{}{}\"", text(&words[k..z]), if z < words.len() { "..." } else { "" }) };
    Some(format!("    join now: {before} | {after}"))
}

/// What changed in `seq` from `b` (`before` = its cut list then) to now (`after`): length, source ranges
/// removed / added with their words, picture and caption changes, and only the new problems.
pub(crate) fn diff(s: &Session, b: &Before, seq: ItemId, before: &CutList, after: &CutList) -> Vec<String> {
    let mut lines = Vec::new();
    lines.push(format!(
        "length {} -> {} ({:+.1} s), {} -> {} pieces",
        tc(before.duration),
        tc(after.duration),
        after.duration - before.duration,
        before.segs.len(),
        after.segs.len()
    ));
    let (a, z) = (spans(&before.segs, false), spans(&after.segs, false));
    let (removed, added) = (minus(&a, &z), minus(&z, &a));
    for (item, src, x, y, t) in removed.iter().take(5) {
        lines.push(format!("  - removed {src} {x:.2}-{y:.2} (was at {}){}", tc(*t), cut_check::said(s, *item, *x, *y)));
        // a hand cut (a few ranges): what the join says now, so checking it needs no transcript read
        if removed.len() <= 3
            && let Some(j) = join_words(s, seq, *t)
        {
            lines.push(j);
        }
    }
    if removed.len() > 5 {
        lines.push(format!("  - ... {} more removed ranges, {:.1} s", removed.len() - 5, removed[5..].iter().map(|r| r.3 - r.2).sum::<f64>()));
    }
    for (item, src, x, y, t) in added.iter().take(5) {
        lines.push(format!("  + added {src} {x:.2}-{y:.2} at {}{}", tc(*t), cut_check::said(s, *item, *x, *y)));
    }
    if added.len() > 5 {
        lines.push(format!("  + ... {} more added ranges, {:.1} s", added.len() - 5, added[5..].iter().map(|r| r.3 - r.2).sum::<f64>()));
    }
    let (pa, pz) = (spans(&before.segs, true), spans(&after.segs, true));
    let moved: Vec<_> = minus(&pz, &pa).into_iter().filter(|x| !added.iter().any(|y| x.0 == y.0 && (x.2 - y.2).abs() < 0.05)).collect();
    for (_, src, x, y, t) in moved.iter().take(3) {
        lines.push(format!("  ~ picture now {src} {x:.2}-{y:.2} at {}", tc(*t)));
    }
    let captions = s.project.sequence(seq).map(|q| json_hash(&q.caption_tracks)) != b.project.sequence(seq).map(|q| json_hash(&q.caption_tracks));
    if removed.is_empty() && added.is_empty() && moved.is_empty() {
        lines.push(format!("  no change to what is heard or seen from the sources{}", if captions { " (captions changed)" } else { "" }));
    } else if captions {
        lines.push("  captions changed".into());
    }
    let mut new: Vec<(&str, f64, String)> = new_problems(s, b, seq, before, after).into_iter().map(|i| (i.kind, i.t, i.msg)).collect();
    new.extend(lost_endings(s, &before.segs, &removed).into_iter().map(|(t, msg)| ("ending", t, msg)));
    if new.is_empty() {
        lines.push("check: no new problems from this change".into());
    } else {
        lines.push(format!("check: {} new problem(s) from this change:", new.len()));
        lines.extend(new.iter().take(6).map(|(kind, t, msg)| format!("  {kind} at {}: {msg}", tc(*t))));
    }
    lines
}

/// The one-call change as an engine command, for every caller that has no CLI script: the live app's
/// control port, the MCP server and Chat (`do edit.apply`). Same steps as the CLI's `apply`.
pub const APPLY: &str = "edit.apply";

/// One line of an `edit.apply`: `["id", {params}]` or `{"id", "params"}`. Missing params = `{}`.
pub fn line(v: &Value) -> Option<(&str, Value)> {
    let (id, params) = match v {
        Value::Array(a) if (1..=2).contains(&a.len()) => (a[0].as_str()?, a.get(1)),
        Value::Object(o) => (o.get("id")?.as_str()?, o.get("params")),
        _ => return None,
    };
    Some((id, params.filter(|p| !p.is_null()).cloned().unwrap_or_else(|| json!({}))))
}

pub(crate) fn commands() -> Vec<crate::commands::CommandSpec> {
    vec![crate::commands::CommandSpec {
        id: APPLY,
        label: "Apply a Change",
        menu: &[],
        shortcut: None,
        params: r#"{"lines":[array] (the change: one ["command.id", {params}] per command, in order),"save":bool? (save the project after; that rewrites the project note),"out":path? (folder for cutlist.json + deliverable.json),"sequence":id? (the sequence to report on; default the active one)} -> {applied, saved, report:[lines], text}: one change in one call. Every line is checked first; nothing changes unless every line works (a failing line says why, the call and the params it takes); one Undo step. The report: length before -> after, source ranges removed / added with their words, picture and caption changes, remembered stills re-rendered when their picture changed, and only the new problems the change made (word cuts at new joins, black, slivers)"#,
        enabled: crate::commands::always,
        run: apply,
        journal: true,
    }]
}

fn bad(msg: impl Into<String>) -> EngineError {
    EngineError::BadParams { cmd: APPLY.into(), msg: msg.into() }
}

fn apply(s: &mut Session, p: &Value) -> Result<Value> {
    let raw = p.get("lines").and_then(Value::as_array).filter(|l| !l.is_empty()).ok_or_else(|| bad("need `lines`: [[\"command.id\", {params}], ...]"))?;
    let save = p.get("save").and_then(Value::as_bool).unwrap_or(false);
    if save && s.path.is_none() {
        return Err(bad("the project was never saved: save it once (File > Save As), or leave out `save`"));
    }
    // the report's sequence: checked before anything runs (else the change was made, then the report failed)
    if let Some(q) = p.get("sequence").and_then(Value::as_u64)
        && s.project.sequence(ItemId(q)).is_none()
    {
        return Err(bad(format!("sequence {q} does not exist (`project.inspect` lists the sequences); nothing changed")));
    }
    // every line is checked before any runs
    let mut lines = Vec::with_capacity(raw.len());
    for (n, v) in raw.iter().enumerate().map(|(i, v)| (i + 1, v)) {
        let (id, params) = line(v).ok_or_else(|| bad(format!("line {n}: expected [\"command.id\", {{params}}], got {v}")))?;
        let spec = crate::commands::find(id).ok_or_else(|| bad(format!("line {n}: there is no command `{id}` (command.list finds it)")))?;
        if spec.id == APPLY {
            return Err(bad(format!("line {n}: an edit.apply line cannot be another edit.apply")));
        }
        match crate::param_check::check(spec.params, &params) {
            Err(msg) => return Err(bad(format!("line {n} `{id}`: {msg}; it takes {}", spec.params))),
            // a typo'd key would be ignored silently: refuse it before anything runs (`clips`/`clip`/`items` select, `snap` is the snap switch)
            Ok(w) => {
                if let Some(w) = w.iter().find(|w| w.contains("did you mean") && !["`clip`", "`clips`", "`items`", "`snap`"].iter().any(|k| w.contains(k))) {
                    return Err(bad(format!("line {n} `{id}`: {w}; it takes {}", spec.params)));
                }
            }
        }
        lines.push((spec, params));
    }
    let before = before(s);
    let (undo_len, journal_len) = (s.history.undo.len(), s.journal.len());
    let mut shown = Vec::new();
    // lines a command asks to be shown to the user as they are (`relay`, e.g. tighten's options)
    let mut relay: Vec<String> = Vec::new();
    for (n, (spec, params)) in lines.iter().enumerate().map(|(i, l)| (i + 1, l)) {
        // each line runs as a call from outside (selection from `clips`, param checks, snap), as the CLI's lines do
        let depth = std::mem::replace(&mut s.exec_depth, 0);
        let r = s.execute(spec.id, params.clone());
        s.exec_depth = depth;
        match r {
            Ok(v) => {
                crate::project_note::remember_call(s, spec.id, params);
                let mut sum = v.get("summary").or_else(|| v.get("message")).and_then(Value::as_str).map(str::to_string).unwrap_or_default();
                if sum.chars().count() > 120 {
                    sum = sum.chars().take(117).collect::<String>() + "...";
                }
                shown.push(format!("  {} {sum}", spec.id).trim_end().to_string());
                relay.extend(v.get("relay").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(|l| format!("  {l}")));
            }
            // returning the error rolls every earlier line back (Session::execute keeps the project as it was)
            Err(e) => {
                s.journal.truncate(journal_len);
                return Err(EngineError::Other(format!(
                    "line {n} `{}` failed: {e}\n  the call: [\"{}\", {params}]\n  params it takes: {}\nnothing changed (the lines before it were undone); fix line {n} and send the same edit.apply again",
                    spec.id, spec.id, spec.params
                )));
            }
        }
    }
    // the whole change is one Undo step
    let pushed = s.history.undo.len().saturating_sub(undo_len);
    if pushed > 1 {
        s.history.squash_last(pushed, &format!("Apply ({} commands)", lines.len()));
    }
    let mut report_lines = vec![format!("applied {} line(s)", lines.len())];
    report_lines.extend(shown.into_iter().take(6));
    if lines.len() > 6 {
        report_lines.push(format!("  ... {} more", lines.len() - 6));
    }
    crate::job_commands::last_layouts(&mut relay);
    report_lines.extend(relay);
    let mut saved = false;
    if save {
        let depth = std::mem::replace(&mut s.exec_depth, 0);
        let r = s.execute("file.save", json!({}));
        s.exec_depth = depth;
        match r {
            Ok(_) => {
                saved = true;
                report_lines.push(format!("saved {} (and its project note)", s.path.as_deref().unwrap_or_default()));
            }
            Err(e) => report_lines.push(format!("not saved: {e} (the change is made; save it from the app)")),
        }
    }
    let opts = Opts { out: p.get("out").and_then(Value::as_str).map(PathBuf::from), sequence: p.get("sequence").and_then(Value::as_u64).map(ItemId) };
    match report(s, &before, &opts) {
        Ok(l) => report_lines.extend(l),
        Err(e) => report_lines.push(format!("report: {e} (the change is made)")),
    }
    Ok(json!({"applied": lines.len(), "saved": saved, "report": report_lines, "text": report_lines.join("\n")}))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    /// A `sequence` that does not exist failed in the report, after the change was made.
    #[test]
    fn an_unknown_report_sequence_changes_nothing() {
        let mut s = crate::Session::default();
        s.open_test_fixture().unwrap();
        let (revision, undo) = (s.revision, s.history.undo.len());
        let e = s.execute(super::APPLY, json!({"lines": [["sequence.addEditAllTracks", {"seconds": 2.0}]], "sequence": 999_999})).unwrap_err().to_string();
        assert!(e.contains("sequence 999999 does not exist"), "{e}");
        assert_eq!((s.revision, s.history.undo.len()), (revision, undo));
        assert!(s.execute(super::APPLY, json!({"lines": [["sequence.addEditAllTracks", {"seconds": 2.0}]]})).is_ok());
    }
}
