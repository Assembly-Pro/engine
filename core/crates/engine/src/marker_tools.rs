//! Marker editing shared by sequence and clip markers (the reference editor's Marker dialog).
//!
//! Marker ids are project-unique, so `markers.edit` and `markers.clearCurrent {"marker": id}`
//! find a marker wherever it lives: on a sequence, on a master clip (clip markers, media time) or
//! on a timeline clip instance (imported clip markers, media time).

use assembly_project::{ItemKind, Label, Marker, MarkerId, MarkerKind, Project};
use assembly_time::{Tick, parse_timecode};
use serde_json::{Value, json};

use crate::commands::{bad, str_p, u64_p};
use crate::{Result, Session};

pub fn kind_name(k: MarkerKind) -> &'static str {
    match k {
        MarkerKind::Comment => "comment",
        MarkerKind::Chapter => "chapter",
        MarkerKind::Segmentation => "segmentation",
        MarkerKind::WebLink => "webLink",
        MarkerKind::FlashCue => "flashCue",
    }
}

pub fn kind_from_name(s: &str) -> Option<MarkerKind> {
    [MarkerKind::Comment, MarkerKind::Chapter, MarkerKind::Segmentation, MarkerKind::WebLink, MarkerKind::FlashCue]
        .into_iter()
        .find(|k| kind_name(*k).eq_ignore_ascii_case(s) || (s.eq_ignore_ascii_case("web link") && *k == MarkerKind::WebLink))
}

/// Every marker list of the project (sequence markers, master clip markers, clip instance markers).
fn lists_mut(p: &mut Project) -> impl Iterator<Item = &mut Vec<Marker>> {
    p.items.values_mut().flat_map(|it| {
        let mut v: Vec<&mut Vec<Marker>> = Vec::new();
        match &mut it.kind {
            ItemKind::Media(m) => v.push(&mut m.markers),
            ItemKind::Sequence(q) => {
                let q = &mut **q;
                v.push(&mut q.markers);
                for t in q.video_tracks.iter_mut().chain(q.audio_tracks.iter_mut()) {
                    v.extend(t.items.iter_mut().map(|c| &mut c.markers));
                }
            }
            _ => {}
        }
        v
    })
}

/// A marker anywhere in the project.
pub fn find(p: &Project, id: MarkerId) -> Option<&Marker> {
    p.items.values().find_map(|it| {
        if let Some(m) = it.as_media() {
            return m.markers.iter().find(|k| k.id == id);
        }
        let q = it.as_sequence()?;
        q.markers.iter().chain(q.all_tracks().flat_map(|t| t.items.iter().flat_map(|c| &c.markers))).find(|k| k.id == id)
    })
}

/// `markers.edit`: name, comment, colour, type, start (`time`) and duration (`duration` ticks,
/// `durationFrames` or `durationTimecode`) of any marker; one undo step.
pub(crate) fn edit(s: &mut Session, p: &Value) -> Result<Value> {
    let id = u64_p(p, "marker").map(MarkerId).ok_or_else(|| bad("markers.edit", "need `marker`"))?;
    if find(&s.project, id).is_none() {
        return Err(bad("markers.edit", "no such marker"));
    }
    let rate = s.sequence_rate();
    let dur = match (p.get("duration").and_then(Value::as_i64), p.get("durationFrames").and_then(Value::as_i64), str_p(p, "durationTimecode")) {
        (Some(t), _, _) => Some(Tick(t)),
        (_, Some(f), _) => Some(rate.tick_of(f)),
        (_, _, Some(tc)) => Some(rate.tick_of(parse_timecode(tc, rate, false, 0).map_err(|e| bad("markers.edit", format!("duration: {}", e.0)))?)),
        _ => None,
    };
    if dur.is_some_and(|d| d < Tick::ZERO) {
        return Err(bad("markers.edit", "the duration can't be negative"));
    }
    let kind = match str_p(p, "kind") {
        Some(k) => Some(kind_from_name(k).ok_or_else(|| bad("markers.edit", format!("unknown marker type `{k}`")))?),
        None => None,
    };
    let start = p.get("time").and_then(Value::as_i64).map(|t| Tick(t.max(0)));
    let p = p.clone();
    s.edit("Edit Marker", |pr, _| {
        for list in lists_mut(pr) {
            let Some(m) = list.iter_mut().find(|m| m.id == id) else { continue };
            if let Some(n) = str_p(&p, "name") {
                m.name = n.into();
            }
            if let Some(c) = str_p(&p, "comment") {
                m.comment = c.into();
            }
            if let Some(c) = str_p(&p, "color").and_then(Label::from_name) {
                m.color = c;
            }
            if let Some(k) = kind {
                m.kind = k;
            }
            if let Some(d) = dur {
                m.duration = d;
            }
            if let Some(t) = start {
                m.start = t;
                list.sort_by_key(|m| m.start);
            }
            return Ok(());
        }
        Ok(())
    })?;
    Ok(Value::Null)
}

