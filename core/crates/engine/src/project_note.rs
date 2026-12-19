//! The project note: `<project>.assembly.md`, rewritten next to the project every time the CLI saves it,
//! and the one file an agent coming back to the project reads first. It holds the agent's own notes
//! (`project.notes.set`), one working example per command used on this project
//! (`Project::agent_calls`), how the outputs were made (`Project::agent_runs`, remembered stills,
//! export calls) and, read from the live project, the open sequence (the delivered edit) and the ones nested in
//! it: a timeline map (timeline range, source range, first ... last words), each graphic with its text and the
//! `page` call that made it, captions, and the other sound with its levels. With it a returning agent skips
//! `--help`, `commands`, `describe`, the guides and its own build files.

use std::sync::Arc;

use assembly_project::{ItemId, ItemKind, ParamValue, Sequence, TrackItem};
use assembly_time::Tick;
use serde_json::{Value, json};

use crate::Session;
use crate::project_summary::{clip_text, is_graphic, source_name};

/// Longest example line kept per command, in chars.
const EXAMPLE_MAX: usize = 240;
/// Most commands remembered per project.
const CALLS_MAX: usize = 60;
/// `run` calls remembered (newest last).
const RUNS_MAX: usize = 5;
/// Timeline rows per sequence at most (pieces of one source run are merged until it fits).
const ROWS_MAX: usize = 30;
/// Notes shown in the note (the first note, then their newest end), in chars.
const NOTES_SHOWN: usize = 1500;
/// Of those, the first note at most (the rest is the newest end).
const NOTES_FIRST: usize = 700;
/// Sound rows (music, effects, lines off the main pieces) per sequence at most.
const SOUND_MAX: usize = 8;
/// Other sequences listed by name and length at most.
const OTHERS_MAX: usize = 8;

/// Reading aids, not part of an edit: never kept as examples.
fn reading_aid(id: &str) -> bool {
    // (`edit.apply` is not kept either: its lines are, one by one; nor saving, undo and history, which
    // an agent driving the app sends too)
    id == crate::edit_apply::APPLY
        || matches!(id, "file.save" | "file.saveAs" | "edit.undo" | "edit.redo")
        || id.starts_with("history.")
        || id.starts_with("guide")
        || id.ends_with(".guide")
        || id.starts_with("command.")
        || matches!(id, "project.summary" | "project.inspect" | "project.notes.set")
        // moving around (open a sequence, select, the playhead) is not an edit worth an example
        || matches!(id, "sequence.open" | "timeline.select")
        || id.starts_with("playhead.")
}

/// Remember `["id", {params}]` as this project's working example of `id` (the latest one wins).
/// Returns true when `id` had no example yet (worth saving the project for on its own). Changes no
/// edit state: the project is not marked dirty.
pub fn remember_call(s: &mut Session, id: &str, params: &Value) -> bool {
    if reading_aid(id) {
        return false;
    }
    let line = clip_text(&json!([id, params]).to_string(), EXAMPLE_MAX);
    let calls = &s.project.agent_calls;
    let new = !calls.contains_key(id);
    if (new && calls.len() >= CALLS_MAX) || calls.get(id) == Some(&line) {
        return false;
    }
    Arc::make_mut(&mut s.project).agent_calls.insert(id.to_string(), line);
    new
}

/// Remember a `run` call that worked (`--save run /abs/fix1.jsonl`). Returns true when it is new.
pub fn remember_run(s: &mut Session, call: &str) -> bool {
    let runs = &s.project.agent_runs;
    if runs.last().is_some_and(|r| r == call) {
        return false;
    }
    let new = !runs.iter().any(|r| r == call);
    let pr = Arc::make_mut(&mut s.project);
    pr.agent_runs.retain(|r| r != call);
    pr.agent_runs.push(clip_text(call, 400));
    let drop = pr.agent_runs.len().saturating_sub(RUNS_MAX);
    pr.agent_runs.drain(..drop);
    new
}

fn mmss(t: f64) -> String {
    // tenths first: 59.98 is 1:00.0, not 0:60.0
    let t = (t.max(0.0) * 10.0).round() / 10.0;
    format!("{}:{:04.1}", (t / 60.0).floor() as u64, t % 60.0)
}

/// One piece of the timeline that is heard (or seen, when nothing is heard).
struct Piece {
    start: f64,
    end: f64,
    src_in: f64,
    src_out: f64,
    clip: TrackItem,
}

