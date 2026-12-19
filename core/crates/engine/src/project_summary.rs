//! `project.summary`: the whole project in one small read, for an agent revising a saved project in a
//! new session (sequences with a compact edit list, caption tracks, graphics with their text and ids,
//! markers, transcripts, media and the previous session's notes). `project.notes.set` stores those
//! notes in the project file (`Project::agent_notes`).

use std::collections::BTreeMap;

use assembly_project::{ItemId, ItemKind, MediaRef, ParamValue, Sequence, TrackItem};
use assembly_time::Tick;
use serde_json::{Value, json};

use crate::commands::{CommandSpec, always, bad, compact_effects, ms, str_p};
use crate::{Result, Session};

/// Longest notes text `project.notes.set` keeps (and `project.summary` shows).
const NOTES_MAX: usize = 8000;
/// A track with more clips than this is listed as runs of one source in `short`.
const SHORT_CLIPS: usize = 40;
/// Text shown per caption line / graphic text, in chars.
const TEXT_MAX: usize = 80;

pub(crate) fn clip_text(t: &str, max: usize) -> String {
    let one = t.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= max {
        return one;
    }
    let mut s: String = one.chars().take(max.saturating_sub(3)).collect();
    s.push_str("...");
    s
}

/// The name an agent knows a clip's source by: the media file's name, else the item's name.
pub(crate) fn source_name(s: &Session, item: ItemId) -> String {
    match s.project.item(item) {
        Some(it) => match &it.kind {
            ItemKind::Media(m) => match &m.media {
                MediaRef::File { path } => path.rsplit(['/', '\\']).next().unwrap_or(path).to_string(),
                MediaRef::Generator(_) => it.name.clone(),
            },
            ItemKind::Sequence(_) => format!("seq {} \"{}\"", item.0, it.name),
            _ => format!("{} \"{}\"", it.type_label(), it.name),
        },
        None => format!("item {}", item.0),
    }
}

/// How edit lines name a clip's source: `m7` for media item 7 (the `media` list maps it to its file), else
/// the source's name.
fn src_ref(s: &Session, item: ItemId) -> String {
    match s.project.item(item).map(|i| &i.kind) {
        Some(ItemKind::Media(_)) => format!("m{}", item.0),
        _ => source_name(s, item),
    }
}

/// A clip's changed effects as text (`""` = none).
fn clip_fx(s: &Session, q: &Sequence, i: &TrackItem) -> String {
    let center = (q.settings.width as f64 / 2.0, q.settings.height as f64 / 2.0);
    let src_center = assembly_render::source_size(&s.project, i.item).map_or(center, |(w, h)| (w as f64 / 2.0, h as f64 / 2.0));
    fx_text(&compact_effects(&i.effects, center, src_center))
}