/// `markers.clearCurrent {"marker": id}`: delete one marker wherever it is.
pub(crate) fn delete(s: &mut Session, id: MarkerId) -> Result<Value> {
    if find(&s.project, id).is_none() {
        return Err(bad("markers.clearCurrent", "no such marker"));
    }
    s.edit("Clear Marker", |pr, _| {
        lists_mut(pr).for_each(|l| l.retain(|m| m.id != id));
        Ok(())
    })?;
    Ok(json!({"marker": id.0}))
}

/// A marker's `color` param: a label colour name in any case (default Green). An unknown name is an
/// error listing the colours (it used to become Green without a word).
pub(crate) fn marker_color(cmd: &str, p: &Value) -> Result<Label> {
    match p.get("color") {
        None | Some(Value::Null) => Ok(Label::Green),
        Some(v) => v.as_str().and_then(Label::from_name).ok_or_else(|| {
            let names: Vec<&str> = Label::ALL.iter().map(|l| l.name()).collect();
            bad(cmd, format!("unknown colour {v}: use one of {}", names.join(", ")))
        }),
    }
}

/// MC-027: `markers.add` on a clip: `"target":"source"` = the Source monitor item at its playhead,
/// `"clip": id` = the timeline clip at the playhead (or `time`, sequence ticks). The marker lands
/// on the master clip in media time, so it shows on every use of the clip and in the Source
/// monitor; clips without a master clip (nests, graphics) keep it on the instance.
pub(crate) fn add_clip_marker(s: &mut Session, p: &Value) -> Result<Value> {
    let rate = s.sequence_rate();
    let name = str_p(p, "name").unwrap_or("").to_string();
    let comment = str_p(p, "comment").unwrap_or("").to_string();
    let color = marker_color("markers.add", p)?;
    let duration = p.get("durationFrames").and_then(Value::as_i64).map(|f| rate.tick_of(f).max(Tick::ZERO)).unwrap_or_default();
    // (owner item, instance clip for non-media items, media time)
    let (owner, instance, at) = if let Some(c) = u64_p(p, "clip").map(assembly_project::ClipId) {
        let t = p.get("time").and_then(Value::as_i64).map(Tick).unwrap_or(s.playhead());
        let (_, ti) = s.active_sequence().and_then(|q| q.find_item(c)).ok_or_else(|| bad("markers.add", "no such clip"))?;
        if t < ti.start || t >= ti.end() {
            return Err(bad("markers.add", "the playhead is not over the clip"));
        }
        let mt = ti.source_time_at(t);
        match crate::clip_ops::media_root(&s.project, ti.item) {
            Some((root, _, _)) => (Some(root), None, mt),
            None => (None, Some(c), mt),
        }
    } else {
        let item = s.state.source_item.ok_or_else(|| bad("markers.add", "no clip in the Source monitor"))?;
        let root = crate::clip_ops::media_root(&s.project, item).map(|r| r.0).or_else(|| s.project.sequence(item).map(|_| item));
        (Some(root.ok_or_else(|| bad("markers.add", "this item can't hold markers"))?), None, s.state.source_playhead)
    };
    let label = "Add Marker";
    let id = if let Some(c) = instance {
        s.edit_sequence(label, |q, ctx, _| {
            let id = MarkerId(ctx.alloc());
            let (_, ti) = q.find_item_mut(c).ok_or(crate::EngineError::NoSequence)?;
            ti.markers.push(Marker { id, start: at, duration, name, comment, kind: MarkerKind::Comment, color });
            ti.markers.sort_by_key(|m| m.start);
            Ok(id)
        })?
    } else {
        let owner = owner.ok_or_else(|| bad("markers.add", "no clip"))?;
        s.edit(label, |pr, _| {
            let id = MarkerId(pr.alloc_id());
            let list = match pr.item_mut(owner).map(|i| &mut i.kind) {
                Some(ItemKind::Media(m)) => &mut m.markers,
                Some(ItemKind::Sequence(q)) => &mut q.markers,
                _ => return Err(bad("markers.add", "this item can't hold markers")),
            };
            list.push(Marker { id, start: at, duration, name, comment, kind: MarkerKind::Comment, color });
            list.sort_by_key(|m| m.start);
            Ok(id)
        })?
    };
    Ok(json!({"marker": id.0, "clipMarker": true}))
}