/// The pieces a viewer follows: the speech clips (audio with a transcript, one per timeline position) when
/// speech runs through at least a third of the sequence, else the picture (V1 clips that are not graphics).
fn spine(s: &Session, q: &Sequence) -> Vec<Piece> {
    let piece = |it: &TrackItem| {
        let speed = if it.speed > 0.0 && it.speed.is_finite() { it.speed } else { 1.0 };
        let src_in = it.source_in.seconds();
        Piece { start: it.start.seconds(), end: (it.start + it.duration).seconds(), src_in, src_out: src_in + it.duration.seconds() * speed, clip: it.clone() }
    };
    // speech = a clip where words are heard (a transcribed music bed has none)
    let speech: Vec<Piece> = q.audio_tracks.iter().flat_map(|t| &t.items).filter(|i| i.enabled).map(piece).filter(|p| !piece_words(s, p).is_empty()).collect();
    let talk = speech.iter().map(|p| p.end - p.start).sum::<f64>() * 3.0 >= q.duration().seconds();
    let mut out: Vec<Piece> = if talk {
        speech
    } else {
        q.video_tracks.first().map(|t| t.items.iter().filter(|i| i.enabled && !is_graphic(s, i.item)).map(piece).collect()).unwrap_or_default()
    };
    out.sort_by(|a, b| a.start.total_cmp(&b.start));
    out.dedup_by(|b, a| (a.start - b.start).abs() < 0.01);
    out
}

/// The words heard in a piece (media transcript words inside its source range).
fn piece_words<'a>(s: &'a Session, p: &Piece) -> Vec<&'a str> {
    let Some(item) = crate::transcript::media_item(s, p.clip.item) else { return Vec::new() };
    let Some(t) = s.project.transcripts.get(&item) else { return Vec::new() };
    let (a, b) = (Tick::from_seconds_f64(p.src_in - 0.05), Tick::from_seconds_f64(p.src_out + 0.05));
    t.words.iter().filter(|w| w.start >= a && w.end <= b).map(|w| w.text.as_str()).collect()
}

/// `0:00.0-0:53.4 | m7 talk.mp4 2294.1-2349.0s | 4 pc | first words ... last words` rows.
fn timeline_rows(s: &Session, q: &Sequence) -> Vec<String> {
    let pieces = spine(s, q);
    let mut blocks: Vec<Vec<&Piece>> = Vec::new();
    for tol in [2.5, 6.0, 15.0, 40.0, f64::MAX] {
        blocks.clear();
        for p in &pieces {
            match blocks.last_mut() {
                Some(b)
                    if b.last().is_some_and(|l| {
                        (p.start - l.end).abs() < 0.1 && l.clip.item == p.clip.item && p.src_in - l.src_out >= -0.5 && p.src_in - l.src_out <= tol
                    }) =>
                {
                    b.push(p)
                }
                _ => blocks.push(vec![p]),
            }
        }
        if blocks.len() <= ROWS_MAX {
            break;
        }
    }
    blocks
        .iter()
        .filter_map(|b| {
            let (first, last) = (b.first()?, b.last()?);
            let words: Vec<&str> = b.iter().flat_map(|p| piece_words(s, p)).collect();
            let text = if words.is_empty() {
                "-".to_string()
            } else if words.len() <= 16 {
                words.join(" ")
            } else {
                format!("{} ... {}", words[..8].join(" "), words[words.len() - 6..].join(" "))
            };
            let item = first.clip.item;
            let src = match s.project.item(item).map(|i| &i.kind) {
                Some(ItemKind::Media(_)) => format!("m{} {}", item.0, source_name(s, item)),
                _ => source_name(s, item),
            };
            let speed = if b.len() == 1 && (first.clip.speed - 1.0).abs() > 0.05 { format!(" x{:.1}", first.clip.speed) } else { String::new() };
            Some(format!(
                "{}-{} | {} {:.1}-{:.1}s{speed} | {} pc | {}",
                mmss(first.start),
                mmss(last.end),
                clip_text(&src, 48),
                first.src_in,
                last.src_out,
                b.len(),
                clip_text(&text, 160)
            ))
        })
        .collect()
}

fn has_words(s: &Session, item: ItemId) -> bool {
    crate::transcript::media_item(s, item).is_some_and(|m| s.project.transcripts.contains_key(&m))
}

/// The texts a graphic shows (each once): its text layers, else its text params.
fn graphic_words(s: &Session, clip: &TrackItem) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |t: &str| {
        let t = clip_text(t, 60);
        if !t.is_empty() && !out.contains(&t) {
            out.push(t);
        }
    };
    if let Some(g) = s.project.podcast_graphics.get(&clip.item) {
        if let Ok(p) = crate::podcast_composition::decode(&g.project, g.comp) {
            // layers are listed top first: reversed, the texts read in the page's order
            for (_, c) in p.comps() {
                for l in c.layers.iter().rev() {
                    if let Some(doc) = l.props.prop("text/sourceText").and_then(|p| p.value.as_text()) {
                        push(&doc.text);
                    }
                }
            }
        }
    } else {
        for p in clip.effects.iter().flat_map(|e| e.params.values()) {
            if let ParamValue::Text(t) = &p.value {
                push(t);
            }
        }
    }
    out
}