/// `{fx, set, off, masks}` rows of `compact_effects` as `Crop(left=10,top=5)`.
fn fx_text(rows: &[Value]) -> String {
    rows.iter()
        .map(|r| {
            let name = r["fx"].as_str().unwrap_or("?");
            let mut args: Vec<String> = r["set"]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(k, v)| match v.get("keys").and_then(Value::as_array) {
                    Some(keys) => format!("{k}=keyed({})", keys.len()),
                    None => format!("{k}={v}"),
                })
                .collect();
            if r["off"] == true {
                args.push("off".into());
            }
            if let Some(n) = r["masks"].as_u64() {
                args.push(format!("masks={n}"));
            }
            if args.is_empty() { name.to_string() } else { format!("{name}({})", args.join(",")) }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// One edit-list line: `V1 #51 0-3.2 m7 @12-15.2 x1.5 off fx:Crop(left=10)`; `common` = the track's
/// shared look, left out of its clips' lines.
fn clip_line(s: &Session, q: &Sequence, track: &str, i: &TrackItem, common: &str) -> String {
    let speed = if i.speed > 0.0 { i.speed } else { 1.0 };
    let src_len = Tick((i.duration.0 as f64 * speed).round() as i64);
    let mut line = format!("{track} #{} {}-{} {} @{}-{}", i.id.0, ms(i.start), ms(i.end()), src_ref(s, i.item), ms(i.source_in), ms(i.source_in + src_len));
    if i.speed != 1.0 || i.reverse {
        let v = if i.reverse { -i.speed } else { i.speed };
        line.push_str(&format!(" x{}", (v * 1000.0).round() / 1000.0));
    }
    if !i.enabled {
        line.push_str(" off");
    }
    let fx = clip_fx(s, q, i);
    if fx != common {
        line.push_str(" fx:");
        line.push_str(if fx.is_empty() { "none" } else { &fx });
    }
    line
}

/// The text a graphic shows, as `layer name: text` (motion graphics), or its text params (titles).
fn graphic_text(s: &Session, item: ItemId, clip: &TrackItem) -> Vec<String> {
    if let Some(g) = s.project.podcast_graphics.get(&item) {
        let Ok(p) = crate::podcast_composition::decode(&g.project, g.comp) else { return vec!["(unreadable graphic)".into()] };
        return p
            .comps()
            .flat_map(|(_, c)| {
                c.layers.iter().filter_map(|l| {
                    let doc = l.props.prop("text/sourceText").and_then(|p| p.value.as_text())?;
                    Some(format!("{}: {}", l.name, clip_text(&doc.text, TEXT_MAX)))
                })
            })
            .take(12)
            .collect();
    }
    clip.effects
        .iter()
        .flat_map(|e| e.params.values())
        .filter_map(|p| match &p.value {
            ParamValue::Text(t) if !t.trim().is_empty() => Some(clip_text(t, TEXT_MAX)),
            _ => None,
        })
        .take(12)
        .collect()
}

pub(crate) fn is_graphic(s: &Session, item: ItemId) -> bool {
    s.project.podcast_graphics.contains_key(&item) || s.project.item(item).is_some_and(|i| matches!(i.kind, ItemKind::Graphic { .. }))
}

fn sequence_summary(s: &Session, id: ItemId, q: &Sequence, full: bool) -> Value {
    let rate = q.settings.frame_rate;
    let mut o = json!({
        "id": id.0, "name": s.project.item(id).map(|i| i.name.clone()), "size": [q.settings.width, q.settings.height],
        "fps": (rate.as_f64() * 1000.0).round() / 1000.0, "duration": ms(q.duration()),
    });
    if s.state.active_sequence == Some(id) {
        o["active"] = json!(true);
    }
    // `V3 A2 C1, 48 clips`: the shape before the lines
    let clips: usize = q.video_tracks.iter().chain(&q.audio_tracks).map(|t| t.items.len()).sum();
    o["tracks"] = json!(format!("V{} A{} C{}, {clips} clips", q.video_tracks.len(), q.audio_tracks.len(), q.caption_tracks.len()));
    let mut edit = Vec::new();
    let mut graphics = Vec::new();
    let mut texts: BTreeMap<ItemId, Vec<String>> = BTreeMap::new();
    let tracks = q
        .video_tracks
        .iter()
        .enumerate()
        .rev()
        .map(|(n, t)| (format!("V{}", n + 1), t))
        .chain(q.audio_tracks.iter().enumerate().map(|(n, t)| (format!("A{}", n + 1), t)));
    // Audio that matches a video clip's timing (its linked audio, or a separate recording cut at the same
    // points) adds nothing to the map: a linked one is `+audio` on the video line, others are counted.
    let video_spans: std::collections::BTreeSet<(Tick, Tick)> = q.video_tracks.iter().flat_map(|t| &t.items).map(|i| (i.start, i.end())).collect();
    let video_links: BTreeMap<u64, (Tick, Tick, ItemId)> =
        q.video_tracks.iter().flat_map(|t| &t.items).filter_map(|i| i.link.map(|l| (l, (i.start, i.end(), i.item)))).collect();
    for (label, t) in tracks {
        let mut items: Vec<&TrackItem> = t.items.iter().collect();
        items.sort_by_key(|i| i.start);
        let audio = label.starts_with('A');
        let mut rows: Vec<&TrackItem> = Vec::new();
        let mut mirrored = 0;
        for i in items {
            if is_graphic(s, i.item) {
                let text = texts.entry(i.item).or_insert_with(|| graphic_text(s, i.item, i)).clone();
                // `V3 #221 7.8-9 item 220 "Badge": Badge text: 16x SPEED`
                let name = s.project.item(i.item).map(|x| x.name.clone()).unwrap_or_default();
                let off = if i.enabled { "" } else { " off" };
                graphics.push(format!("{label} #{} {}-{} item {} \"{name}\"{off}: {}", i.id.0, ms(i.start), ms(i.end()), i.item.0, text.join(" | ")));
                continue;
            }
            if audio && i.link.and_then(|l| video_links.get(&l)).is_some_and(|(a, b, item)| *a == i.start && *b == i.end() && *item == i.item) {
                continue;
            }
            if audio
                && !full
                && i.enabled
                && i.effects.iter().all(|e| assembly_project::find_effect(&e.effect).is_some_and(|d| d.intrinsic))
                && video_spans.contains(&(i.start, i.end()))
            {
                mirrored += 1;
                continue;
            }
            rows.push(i);
        }
        let flags: Vec<&str> = [("locked", t.locked), ("muted", t.muted), ("off", !t.enabled)].iter().filter(|f| f.1).map(|f| f.0).collect();
        if !flags.is_empty() && (!rows.is_empty() || mirrored > 0) {
            edit.push(format!("{label} track: {}", flags.join(" ")));
        }
        if mirrored > 0 {
            let src: std::collections::BTreeSet<String> =
                t.items.iter().filter(|i| video_spans.contains(&(i.start, i.end()))).map(|i| src_ref(s, i.item)).collect();
            edit.push(format!(
                "{label}: {mirrored} clips cut at the same times as video clips, from {}",
                src.into_iter().take(4).collect::<Vec<_>>().join(", ")
            ));
        }
        if rows.is_empty() {
            continue;
        }
        // Clips of one camera usually share a look: listed once for the track.
        let looks: Vec<String> = rows.iter().map(|i| clip_fx(s, q, i)).collect();
        let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
        for l in looks.iter().filter(|l| !l.is_empty()) {
            *counts.entry(l.as_str()).or_default() += 1;
        }
        let common = counts.iter().filter(|(_, n)| **n > 1).max_by_key(|(_, n)| **n).map(|(l, _)| l.to_string()).unwrap_or_default();
        if !common.is_empty() {
            edit.push(format!("{label} fx on its clips unless a line says fx: {common}"));
        }
        if full || rows.len() <= SHORT_CLIPS {
            for i in &rows {
                let mut line = clip_line(s, q, &label, i, &common);
                if !audio
                    && i.link
                        .is_some_and(|l| q.audio_tracks.iter().flat_map(|t| &t.items).any(|a| a.link == Some(l) && a.start == i.start && a.end() == i.end()))
                {
                    line.push_str(" +audio");
                }
                edit.push(line);
            }
        } else {
            // Runs of consecutive clips from one source: `V1 #3..#90 0-1795.2 interview.mp4: 88 clips, src 4-1850`.
            let mut runs = Vec::new();
            let mut n = 0;
            while let Some(first) = rows.get(n) {
                let mut m = n;
                while rows.get(m + 1).is_some_and(|x| x.item == first.item) {
                    m += 1;
                }
                let last = rows.get(m).copied().unwrap_or(first);
                let count = m - n + 1;
                if count == 1 {
                    runs.push(clip_line(s, q, &label, first, &common));
                } else {
                    let run = rows.get(n..=m).unwrap_or_default();
                    let (lo, hi) = run.iter().fold((Tick(i64::MAX), Tick::ZERO), |(lo, hi), x| (lo.min(x.source_in), hi.max(x.source_in + x.duration)));
                    runs.push(format!(
                        "{label} #{}..#{} {}-{} {}: {count} clips, src {}-{}",
                        first.id.0,
                        last.id.0,
                        ms(first.start),
                        ms(last.end()),
                        src_ref(s, first.item),
                        ms(lo),
                        ms(hi)
                    ));
                }
                n = m + 1;
            }
            if runs.len() <= SHORT_CLIPS {
                edit.extend(runs);
            } else {
                let mut by_source: BTreeMap<String, usize> = BTreeMap::new();
                for i in &rows {
                    *by_source.entry(src_ref(s, i.item)).or_default() += 1;
                }
                let (a, b) = (rows.first().map_or(Tick::ZERO, |i| i.start), rows.last().map_or(Tick::ZERO, |i| i.end()));
                let parts: Vec<String> = by_source.iter().take(8).map(|(k, v)| format!("{k} ({v})")).collect();
                let off = rows.iter().filter(|i| !i.enabled).count();
                let off = if off > 0 { format!(", {off} off") } else { String::new() };
                edit.push(format!(
                    "{label}: {} clips {}-{} from {}{off}, avg {}s",
                    rows.len(),
                    ms(a),
                    ms(b),
                    parts.join(", "),
                    ms(Tick((b.0 - a.0) / rows.len().max(1) as i64))
                ));
            }
            edit.push(format!("{label}: {} clips, shortened; detail:\"full\" or sequence.inspect {{compact,from,to}} lists each", rows.len()));
        }
        for x in &t.transitions {
            edit.push(format!("{label} transition {} {}-{}", x.effect.effect, ms(x.start), ms(x.start + x.duration)));
        }
    }
    o["edit"] = json!(edit);
    if !graphics.is_empty() {
        o["graphics"] = json!(graphics);
    }
    let captions: Vec<Value> = q
        .caption_tracks
        .iter()
        .enumerate()
        .map(|(n, t)| {
            let st = &t.style;
            let look = if st.preset.is_empty() { format!("{} {}px", st.font, st.size) } else { st.preset.clone() };
            let mut c = json!({"track": format!("C{}", n + 1), "id": t.id.0, "count": t.captions.len(), "look": look});
            // the settings a rebuilt track needs again (createCaptions starts from the preset's)
            let anchor = json!(format!("{:?}", st.anchor).to_lowercase());
            c["restyle"] = json!(format!(
                "captions.setStyle {{track: \"C{}\", anchor: {anchor}, margin: {}, size: {}}}",
                n + 1,
                (st.margin * 1000.0).round() / 1000.0,
                st.size.round()
            ));
            if let (Some(a), Some(b)) = (t.captions.first(), t.captions.last()) {
                c["span"] = json!([ms(a.start), ms(b.end())]);
                c["first"] = json!(clip_text(&a.text, TEXT_MAX));
                c["last"] = json!(clip_text(&b.text, TEXT_MAX));
            }
            if t.captions.iter().any(|c| !c.media.is_empty()) {
                c["styled"] = json!(true);
            }
            if !t.enabled {
                c["off"] = json!(true);
            }
            c
        })
        .collect();
    if !captions.is_empty() {
        o["captions"] = json!(captions);
    }
    let limit = if full { usize::MAX } else { 30 };
    let markers: Vec<String> = q
        .markers
        .iter()
        .take(limit)
        .map(|m| {
            let kind = if m.kind == assembly_project::MarkerKind::Comment { String::new() } else { format!(" [{:?}]", m.kind) };
            let comment = if m.comment.is_empty() { String::new() } else { format!(" - {}", clip_text(&m.comment, TEXT_MAX)) };
            format!("{} {}{kind}{comment}", ms(m.start), clip_text(&m.name, TEXT_MAX))
        })
        .collect();
    if !markers.is_empty() {
        o["markers"] = json!(markers);
        if q.markers.len() > markers.len() {
            o["moreMarkers"] = json!(q.markers.len() - markers.len());
        }
    }
    for (k, t) in [("in", q.mark_in), ("out", q.mark_out)] {
        if let Some(t) = t {
            o[k] = json!(ms(t));
        }
    }
    if let Some(req) = s.project.agent_stills.get(&id) {
        o["stills"] = json!(format!("file.exportStills {{again: true}} redoes the biggest of (or {{again, dir}} one of): {}", clip_text(req, 500)));
    }
    o
}

/// The few calls that cover most revision notes for THIS project (what it contains decides which),
/// so a returning agent does not read the guides again.
fn revise_calls(s: &Session) -> Vec<String> {
    let pr = &s.project;
    let seqs: Vec<&Sequence> = pr
        .items
        .values()
        .filter_map(|i| match &i.kind {
            ItemKind::Sequence(q) if q.multicam.is_none() && q.merged.is_none() => Some(&**q),
            _ => None,
        })
        .collect();
    let has = |f: &dyn Fn(&Sequence) -> bool| seqs.iter().any(|q| f(q));
    let transcript = !pr.transcripts.is_empty();
    let path = s.path.as_deref().unwrap_or("p.assembly");
    let mut out = vec![format!("--project {path} --save run fix.jsonl: every change as one script; `on=@Name` on a line works on that sequence")];
    let multicam = pr.items.values().any(|i| matches!(&i.kind, ItemKind::Sequence(q) if q.multicam.is_some()));
    out.push(format!(
        "common notes = ONE call (times: seconds | \"quote:<words>\" | \"marker:<ref>\"): sequence.tighten {{target | by}}, sequence.rippleDelete {{from, to}}, sequence.move {{from, to, at: \"start\"}}, sequence.speed {{from, to, factor}}, style.set {{target, size: \"+30%\", position: \"up\", accent}}, text.replace {{find, with}}; a new title or card: design it as code, `replay` it (docs/replay.md){}",
        if multicam { ", multicam.setLayout {from, to, layout: \"sideBySide\"}" } else { "" }
    ));
    if transcript {
        out.push("find \"the part where...\" (search once, then act): transcript.search {query: \"few words\" | [phrasings]} -> matches with timeline s/e, src/srcEnd seconds, clip; not in the cut -> footage hits with src + timeline (close = reworded)".into());
        out.push("cut by words: sequence.cutList {remove: [{start, end}]} (timeline seconds, or {from, to} word indices from the search); a new cut: sequence.fromTranscript {item, keep: [{from: \"first words\", to: \"last words\"}], name}".into());
    }
    out.push("re-cut by rows: sequence.editList {} -> change rows -> sequence.applyEditList {list}; clip.enable {clips} turns clips off/on (keep them instead of deleting)".into());
    if pr.items.keys().any(|id| pr.podcast_graphics.contains_key(id)) {
        out.push("graphics (ids in `graphics`): text/look podcast.graphic.toSpec {item} -> edit -> podcast.graphic.fromSpec {spec, item}; one more like it: podcast.graphic.fromSpec {spec (edited copy), at: seconds}".into());
    } else {
        out.push(
            "titles, lower thirds, cards: design each as code for this video and `replay` it (docs/replay.md); fix one by editing its code and replaying"
                .into(),
        );
    }
    if has(&|q| !q.caption_tracks.is_empty()) {
        out.push(
            "captions: captions.replace {find, with}, captions.applyPreset {track: \"C1\", preset}; after a re-cut: transcript.createCaptions {preset}".into(),
        );
    }
    if has(&|q| !q.markers.is_empty()) {
        out.push("markers: markers.add {seconds, name}".into());
    }
    out.push(if pr.agent_stills.is_empty() {
        "stills: file.exportStills {times, dir, pattern, size} (remembered: next time {again: true})".into()
    } else {
        "stills: file.exportStills {again: true} (same times/dir/pattern/size; add times: [...] for extra ones; sequences: [id] for another sequence)".into()
    });
    out.push("a note: assembly --project <p> apply note.txt (only the change; saves only if every line works, re-renders changed stills, prints the diff and new problems); last line: project.notes.set {text: \"what changed, ids\", append: true}".into());
    out
}

/// `project.summary {detail?: "short"|"full", item?}`.
pub fn summary(s: &Session, p: &Value) -> Result<Value> {
    const CMD: &str = "project.summary";
    // brief: only the timeline state (sequences, issues, last change), no notes/media/how-to blocks
    let (full, brief) = match str_p(p, "detail") {
        None | Some("short") => (false, false),
        Some("brief") => (false, true),
        Some("full") => (true, false),
        Some(other) => return Err(bad(CMD, format!("detail must be \"brief\", \"short\" or \"full\", not {other:?}"))),
    };
    let only = crate::commands::item_p(p, "item");
    if let Some(v) = p.get("since").filter(|v| !v.is_null()) {
        return since(s, v, only);
    }
    let pr = &s.project;
    let mut o = json!({"project": pr.name});
    if let Some(path) = &s.path {
        o["path"] = json!(path);
    }
    o["changed"] = json!(last_change(s));
    let notes = pr.agent_notes.trim();
    o["notes"] = if brief {
        json!(format!("{} chars (project.summary shows them)", notes.chars().count()))
    } else if notes.is_empty() {
        json!("(none: leave a map for the next session with project.notes.set {text})")
    } else {
        json!(clip_text_lines(notes, NOTES_MAX))
    };
    let sequences: Vec<Value> = pr
        .items
        .iter()
        .filter(|(id, _)| only.is_none_or(|o| o == **id))
        .filter_map(|(id, it)| match &it.kind {
            ItemKind::Sequence(q) if q.multicam.is_none() && q.merged.is_none() => Some(sequence_summary(s, *id, q, full)),
            _ => None,
        })
        .collect();
    if only.is_some() && sequences.is_empty() {
        return Err(bad(CMD, "item is not a sequence"));
    }
    o["sequences"] = json!(sequences);
    if let Some(seq) = only.or(s.state.active_sequence) {
        o["issues"] = json!(open_issues(s, seq));
    }
    // brief: only the media the listed sequences use (the legend of their `m7` sources)
    let used: std::collections::BTreeSet<ItemId> = pr
        .items
        .iter()
        .filter(|(id, _)| only.is_none_or(|o| o == **id))
        .filter_map(|(_, it)| match &it.kind {
            ItemKind::Sequence(q) => Some(q.video_tracks.iter().chain(&q.audio_tracks).flat_map(|t| &t.items).map(|c| c.item).collect::<Vec<_>>()),
            _ => None,
        })
        .flatten()
        .collect();
    let media: Vec<String> = pr
        .items
        .iter()
        .filter(|(id, _)| !brief || used.contains(id))
        .filter_map(|(id, it)| match &it.kind {
            ItemKind::Media(_) if !pr.podcast_graphics.contains_key(id) => {
                let tr = if pr.transcripts.contains_key(id) { " transcript" } else { "" };
                Some(format!("m{} {} {}s{tr}", id.0, source_name(s, *id), ms(it.duration())))
            }
            _ => None,
        })
        .collect();
    let limit = if full { usize::MAX } else { 40 };
    if media.len() > limit {
        o["moreMedia"] = json!(media.len() - limit);
    }
    o["media"] = json!(media.into_iter().take(limit).collect::<Vec<_>>());
    if brief {
        return Ok(o);
    }
    o["next"] = json!(
        "edit lines = track #clip start-end source(m7 = media item 7) @source in-out, seconds. Edit by these ids: clip #id (timeline.*, clip.*), graphic item (podcast.graphic.toSpec / podcast.graphic.command {item}), caption track C1 (captions.*); --save; then project.notes.set what you changed"
    );
    o["revise"] = json!(revise_calls(s));
    Ok(o)
}

/// When the project last changed: this session's last undo step, else when the file was saved, and the
/// last `run` that changed it (from the project).
fn last_change(s: &Session) -> String {
    let mut out = match s.history.undo.last() {
        Some((label, _)) => format!("this session: {} step(s), last \"{label}\"", s.history.undo.len()),
        None => {
            let age = s.path.as_deref().and_then(|p| std::fs::metadata(p).ok()?.modified().ok()?.elapsed().ok()).map(|d| d.as_secs());
            match age {
                Some(a) if a < 120 => format!("saved {a} s ago"),
                Some(a) if a < 7200 => format!("saved {} min ago", a / 60),
                Some(a) => format!("saved {} h ago", a / 3600),
                None => "not saved".into(),
            }
        }
    };
    // the script of the last `run` (its file name): how the latest change was made
    if let Some(run) = s.project.agent_runs.last() {
        let script = run.split_whitespace().last().unwrap_or_default();
        out.push_str(&format!("; last run: {}", script.rsplit(['/', '\\']).next().unwrap_or(script)));
    }
    out.push_str("; only what changed: since=<copy of the project file> | <undo steps>");
    out
}

/// Cut problems in the sequence now (joins cutting into a word, black, slivers, a range past a source's end): the
/// count, `sequence.cutCheck` lists them.
fn open_issues(s: &Session, seq: ItemId) -> String {
    let Some(list) = crate::cut_check::cut_list(&s.project, seq) else { return String::new() };
    let (_, mut issues) = crate::cut_check::check(s, seq, &list.segs, &crate::cut_check::Scope { cuts_only: true, ..Default::default() });
    // as `apply` reports: joins only when they cut into a word (tight pauses and clicks are taste), plus structure
    issues.retain(|i| i.kind != "join" || i.word_cut);
    let mut kinds: BTreeMap<&str, usize> = BTreeMap::new();
    for i in &issues {
        *kinds.entry(i.kind).or_default() += 1;
    }
    if issues.is_empty() {
        return format!("seq {}: no cut problems (word cuts at joins, black, slivers)", seq.0);
    }
    let by: Vec<String> = kinds.iter().map(|(k, n)| format!("{n} {k}")).collect();
    format!("seq {}: {} cut problem(s): {}; sequence.cutCheck lists them", seq.0, issues.len(), by.join(", "))
}

/// `project.summary {since}`: only what changed from an earlier state, per sequence: `since` = a path of an
/// earlier copy of the project file, a number of undo steps of this session, or the label of an undo step
/// (the newest with that text; the state before it).
fn since(s: &Session, v: &Value, only: Option<ItemId>) -> Result<Value> {
    const CMD: &str = "project.summary";
    let undo = &s.history.undo;
    let (old, from): (std::sync::Arc<assembly_project::Project>, String) = match v {
        Value::Number(n) => {
            let k = n.as_u64().filter(|k| *k >= 1).ok_or_else(|| bad(CMD, "since: a number of undo steps (1 or more)"))? as usize;
            let i = undo.len().checked_sub(k).ok_or_else(|| {
                bad(CMD, format!("since: this session has {} undo step(s); for an earlier session give the path of a copy of the project file", undo.len()))
            })?;
            (undo[i].1.clone(), format!("{k} undo step(s) ago (before \"{}\")", undo[i].0))
        }
        Value::String(t) if std::path::Path::new(t).is_file() => {
            let bytes = std::fs::read(t).map_err(|e| bad(CMD, format!("since: {t}: {e}")))?;
            let loaded =
                assembly_format::decode(&crate::project_paths::from_disk(&bytes, t)).map_err(|e| bad(CMD, format!("since: {t} is not a project file: {e}")))?;
            (std::sync::Arc::new(loaded.project), format!("the project file {t}"))
        }
        Value::String(t) => {
            let want = t.to_lowercase();
            let i = undo.iter().rposition(|(l, _)| l.to_lowercase().contains(&want)).ok_or_else(|| {
                let labels: Vec<&str> = undo.iter().rev().take(8).map(|(l, _)| l.as_str()).collect();
                bad(CMD, format!("since: no file {t:?} and no undo step named like it (this session's newest: {labels:?}); give the path of an earlier copy of the project, a step count or a step label"))
            })?;
            (undo[i].1.clone(), format!("before the step \"{}\"", undo[i].0))
        }
        _ => return Err(bad(CMD, "since: a path of an earlier project copy, a number of undo steps, or an undo step label")),
    };
    let b = crate::edit_apply::before_from(old.clone());
    let seqs = |p: &assembly_project::Project| -> Vec<ItemId> {
        p.items
            .iter()
            .filter(|(id, _)| only.is_none_or(|o| o == **id))
            .filter_map(|(id, it)| match &it.kind {
                ItemKind::Sequence(q) if q.multicam.is_none() && q.merged.is_none() => Some(*id),
                _ => None,
            })
            .collect()
    };
    let now = seqs(&s.project);
    let mut changes = Vec::new();
    for id in &now {
        let name = s.project.item(*id).map(|i| i.name.clone()).unwrap_or_default();
        let (Some(q), old_q) = (s.project.sequence(*id), old.sequence(*id)) else { continue };
        let shared = matches!((s.project.item(*id).map(|i| &i.kind), old.item(*id).map(|i| &i.kind)), (Some(ItemKind::Sequence(a)), Some(ItemKind::Sequence(b))) if a.is_same(b));
        let graphics_same = q.video_tracks.iter().flat_map(|t| &t.items).all(|c| s.project.podcast_graphics.get(&c.item) == old.podcast_graphics.get(&c.item));
        if graphics_same && (shared || old_q.is_some_and(|o| serde_json::to_string(o).ok() == serde_json::to_string(q).ok())) {
            continue;
        }
        let Some(after) = crate::cut_check::cut_list(&s.project, *id) else { continue };
        let mut lines = vec![format!("seq {} \"{name}\":", id.0)];
        match crate::cut_check::cut_list(&old, *id) {
            None => lines.push(format!("  new: {}, {} pieces", crate::cut_check::tc(after.duration), after.segs.len())),
            Some(before) => lines.extend(crate::edit_apply::diff(s, &b, *id, &before, &after).into_iter().map(|l| format!("  {}", l.trim_start()))),
        }
        // graphics whose content (text, look) changed: the diff above only sees footage
        let graphic_ids: Vec<u64> = q
            .video_tracks
            .iter()
            .flat_map(|t| &t.items)
            .map(|c| c.item)
            .filter(|g| s.project.podcast_graphics.get(g) != old.podcast_graphics.get(g))
            .map(|g| g.0)
            .collect();
        if !graphic_ids.is_empty() {
            lines.push(format!("  graphics changed: items {graphic_ids:?} (project.summary {{item: {}}} shows their text)", id.0));
        }
        changes.extend(lines);
    }
    for id in seqs(&old).iter().filter(|id| !now.contains(id)) {
        changes.push(format!("seq {} \"{}\": removed", id.0, old.item(*id).map(|i| i.name.as_str()).unwrap_or("")));
    }
    if s.project.agent_notes != old.agent_notes {
        changes.push("notes changed (project.summary shows them)".into());
    }
    if changes.is_empty() {
        changes.push("no change to any sequence".into());
    }
    Ok(json!({"since": from, "changes": changes}))
}

/// Notes keep their lines (they are the agent's own map) but are bounded.
fn clip_text_lines(t: &str, max: usize) -> String {
    if t.chars().count() <= max {
        return t.to_string();
    }
    let mut s: String = t.chars().take(max).collect();
    s.push_str("...");
    s
}

fn set_notes(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "project.notes.set";
    let text = match p.get("text") {
        Some(Value::String(t)) => t.clone(),
        _ => return Err(bad(CMD, "need `text` (a string; \"\" clears the notes)")),
    };
    let append = match p.get("append") {
        None | Some(Value::Null) => false,
        Some(v) => v.as_bool().ok_or_else(|| bad(CMD, "append must be true or false"))?,
    };
    let joined = if append && !s.project.agent_notes.is_empty() { format!("{}\n{text}", s.project.agent_notes) } else { text };
    let n = joined.chars().count();
    if n > NOTES_MAX {
        return Err(bad(CMD, format!("notes are limited to {NOTES_MAX} characters ({n} given): keep a short map")));
    }
    s.edit("Agent Notes", |pr, _| {
        pr.agent_notes = joined;
        Ok(())
    })?;
    Ok(json!({"chars": n}))
}

pub fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: "project.summary",
            label: "Project Summary",
            menu: &[],
            shortcut: None,
            params: r#"{"detail":"brief"|"short"|"full"? (short default: long tracks as runs of one source; brief: sequences, media, issues and last change only), "item":sequenceId?, "since":path|steps|label? (only what changed since an earlier copy of the project file, N undo steps of this session, or an undo step's label: per sequence length before -> after, source ranges removed/added with their words, picture/caption/graphic changes, new cut problems)} -> the whole project in one small read for revising it: changed (last change), issues (cut problems now, count), notes (from project.notes.set), sequences {id,name,size,fps,duration,tracks ("V3 A2 C1, 48 clips"), edit:["V1 #clip start-end source @in-out x speed fx:..."], graphics ["V3 #clip start-end item N \"name\": layer: text"], captions [{track,look,count,first,last}], markers}, media, next. Seconds. First call of any revision."#,
            enabled: always,
            run: |s, p| summary(s, p),
            journal: false,
        },
        CommandSpec {
            id: "project.notes.set",
            label: "Set Agent Notes",
            menu: &[],
            shortcut: None,
            params: r#"{"text":str ("" clears), "append":bool?} -> {chars}. Notes saved in the project for the next session (project.summary shows them): which item is the lower third, caption preset, where the cuts came from. Max 8000 chars."#,
            enabled: always,
            run: set_notes,
            journal: true,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session() -> Session {
        let mut s = Session::default();
        s.execute("file.newSequence", json!({"width":1080,"height":1920,"fps":30,"video":3,"audio":1})).unwrap();
        s
    }

    #[test]
    fn notes_round_trip_through_save_and_reopen() {
        let dir = std::env::temp_dir().join(format!("fc-notes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("p.assembly").to_string_lossy().to_string();
        let mut s = session();
        s.execute("project.notes.set", json!({"text":"lower third = item 41"})).unwrap();
        s.execute("project.notes.set", json!({"text":"captions: preset bold","append":true})).unwrap();
        s.execute("file.saveAs", json!({"path": path})).unwrap();
        let mut r = Session::default();
        r.execute("file.open", json!({"path": path})).unwrap();
        let sum = r.execute("project.summary", json!({})).unwrap();
        assert_eq!(sum["notes"], "lower third = item 41\ncaptions: preset bold", "{sum}");
        // undo restores the previous notes
        s.execute("edit.undo", json!({})).unwrap();
        assert_eq!(s.project.agent_notes, "lower third = item 41");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn notes_reject_hostile_params() {
        let mut s = session();
        assert!(s.execute("project.notes.set", json!({})).is_err());
        assert!(s.execute("project.notes.set", json!({"text": 5})).is_err());
        assert!(s.execute("project.notes.set", json!({"text":"a","append":"yes"})).is_err());
        assert!(s.execute("project.notes.set", json!({"text": "x".repeat(NOTES_MAX + 1)})).is_err());
        assert!(s.execute("project.summary", json!({"detail":"huge"})).is_err());
        assert!(s.execute("project.summary", json!({"item": 999_999})).is_err());
    }

    #[test]
    fn summary_lists_clips_graphics_and_captions_compactly() {
        let mut s = session();
        let r = s
            .execute("podcast.graphic.new", json!({"time":1,"duration":3,"commands":[{"id":"layer.newText","params":{"text":"Jane Doe","name":"LT Name"}}]}))
            .unwrap();
        let item = r["item"].as_u64().unwrap();
        s.execute("captions.newTrack", json!({})).ok();
        let sum = s.execute("project.summary", json!({})).unwrap();
        let seq = &sum["sequences"][0];
        assert_eq!(seq["size"], json!([1080, 1920]), "{sum}");
        let g = seq["graphics"][0].as_str().unwrap();
        assert!(g.contains(&format!("item {item}")) && g.contains("Jane Doe"), "{sum}");
        // the how-to-revise block names this project's tools (graphics here) and stays small
        let revise = sum["revise"].to_string();
        assert!(revise.contains("podcast.graphic.fromSpec") && revise.contains("file.exportStills") && revise.len() < 1500, "{revise}");
        let mut data = sum.clone();
        data.as_object_mut().unwrap().remove("revise");
        assert!(data.to_string().len() < 2000, "{}", data.to_string().len());
    }

    #[test]
    fn summary_says_shape_last_change_and_since_shows_only_what_changed() {
        let mut s = Session::default();
        s.open_test_fixture().expect("fixture");
        let sum = s.execute("project.summary", json!({})).unwrap();
        let seq = &sum["sequences"][0];
        assert!(seq["tracks"].as_str().unwrap().contains(" clips"), "{sum}");
        assert!(sum["changed"].as_str().unwrap().contains("since="), "{sum}");
        let brief = s.execute("project.summary", json!({"detail": "brief"})).unwrap();
        assert!(brief.get("revise").is_none() && brief.get("next").is_none() && brief["sequences"][0]["edit"].is_array(), "{brief}");
        assert!(sum["issues"].as_str().is_some(), "{sum}");
        // nothing changed yet in this session: no step to compare with
        assert!(s.execute("project.summary", json!({"since": 1})).is_err());
        s.execute("timeline.razor", json!({"seconds": 0.5})).unwrap();
        let sum = s.execute("project.summary", json!({})).unwrap();
        assert!(sum["changed"].as_str().unwrap().starts_with("this session: 1 step(s)"), "{sum}");
        let d = s.execute("project.summary", json!({"since": 1})).unwrap();
        assert!(d["since"].as_str().unwrap().starts_with("1 undo step(s) ago"), "{d}");
        let text = d["changes"].to_string();
        assert!(text.contains("no change to what is heard or seen") || text.contains("no change to any sequence"), "a razor changes nothing seen: {text}");
        assert!(d.to_string().len() < 1200, "{d}");
        // a label works the same; an unknown label says what there is
        assert!(s.execute("project.summary", json!({"since": "razor"})).is_ok());
        let e = s.execute("project.summary", json!({"since": "no such step"})).unwrap_err().to_string();
        assert!(e.contains("undo step"), "{e}");
        // against an earlier copy of the file: a removed clip shows as removed footage
        let dir = std::env::temp_dir().join(format!("fc-since-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let old = dir.join("before.assembly").to_string_lossy().to_string();
        s.execute("file.saveAs", json!({"path": old})).unwrap();
        let mut r = Session::default();
        r.execute("file.open", json!({"path": old})).unwrap();
        r.execute("sequence.rippleDelete", json!({"from": 0.2, "to": 0.9})).unwrap();
        let d = r.execute("project.summary", json!({"since": old})).unwrap();
        assert!(d["changes"].to_string().contains("length "), "{d}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn long_tracks_are_runs_in_short_and_every_clip_in_full() {
        let mut s = Session::default();
        s.open_test_fixture().expect("fixture");
        for k in 1..60 {
            s.execute("timeline.razor", json!({"seconds": k as f64 * 0.1})).ok();
        }
        let short = s.execute("project.summary", json!({})).unwrap();
        let full = s.execute("project.summary", json!({"detail":"full"})).unwrap();
        assert!(short.to_string().len() < full.to_string().len(), "{short}");
        assert!(short.to_string().contains("shortened") || full.to_string().len() < 6000, "{short}");
    }
}