/// MC-027: a timeline clip's markers (its master clip's and its own) with the sequence time each
/// shows at; markers outside the clip's used range are left out.
pub fn clip_markers(p: &Project, ti: &assembly_project::TrackItem) -> Vec<(Marker, Tick)> {
    let master = crate::clip_ops::media_root(p, ti.item).map(|(_, m, _)| m.markers.as_slice()).unwrap_or_default();
    let speed = if ti.speed.abs() > 1e-9 { ti.speed.abs() } else { 1.0 };
    master
        .iter()
        .chain(&ti.markers)
        .filter_map(|m| {
            let rel = Tick(((m.start - ti.source_in).0 as f64 / speed).round() as i64);
            let t = if ti.reverse { ti.end() - rel } else { ti.start + rel };
            (t >= ti.start && t < ti.end()).then(|| (m.clone(), t))
        })
        .collect()
}

const COLUMNS: [&str; 7] = ["Marker Name", "Description", "In", "Out", "Duration", "Marker Type", "Color"];

fn kind_label(k: MarkerKind) -> &'static str {
    match k {
        MarkerKind::Comment => "Comment",
        MarkerKind::Chapter => "Chapter",
        MarkerKind::Segmentation => "Segmentation",
        MarkerKind::WebLink => "WebLink",
        MarkerKind::FlashCue => "FlashCue",
    }
}

fn csv_field(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s.to_string() }
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\n', "<br>")
}

/// The active sequence's markers as table rows (the [`COLUMNS`]).
fn rows(s: &Session) -> Result<(String, Vec<[String; 7]>)> {
    let q = s.active_sequence().ok_or(crate::EngineError::NoSequence)?;
    let (rate, df, start) = (q.settings.frame_rate, q.settings.drop_frame, q.start_timecode);
    let tc = |t: Tick, off: i64| assembly_time::format_timecode_frames(rate.frame_at(t).saturating_add(off), rate, df);
    let name = s.state.active_sequence.and_then(|i| s.project.item(i)).map(|i| i.name.clone()).unwrap_or_default();
    let rows = q
        .markers
        .iter()
        .map(|m| {
            [
                m.name.clone(),
                m.comment.clone(),
                tc(m.start, start),
                tc(m.start + m.duration, start),
                tc(m.duration, 0),
                kind_label(m.kind).to_string(),
                m.color.name().to_string(),
            ]
        })
        .collect();
    Ok((name, rows))
}

/// MC-052 / EXP-085: `markers.export {"path", "format":"csv|html"}` writes the active sequence's
/// markers (name, description, In, Out, duration, type, colour). Format defaults to the extension.
pub(crate) fn export(s: &mut Session, p: &Value) -> Result<Value> {
    let path = str_p(p, "path").ok_or_else(|| bad("markers.export", "need `path`"))?;
    let html = match str_p(p, "format") {
        Some(f) if f.eq_ignore_ascii_case("html") => true,
        Some(f) if f.eq_ignore_ascii_case("csv") => false,
        Some(f) => return Err(bad("markers.export", format!("unknown format `{f}` (csv, html)"))),
        None => path.to_ascii_lowercase().ends_with(".html") || path.to_ascii_lowercase().ends_with(".htm"),
    };
    let (name, rows) = rows(s)?;
    let text = if html {
        let head: String = COLUMNS.iter().map(|c| format!("<th>{c}</th>")).collect();
        let body: String =
            rows.iter().map(|r| format!("<tr>{}</tr>\n", r.iter().map(|c| format!("<td>{}</td>", html_escape(c))).collect::<String>())).collect();
        let title = html_escape(&name);
        format!(
            "<!DOCTYPE html>\n<html><head><meta charset=\"utf-8\"><title>{title} markers</title></head><body>\n<h1>{title}</h1>\n<table border=\"1\" cellpadding=\"4\">\n<tr>{head}</tr>\n{body}</table>\n</body></html>\n"
        )
    } else {
        let mut t = COLUMNS.join(",") + "\n";
        for r in &rows {
            t += &(r.iter().map(|c| csv_field(c)).collect::<Vec<_>>().join(",") + "\n");
        }
        t
    };
    std::fs::write(path, text).map_err(|e| crate::EngineError::Other(format!("{path}: {e}")))?;
    Ok(json!({"path": path, "markers": rows.len(), "format": if html { "html" } else { "csv" }}))
}