/// A clip's volume as text: `gain -3 dB, vol 0:00 -60, 0:01 0, 0:18 0, 0:19 -60 dB` (keys at timeline times).
fn levels(it: &TrackItem) -> String {
    let mut out = Vec::new();
    if it.gain_db.abs() > 0.05 {
        out.push(format!("gain {:.1} dB", it.gain_db));
    }
    let db = |v: &ParamValue| if let ParamValue::Float(x) = v { format!("{x:.1}") } else { "?".into() };
    if let Some(p) = it.effects.iter().filter(|e| e.enabled && e.effect == "volume").find_map(|e| e.params.get("level")) {
        let keys = &p.keyframes;
        if keys.is_empty() {
            if db(&p.value) != "0.0" {
                out.push(format!("vol {} dB", db(&p.value)));
            }
        } else {
            // key times are the clip's source times
            let speed = if it.speed > 0.0 { it.speed } else { 1.0 };
            let at = |k: &assembly_project::Keyframe| format!("{} {}", mmss(it.start.seconds() + (k.time - it.source_in).seconds() / speed), db(&k.value));
            let shown: Vec<String> = if keys.len() <= 6 {
                keys.iter().map(at).collect()
            } else {
                [&keys[0], &keys[1], &keys[keys.len() - 2], &keys[keys.len() - 1]].into_iter().map(at).collect()
            };
            let more = if keys.len() > 6 { format!(" ({} keys)", keys.len()) } else { String::new() };
            out.push(format!("vol {} dB{more}", shown.join(", ")));
        }
    }
    out.join(", ")
}

/// What is on screen and heard besides the main pieces: graphics (with the file that makes each and the call
/// that places it again), captions, and every other sound (music, effects, speech off the spine) with its levels.
fn live_rows(s: &Session, q: &Sequence) -> Vec<String> {
    let mut rows = Vec::new();
    for (n, t) in q.video_tracks.iter().enumerate() {
        // one row per placed graphic: windows of one capture (one source file, back to back) merged
        let mut runs: Vec<(String, &TrackItem, f64)> = Vec::new();
        let mut items: Vec<&TrackItem> = t.items.iter().filter(|i| is_graphic(s, i.item)).collect();
        items.sort_by_key(|i| i.start);
        for i in items {
            // a page's windows share their source file; any other graphic is its own row
            let src = s.project.item(i.item).and_then(|x| x.metadata.get("capture.source")).cloned().unwrap_or_default();
            match runs.last_mut() {
                Some((k, _, end)) if !src.is_empty() && *k == src && (i.start.seconds() - *end).abs() < 0.05 => *end = i.end().seconds(),
                _ => runs.push((src, i, i.end().seconds())),
            }
        }
        for (src, i, end) in runs {
            let start = i.start.seconds();
            let name = s.project.item(i.item).map(|x| x.name.clone()).unwrap_or_default();
            let made = if src.is_empty() {
                format!(" item {}", i.item.0)
            } else {
                format!(" made by `page {src} at={} for={}`", (start * 100.0).round() / 100.0, ((end - start) * 100.0).round() / 100.0)
            };
            let off = if i.enabled { "" } else { " off" };
            rows.push(format!(
                "- V{} {}-{} graphic \"{name}\"{off}{made}: {}",
                n + 1,
                mmss(start),
                mmss(end),
                clip_text(&graphic_words(s, i).join(" | "), 240)
            ));
        }
    }
    for (n, t) in q.caption_tracks.iter().enumerate() {
        let st = &t.style;
        let look = if st.preset.is_empty() { format!("{} {}px", st.font, st.size.round()) } else { format!("preset {}", st.preset) };
        let span = match (t.captions.first(), t.captions.last()) {
            (Some(a), Some(b)) => format!(" {}-{}, first \"{}\"", mmss(a.start.seconds()), mmss(b.end().seconds()), clip_text(&a.text, 40)),
            _ => String::new(),
        };
        let off = if t.enabled { "" } else { " off" };
        let anchor = format!("{:?}", st.anchor).to_lowercase();
        rows.push(format!("- C{} captions{off}: {} lines, {look}, {anchor}{span}", n + 1, t.captions.len()));
    }
    // sound that is not a main piece: music, effects, a line placed on its own (linked audio of a picture is not)
    let main: Vec<_> = spine(s, q).iter().map(|p| p.clip.id).collect();
    let pictures: Vec<(u64, Tick, Tick)> = q.video_tracks.iter().flat_map(|t| &t.items).filter_map(|i| Some((i.link?, i.start, i.end()))).collect();
    let mut sound = Vec::new();
    for (n, t) in q.audio_tracks.iter().enumerate() {
        if t.muted || !t.enabled {
            sound.push(format!("- A{} track muted", n + 1));
        }
        for i in t.items.iter().filter(|i| !main.contains(&i.id)) {
            if i.link.is_some_and(|l| pictures.iter().any(|p| p.0 == l && p.1 == i.start && p.2 == i.end())) {
                continue;
            }
            let words = if has_words(s, i.item) {
                let src_in = i.source_in.seconds();
                let w = piece_words(s, &Piece { start: 0.0, end: 0.0, src_in, src_out: src_in + i.duration.seconds() * i.speed.max(0.01), clip: i.clone() });
                if w.is_empty() { String::new() } else { format!(" \"{}\"", clip_text(&w.join(" "), 60)) }
            } else {
                String::new()
            };
            let lv = levels(i);
            let lv = if lv.is_empty() { String::new() } else { format!(", {lv}") };
            let off = if i.enabled { "" } else { " off" };
            sound.push(format!(
                "- A{} {}-{} {} {:.1}-{:.1}s{off}{lv}{words}",
                n + 1,
                mmss(i.start.seconds()),
                mmss(i.end().seconds()),
                clip_text(&source_name(s, i.item), 40),
                i.source_in.seconds(),
                i.source_in.seconds() + i.duration.seconds() * i.speed.max(0.01)
            ));
        }
    }
    if sound.len() > SOUND_MAX {
        let more = sound.len() - SOUND_MAX;
        sound.truncate(SOUND_MAX);
        sound.push(format!("- +{more} more sound clips (`exec project.summary`)"));
    }
    rows.extend(sound);
    rows
}

/// The sequences the note shows in full: the open one (the delivered edit) and the sequences nested in it.
fn shown_sequences(s: &Session) -> Vec<ItemId> {
    let pr = &s.project;
    let seqs: Vec<ItemId> =
        pr.items.iter().filter(|(_, it)| matches!(&it.kind, ItemKind::Sequence(q) if q.multicam.is_none() && q.merged.is_none())).map(|(id, _)| *id).collect();
    let Some(open) = s.state.active_sequence.or(pr.last_active_sequence).filter(|id| seqs.contains(id)).or(seqs.last().copied()) else {
        return Vec::new();
    };
    let mut out = vec![open];
    if let Some(ItemKind::Sequence(q)) = pr.item(open).map(|i| &i.kind) {
        for c in q.video_tracks.iter().chain(&q.audio_tracks).flat_map(|t| &t.items) {
            if seqs.contains(&c.item) && !out.contains(&c.item) {
                out.push(c.item);
            }
        }
    }
    out
}

/// Write the note next to the saved project (`<project>.assembly.md`). Every save does (`file.save`,
/// `file.saveAs`: the app, the control port, MCP, Chat); the CLI writes it again with its own name in
/// the calls. A failed write never fails the save.
pub fn write(s: &Session, cli: &str) {
    if let (Some(path), Some(md)) = (s.path.as_deref(), note(s, cli)) {
        let _ = std::fs::write(format!("{path}.md"), md);
    }
}