/// Split one CSV (or tab-separated) text into records, honouring quoted fields.
fn parse_csv(text: &str) -> Vec<Vec<String>> {
    let sep = if text.lines().next().is_some_and(|l| l.contains('\t')) { '\t' } else { ',' };
    let (mut out, mut row, mut field, mut quoted) = (Vec::new(), Vec::new(), String::new(), false);
    let mut it = text.trim_start_matches('\u{feff}').chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '"' if quoted && it.peek() == Some(&'"') => {
                field.push('"');
                it.next();
            }
            '"' => quoted = !quoted,
            c if c == sep && !quoted => row.push(std::mem::take(&mut field)),
            '\r' if !quoted => {}
            '\n' if !quoted => {
                row.push(std::mem::take(&mut field));
                out.push(std::mem::take(&mut row));
            }
            c => field.push(c),
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        out.push(row);
    }
    out
}

/// MC-053: `markers.import {"path"}` adds the markers of a marker CSV (the export's columns; at
/// least `In`; `Marker Name`, `Description`, `Duration` or `Out`, `Marker Type`, `Color` are
/// optional) to the active sequence in one undo step.
pub(crate) fn import(s: &mut Session, p: &Value) -> Result<Value> {
    const MAX_BYTES: u64 = 16 << 20;
    let path = str_p(p, "path").ok_or_else(|| bad("markers.import", "need `path`"))?;
    let len = std::fs::metadata(path).map_err(|e| crate::EngineError::Other(format!("{path}: {e}")))?.len();
    if len > MAX_BYTES {
        return Err(bad("markers.import", "the file is too large for a marker list"));
    }
    let text = std::fs::read_to_string(path).map_err(|e| crate::EngineError::Other(format!("{path}: {e}")))?;
    let recs = parse_csv(&text);
    let head = recs.first().ok_or_else(|| bad("markers.import", "the file is empty"))?;
    let col = |n: &str| head.iter().position(|h| h.trim().eq_ignore_ascii_case(n));
    let c_in = col("In").ok_or_else(|| bad("markers.import", "no `In` column"))?;
    let (c_name, c_desc, c_out, c_dur, c_kind, c_color) =
        (col("Marker Name"), col("Description"), col("Out"), col("Duration"), col("Marker Type"), col("Color"));
    let q = s.active_sequence().ok_or(crate::EngineError::NoSequence)?;
    let (rate, df, start) = (q.settings.frame_rate, q.settings.drop_frame, q.start_timecode);
    let get = |r: &Vec<String>, c: Option<usize>| c.and_then(|c| r.get(c)).map(|v| v.trim().to_string()).unwrap_or_default();
    let mut new = Vec::new();
    for (i, r) in recs.iter().enumerate().skip(1) {
        if r.iter().all(|f| f.trim().is_empty()) {
            continue;
        }
        let frame = |v: &str| parse_timecode(v, rate, df, 0).map_err(|e| bad("markers.import", format!("row {}: `{v}`: {}", i + 1, e.0)));
        let a = (frame(&get(r, Some(c_in)))? - start).max(0);
        let dur = match (get(r, c_dur), get(r, c_out)) {
            (d, _) if !d.is_empty() => frame(&d)?,
            (_, o) if !o.is_empty() => (frame(&o)? - start - a).max(0),
            _ => 0,
        };
        let kind = kind_from_name(&get(r, c_kind)).unwrap_or_default();
        new.push((rate.tick_of(a), rate.tick_of(dur), get(r, c_name), get(r, c_desc), kind, Label::from_name(&get(r, c_color)).unwrap_or(Label::Green)));
    }
    let n = new.len();
    s.edit_sequence("Import Markers", |q, ctx, _| {
        for (start, duration, name, comment, kind, color) in new {
            q.markers.push(Marker { id: MarkerId(ctx.alloc()), start, duration, name, comment, kind, color });
        }
        q.markers.sort_by_key(|m| m.start);
        Ok(())
    })?;
    Ok(json!({"markers": n}))
}