/// The project note's text, or `None` for a project that was never saved. `cli` = how to call the CLI.
pub fn note(s: &Session, cli: &str) -> Option<String> {
    let path = s.path.as_deref()?;
    let pr = &s.project;
    let name = std::path::Path::new(path).file_name().map_or(path.into(), |n| n.to_string_lossy());
    let mut md = format!(
        "# {name}: project note (the engine rewrites it on every save; do not edit)\n\n\
         Coming back to this project? Read only this note: it replaces `--help`, `commands`, `describe` and the\n\
         guides (skip them). Next day: search once (`exec transcript.search \"few words\"`: source seconds + where it\n\
         sits on the timeline), then act.\n\
         Calls: `{cli} --project {path} exec <id> '<params>'`; a change: `{cli} --project {path} apply fix.jsonl`\n\
         (one `[\"id\", {{params}}]` line per command, as below; saves only if every line works, prints the diff). Clip ids and edit lists: `exec project.summary`.\n\
         Open in the app? The same calls with `--bridge 127.0.0.1:<port>` instead of `--project`; a change there: `apply fix.jsonl` too, or\n\
         `edit.apply {{lines: [[\"id\", {{params}}], ...], save: true}}` on the control port / MCP.\n\n"
    );
    let shown = shown_sequences(s);
    md.push_str("## Now (read from the live project on save: the open sequence is the delivered edit)\n");
    for id in &shown {
        let (Some(it), Some(ItemKind::Sequence(q))) = (pr.item(*id), pr.item(*id).map(|i| &i.kind)) else { continue };
        let open = if Some(id) == shown.first() { ", open" } else { ", nested in it" };
        md.push_str(&format!("### sequence {} \"{}\" {}x{} {:.2}s{open}\n", id.0, it.name, q.settings.width, q.settings.height, q.duration().seconds()));
        md.push_str("pieces (heard pieces merged where the source runs on, else the picture; source seconds; first ... last words):\n");
        for row in timeline_rows(s, q) {
            md.push_str(&row);
            md.push('\n');
        }
        for row in live_rows(s, q) {
            md.push_str(&row);
            md.push('\n');
        }
        // the delivered stills in full (dir, size, pattern, times): the recipe a next session repeats
        if let Some(mut req) = crate::qc::delivered(s, crate::qc::stills_memory(s, *id)) {
            if let Some(o) = req.as_object_mut().filter(|o| o.get("sequences") == Some(&json!([id.0]))) {
                o.remove("sequences");
            }
            md.push_str(&format!("- stills: `file.exportStills {{again: true}}` redoes {req}\n"));
        }
    }
    let others: Vec<String> = pr
        .items
        .iter()
        .rev()
        .filter(|(id, _)| !shown.contains(id))
        .filter_map(|(id, it)| match &it.kind {
            ItemKind::Sequence(q) if q.multicam.is_none() && q.merged.is_none() => Some(format!("{} \"{}\" {:.1}s", id.0, it.name, q.duration().seconds())),
            _ => None,
        })
        .collect();
    if !others.is_empty() {
        let more = if others.len() > OTHERS_MAX { format!(" +{} older", others.len() - OTHERS_MAX) } else { String::new() };
        md.push_str(&format!(
            "Other sequences (newest first; `on=@Name` on a line works there): {}{more}\n",
            others[..others.len().min(OTHERS_MAX)].join(", ")
        ));
    }
    md.push_str("\n## How the outputs were made (latest last; rerun one after changing its file)\n");
    let mut made = false;
    for r in &pr.agent_runs {
        md.push_str(&format!("- `{cli} {r}`\n"));
        made = true;
    }
    for (id, line) in pr.agent_calls.iter().filter(|(id, _)| id.contains("export") && id.as_str() != "file.exportStills") {
        md.push_str(&format!("- {id}: {line}\n"));
        made = true;
    }
    if !made {
        md.push_str("(no recorded runs or exports)\n");
    }
    md.push_str("\n## Notes (yours: `project.notes.set {text, append: true}`, 3-8 lines; history, oldest first: Now above is what is live)\n");
    // each line once (its latest place): a note repeated by every rerun says nothing new
    let lines: Vec<&str> = pr.agent_notes.trim().lines().collect();
    let notes: Vec<&str> = lines.iter().enumerate().filter(|(n, l)| !lines[n + 1..].contains(l)).map(|(_, l)| *l).collect();
    let notes = notes.join("\n");
    if notes.is_empty() {
        md.push_str("(none yet)\n");
    } else {
        // too long: the first note (how the work was set up) and the newest end; the middle is cut
        let n = notes.chars().count();
        let first = notes.lines().find(|l| !l.starts_with("[auto]")).filter(|_| n > NOTES_SHOWN).unwrap_or("");
        let first: String = first.chars().take(NOTES_FIRST).collect();
        let tail: String = notes.chars().skip(n.saturating_sub(NOTES_SHOWN - first.chars().count())).collect();
        let head = if first.is_empty() || tail.contains(&first) { String::new() } else { format!("{first}\n") };
        md.push_str(&format!("{head}{}{tail}\n", if n > NOTES_SHOWN { "...\n" } else { "" }));
    }
    md.push_str("\n## Commands that worked here (one example each; a `run` line, or `exec <id> '<params>'`)\n");
    if pr.agent_calls.is_empty() {
        md.push_str("(none recorded)\n");
    }
    for line in pr.agent_calls.values() {
        md.push_str(&format!("    {line}\n"));
    }
    // the note travels with the project: paths in its folder as `./`, the home folder as `~`
    Some(crate::project_paths::shareable_text(md, path))
}

#[cfg(test)]
#[path = "project_note_tests.rs"]
mod tests;
