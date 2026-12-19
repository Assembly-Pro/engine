//! Brief replies (the CLI default; `--full` prints the engine's answer as it is): per command, drop what an
//! agent never acts on and what the same answer already says once. Every answer is re-read on every later
//! turn of an agent's job, so a field nobody uses costs many times over.
//!
//! Only this CLI's brief output changes: the engine, the app, Chat and `--full` get every field.
//! Each rule below is backed by the engine gym's session logs (54 agent runs, 2026-12-02): the dropped
//! field was never read afterwards, or it repeats another field of the same answer.

use serde_json::{Map, Value, json};

/// Fields a brief `run`/`apply` line keeps even when long: what the next step acts on. Without them an
/// agent re-runs the build with `--full` (the gym logs: half the `sequence.fromTranscript` and every
/// `footage.roughCut` build ran with `--full`).
pub fn keep(id: &str) -> &'static [&'static str] {
    match id {
        // the kept story: [item, in, out, "first words … last words"] per clip; `snap` (after [`shape`]: only the
        // words left in and the edges past a seconds range, `rangeEdges`), so a reported edge is not re-trimmed by hand
        // `joins` (lane A 12-03): the join report, measured in the sound: ROUGH lines with their options
        "sequence.fromTranscript" | "sequence.fromSelects" => &["ranges", "snap", "joins"],
        // a hand cut's joins left rough (`snap.rough`: no gap in the sound there), so the agent can move them
        "sequence.rippleDelete" | "edit.rippleDelete" | "timeline.trim" | "sequence.cutList" | "sequence.applyEditList" => &["snap", "joins"],
        "sequence.tighten" | "shorts.make" | "sequence.makeShort" | "episode.make" | "sequence.reorderRanges" | "sequence.move" => &["joins"],
        "cut.report" | "cut.join" => &["joins", "line"],
        "cut.shorter" => &["menu", "closest", "floor", "note", "joins"],
        // the cut, one line per piece, and the b-roll left to place
        "footage.roughCut" => &["segments", "broll", "joins"],
        // the verbs whose own answer is the point (the rest answer as the action they ran: `verb_shape`)
        // `look sources` / `look item=`: the source sheet(s) and their row labels (which clip, which times) are the answer
        "look" => &["storyboard", "stills", "sheet", "sheets", "rows"],
        "add" => &["added", "items", "outline", "source"],
        // a green / blue screen keyed clean: what the engine measured and cropped, said once
        "effects.apply" => &["key"],
        "audio.levels" | "sound" => &["tracks", "mix", "music", "defaults"],
        // what the engine moved on its own (captions clear of faces and the page's text), said once
        "page.place" => &["physics"],
        // the face (and the thing in front) under a page, as the page was given it (`--face-*` CSS variables)
        "podcast.graphic.replay" | "page" => &["face", "inFront", "pastEnd", "moved", "pageErrors"],
        _ => &[],
    }
}

/// The brief form of `id`'s answer.
pub fn shape(id: &str, mut v: Value) -> Value {
    let Some(o) = v.as_object_mut() else { return v };
    let had = !o.is_empty();
    snap(o);
    joins(o);
    ticks(o);
    storyboard(o);
    o.remove("next");
    match id {
        "cut.join" => cut_join(o),
        "qc.physics" => physics(o),
        "podcast.graphic.replay" | "page.place" => page(o),
        "file.exportStills" => stills(o),
        "qc.fix" => qc(o),
        "qc.review" => {
            qc(o);
            frame_sources(o);
        }
        "sequence.tighten" => tighten(o),
        // a move's joins: the ROUGH ones (with their options) among the three it made (`seams`), next to the counts
        "sequence.move" => {
            let seams: Vec<f64> = o.remove("seams").and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
            let at = |l: &str| l.split_once(" @").and_then(|(_, r)| r.split(' ').next()).and_then(|t| t.parse::<f64>().ok());
            if let Some(Value::Array(lines)) = o.get_mut("joins").and_then(|j| j.get_mut("lines")) {
                lines.retain(|l| l.as_str().is_some_and(|l| l.contains("ROUGH") && at(l).is_some_and(|t| seams.iter().any(|s| (s - t).abs() < 0.5))));
            }
            joins(o);
        }
        "episode.make" => episode(o),
        "footage.roughCut" => rough_cut(o),
        "audio.levels" => sound(o),
        "transcript.createCaptions" | "captions.position" => placed(o),
        // captions on a review timeline: one report line per short says it all
        "captions" if o.contains_key("report") => {
            o.remove("shorts");
        }
        _ => {}
    }
    // a change whose whole answer was tick echoes: say it worked
    if had && o.is_empty() {
        o.insert("ok".into(), Value::Bool(true));
    }
    v
}

/// Captions placed clear of faces: the placement's one line (size, block, faces, safe zone) is the answer, so a
/// caption change needs no still to see where they went; the measurements behind it stay in `--full`.
fn placed(o: &mut Map<String, Value>) {
    let line = match o.get("placed") {
        Some(p) => p.get("line").cloned(),
        None => o.remove("line"),
    };
    if let Some(Value::String(l)) = line {
        o.remove("placed");
        o.insert("report".into(), json!([l]));
        // the line leads an apply list (cut at 160): flags that say nothing new go
        o.remove("highlight");
        o.remove("replaced");
        if o.get("corrected").and_then(Value::as_u64) == Some(0) {
            o.remove("corrected");
        }
    }
}

/// `joins` (cut commands): the counts and the ROUGH lines with their options; `more` is always the same pointer
/// (`cut.report full=true`) and an empty `lines` says nothing the counts don't.
fn joins(o: &mut Map<String, Value>) {
    let Some(Value::Object(j)) = o.get_mut("joins") else { return };
    j.remove("more");
    if matches!(j.get("lines"), Some(Value::Array(a)) if a.is_empty()) {
        j.remove("lines");
    }
    // `snap.rough` repeats the ROUGH join lines (which carry the options) as bare times
    let rough = j.get("rough").and_then(Value::as_u64).unwrap_or(0);
    if let Some(Value::Object(sn)) = o.get_mut("snap")
        && sn.get("rough").and_then(|r| r["at"].as_array()).is_some_and(|a| a.len() as u64 <= rough)
    {
        sn.remove("rough");
        if sn.is_empty() {
            o.remove("snap");
        }
    }
}

/// Times in ticks (`start`, `end`, `delta`: whole numbers of 1/254016000000 s) echoed by a change: agents work in
/// seconds and never read them back (the gym logs).
fn ticks(o: &mut Map<String, Value>) {
    o.retain(|k, x| !(matches!(k.as_str(), "start" | "end" | "delta") && x.as_i64().is_some_and(|n| n.abs() >= 100_000_000)));
}

/// `look storyboard`: a layer that plays on in the next shot unchanged is `V8 =` there (its source second still
/// shown), and a motion graphic's `(qc.motion ...)` pointer is given once. The head line says how to read it.
fn storyboard(o: &mut Map<String, Value>) {
    let Some(Value::Array(lines)) = o.get("storyboard") else { return };
    let Some(lines) = lines.iter().map(|l| l.as_str().map(str::to_string)).collect::<Option<Vec<String>>>() else { return };
    let src = |seg: &str| -> (String, Option<String>) {
        // `V7 "a.mp4" src 2.86s [-0,786 ...]` -> key without the source second, and that second
        match seg.split_once(" src ").and_then(|(a, b)| b.split_once(' ').map(|(t, rest)| (a, t, rest)).or(Some((a, b, "")))) {
            Some((a, t, rest)) if t.ends_with('s') => (format!("{a} {rest}").replace("[-0,", "[0,"), Some(t.to_string())),
            _ => (seg.replace("[-0,", "[0,"), None),
        }
    };
    let mut prev: Vec<String> = Vec::new();
    let mut pointed: Vec<String> = Vec::new();
    let mut out = Vec::new();
    let mut same = false;
    for (i, l) in lines.iter().enumerate() {
        let Some((left, screen)) = l.split_once(" | ").filter(|_| i > 0) else {
            out.push(l.clone());
            continue;
        };
        let mut keys = Vec::new();
        let mut segs = Vec::new();
        for seg in screen.split("; ") {
            let (key, t) = src(seg);
            let track = seg.split(' ').next().unwrap_or("");
            if prev.contains(&key) && track.starts_with('V') {
                same = true;
                segs.push(match &t {
                    Some(t) => format!("{track} = src {t}"),
                    None => format!("{track} ="),
                });
            } else {
                let mut seg = seg.to_string();
                if let Some(p) = seg.find(" (qc.motion ").map(|p| seg[p..].to_string()) {
                    if pointed.contains(&p) {
                        seg = seg.replace(&p, "");
                    } else {
                        pointed.push(p);
                    }
                }
                segs.push(seg);
            }
            keys.push(key);
        }
        prev = keys;
        out.push(format!("{left} | {}", segs.join("; ")));
    }
    if same && let Some(h) = out.first_mut() {
        h.push_str(" (`V8 =`: that layer plays on from the shot above)");
    }
    o.insert("storyboard".into(), Value::Array(out.into_iter().map(Value::String).collect()));
}

/// `cut join=`: the join's line (verdict + options), its length and how the edges moved; `set` echoes the call,
/// except its note when the engine could not do what was asked (`pauseNote`).
fn cut_join(o: &mut Map<String, Value>) {
    if let Some(Value::Object(set)) = o.remove("set")
        && let Some(n) = set.get("pauseNote")
    {
        o.insert("note".into(), n.clone());
    }
}

/// `check` (`qc.physics`): the verdict, each finding as one line, each kind's fix once, what was fixed, and the
/// "not checked" lines in one line. The measured-and-fine lines and the fixed `scope` note are left out.
fn physics(o: &mut Map<String, Value>) {
    let Some(Value::Array(fs)) = o.get("findings").cloned() else { return };
    let mut lines = Vec::new();
    let mut fixes = Map::new();
    for f in &fs {
        let (check, what) = (f["check"].as_str().unwrap_or(""), f["what"].as_str().unwrap_or(""));
        if what.is_empty() {
            return;
        }
        let at = f["at"].as_f64().filter(|_| !what.contains('@')).map(|t| format!(" @{t}")).unwrap_or_default();
        lines.push(Value::String(format!("{check}{at}: {what}")));
        if let Some(fix) = f["fix"].as_str() {
            fixes.entry(check.to_string()).or_insert(Value::String(fix.to_string()));
        }
    }
    o.insert("findings".into(), Value::Array(lines));
    if !fixes.is_empty() {
        o.insert("fix".into(), Value::Object(fixes));
    }
    if let Some(Value::Array(ls)) = o.remove("lines") {
        let not: Vec<&str> = ls.iter().filter_map(Value::as_str).filter(|l| l.contains("not checked")).collect();
        if !not.is_empty() {
            o.insert("notChecked".into(), Value::String(not.join("; ")));
        }
    }
    o.remove("scope");
}

/// `page`: the clip / item / track ids the next step references. The capture folder (next to the project), the
/// page's source, an empty `audio` and the captions' font facts (they come from the page's own CSS) are dropped.
fn page(o: &mut Map<String, Value>) {
    for k in ["capture", "source", "windows"] {
        o.remove(k);
    }
    if matches!(o.get("audio"), Some(Value::Array(a)) if a.is_empty()) {
        o.remove("audio");
    }
    if let Some(Value::Object(c)) = o.get_mut("captions") {
        c.retain(|k, _| k == "track" || k == "captions" || k == "name");
    }
}

/// `snap` (cut commands): how many cuts moved to a quiet point and why, per reason. The totals beside it
/// already count the snapped cuts and no agent read the reasons; kept: `leftIn` (words left in because no
/// clean cut exists: the user may ask about them), `rangeEdges` (an edge outside a range given in seconds, to keep a
/// word whole: shown so the agent does not re-trim it by hand), `rough` (a join with no clean point in the sound: the
/// agent's cut runs word into word, so it can move it) and `error`.
fn snap(o: &mut Map<String, Value>) {
    let Some(Value::Object(sn)) = o.get_mut("snap") else { return };
    sn.retain(|k, _| k == "leftIn" || k == "rangeEdges" || k == "rough" || k == "error");
    // each edge as one line (`start 0.968: 0.032 s before 1.0`), the shared reason once
    if let Some(Value::Array(es)) = sn.get("rangeEdges") {
        let line = |e: &Value| -> Option<String> {
            let (edge, at, r) = (e["edge"].as_str()?, e["at"].as_f64()?, e["range"].as_array()?);
            let (start, end) = (r.get(r.len().checked_sub(2)?)?.as_f64()?, r.last()?.as_f64()?);
            let (d, side, to) = if edge == "start" { (start - at, "before", start) } else { (at - end, "past", end) };
            Some(format!("{edge} {at}: {:.3} s {side} {to}", d))
        };
        if let Some(lines) = es.iter().map(line).collect::<Option<Vec<String>>>() {
            sn.insert("rangeEdges".into(), json!(lines));
            sn.insert("rangeEdgesWhy".into(), json!("a kept word still sounds past the range: kept whole, never chopped"));
        }
    }
    if sn.is_empty() {
        o.remove("snap");
    }
}

fn text<'a>(o: &'a Map<String, Value>, k: &str) -> &'a str {
    o.get(k).and_then(Value::as_str).unwrap_or("")
}

/// `file.exportStills`: `files` already names every still, their size and folder; `stills` and `size`
/// repeat it, `files` repeats `dir`, and a one-sequence sheet's `order` is always "row by row".
fn stills(o: &mut Map<String, Value>) {
    let files = text(o, "files").to_string();
    if files.is_empty() {
        return;
    }
    if o.get("stills").and_then(Value::as_array).is_some_and(|a| a.iter().filter_map(Value::as_str).all(|n| files.contains(n))) {
        o.remove("stills");
    }
    if let Some([w, h]) = o.get("size").and_then(Value::as_array).map(|a| [a.first().cloned(), a.get(1).cloned()])
        && files.contains(&format!("each {}x{}", w.unwrap_or_default(), h.unwrap_or_default()))
    {
        o.remove("size");
    }
    let dir = text(o, "dir").to_string();
    if !dir.is_empty()
        && let Some(short) = files.strip_suffix(&format!(" in {dir}"))
    {
        o.insert("files".into(), Value::String(short.to_string()));
    }
    if let Some(Value::Object(sh)) = o.get_mut("sheet")
        && sh.get("order").and_then(Value::as_str) == Some("row by row, in time order")
    {
        sh.remove("order");
    }
}

/// `qc.fix` / `qc.review`: `optional` is the count the verdict already gives ("2 optional (all=true lists
/// them)"). Empty lists stay: agents' scripts read `issues` even when there are none (65 times in the logs).
fn qc(o: &mut Map<String, Value>) {
    if o.get("optional").and_then(Value::as_u64).is_some_and(|n| text(o, "verdict").contains(&format!("{n} optional"))) {
        o.remove("optional");
    }
}

/// `qc.review` `frames`: one line per checked moment names the source file of every layer
/// (`V2 "show_138_..._webcam.mp4" src 163.93s ...`): on a long show the same two or three camera files
/// fill most of the answer. A file named in two or more lines is named once under `sources` and the lines
/// say `S1`, `S2`... (`V2 S1 src 163.93s ...`).
fn frame_sources(o: &mut Map<String, Value>) {
    let Some(Value::Array(frames)) = o.get("frames") else { return };
    let lines: Vec<String> = frames.iter().filter_map(Value::as_str).map(str::to_string).collect();
    if lines.len() != frames.len() {
        return;
    }
    // `"<name>" src ` = a layer's source file (graphics and captions have no `src`)
    let named = |l: &str| -> Vec<String> {
        l.split(" src ").filter_map(|part| part.strip_suffix('"')).filter_map(|p| p.rsplit_once(" \"").map(|(_, n)| n.to_string())).collect()
    };
    let mut seen: Vec<(String, usize)> = Vec::new();
    for l in &lines {
        for n in named(l) {
            match seen.iter_mut().find(|(x, _)| *x == n) {
                Some((_, c)) => *c += 1,
                None => seen.push((n, 1)),
            }
        }
    }
    let repeated: Vec<&String> = seen.iter().filter(|(n, c)| *c >= 2 && n.chars().count() > 12).map(|(n, _)| n).collect();
    if repeated.is_empty() {
        return;
    }
    let mut sources = Map::new();
    let mut out = lines;
    for (i, n) in repeated.iter().enumerate() {
        let alias = format!("S{}", i + 1);
        for l in out.iter_mut() {
            *l = l.replace(&format!(" \"{n}\" src "), &format!(" {alias} src "));
        }
        sources.insert(alias, Value::String((*n).clone()));
    }
    o.insert("frames".into(), Value::Array(out.into_iter().map(Value::String).collect()));
    o.insert("sources".into(), Value::Object(sources));
}

/// `sequence.tighten`: `summary` is the first `relay` line word for word (relay lines always show);
/// `shotTails` when there are none.
fn tighten(o: &mut Map<String, Value>) {
    let first = o.get("relay").and_then(Value::as_array).and_then(|r| r.first()).and_then(Value::as_str).map(str::to_string);
    if first.is_some_and(|f| f == text(o, "summary")) {
        o.remove("summary");
    }
    if matches!(o.get("shotTails"), Some(Value::Array(a)) if a.is_empty()) {
        o.remove("shotTails");
    }
}

/// `episode.make`: the report's first line ends with every qc finding ("; qc: a | b | c"); the `findings`
/// list repeats the first five of them. `findingsCount` stays.
fn episode(o: &mut Map<String, Value>) {
    let report: String = o.get("report").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>().join("\n");
    if let Some(Value::Array(f)) = o.get("findings")
        && !f.is_empty()
        && f.iter().filter_map(Value::as_str).all(|x| report.contains(x))
    {
        o.remove("findings");
    }
}

/// `footage.roughCut`: b-roll as one line each (`"item 14 take.mov: no speech, 12.45 s"`) instead of an
/// object with an empty duration for photos.
fn rough_cut(o: &mut Map<String, Value>) {
    let Some(Value::Array(b)) = o.get_mut("broll") else { return };
    for x in b.iter_mut() {
        let (Some(item), Some(name)) = (x["item"].as_u64(), x["name"].as_str()) else { continue };
        let mut line = format!("item {item} {name}");
        if let Some(h) = x["hint"].as_str() {
            line.push_str(&format!(": {h}"));
        }
        if let Some(d) = x["duration"].as_f64() {
            line.push_str(&format!(", {d} s"));
        }
        *x = Value::String(line);
    }
}

/// `sound` (`audio.levels`): per music clip, `askedDb` (the note says what was asked), the fixed `floorDb` and the
/// measures that came out empty (null); a track's default name (`Audio 1` on A1); `usualDuckDb` when a note
/// already gives the usual range.
fn sound(o: &mut Map<String, Value>) {
    if let Some(Value::Array(ts)) = o.get_mut("tracks") {
        for t in ts.iter_mut().filter_map(Value::as_object_mut) {
            let default = t.get("track").and_then(Value::as_str).and_then(|k| k.strip_prefix('A')).map(|n| format!("Audio {n}"));
            if default.is_some() && t.get("name").and_then(Value::as_str) == default.as_deref() {
                t.remove("name");
            }
        }
    }
    let Some(Value::Array(music)) = o.get_mut("music") else { return };
    let mut usual = false;
    for m in music.iter_mut().filter_map(Value::as_object_mut) {
        m.remove("askedDb");
        m.remove("floorDb");
        m.retain(|_, x| !x.is_null());
        usual |= m.get("note").and_then(Value::as_str).is_some_and(|n| n.contains("usual"));
    }
    if usual {
        o.remove("usualDuckDb");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn stills_say_each_fact_once() {
        let dir = "/abs/out/stills";
        let v = json!({"cutlist": "wrote /abs/out/cutlist.json + deliverable.json: 3 pieces, 10.000 s, 1920x1080 @30", "dir": dir,
            "files": format!("2 PNGs on disk, each 1920x1080: t001.0.png, t002.0.png in {dir}"), "note": "stills written, not shown",
            "sheet": {"grid": [2, 1], "order": "row by row, in time order", "path": "Main-sheet.png", "px": [640, 180]},
            "size": [1920, 1080], "stills": ["t001.0.png", "t002.0.png"]});
        let s = shape("file.exportStills", v);
        assert_eq!(
            s,
            json!({"cutlist": "wrote /abs/out/cutlist.json + deliverable.json: 3 pieces, 10.000 s, 1920x1080 @30", "dir": dir,
                "files": "2 PNGs on disk, each 1920x1080: t001.0.png, t002.0.png", "note": "stills written, not shown",
                "sheet": {"grid": [2, 1], "path": "Main-sheet.png", "px": [640, 180]}})
        );
        // a still the files line does not name, or mixed sizes: kept
        let v =
            json!({"dir": dir, "files": format!("2 PNGs on disk, sizes 10x10 20x20: a.png, b.png in {dir}"), "size": [10, 10], "stills": ["a.png", "c.png"]});
        let s = shape("file.exportStills", v);
        assert!(s.get("stills").is_some() && s.get("size").is_some(), "{s}");
    }

    #[test]
    fn qc_drops_the_repeated_count_and_keeps_empty_lists() {
        let v = json!({"fixed": [], "left": ["Mix: not checked"], "optional": 2, "verdict": "fixed 0, 1 left; 2 optional (all=true lists them)"});
        assert_eq!(shape("qc.fix", v), json!({"fixed": [], "left": ["Mix: not checked"], "verdict": "fixed 0, 1 left; 2 optional (all=true lists them)"}));
        let v = json!({"issues": [], "frames": ["@1.00s: V1"], "optional": 3, "verdict": "ok: 0 problems"});
        assert_eq!(shape("qc.review", v.clone()), v, "a count the verdict does not give stays; `issues: []` stays for scripts");
    }

    #[test]
    fn review_frames_name_each_repeated_source_once() {
        let cam = "show_138_guest-webcam.mp4";
        let v = json!({"frames": [format!("@1.00s: V2 \"{cam}\" src 3.00s [0,0 1920x1080] fills frame"),
            format!("@9.00s: V2 \"{cam}\" src 12.00s [0,0 1920x1080] fills frame; V3 \"other.mp4\" src 1.00s [960,0 960x1080]"),
            "@20.00s: no video; program frame is black".to_string()], "issues": [], "verdict": "ok"});
        let s = shape("qc.review", v);
        assert_eq!(s["sources"], json!({"S1": cam}));
        assert_eq!(s["frames"][0], "@1.00s: V2 S1 src 3.00s [0,0 1920x1080] fills frame");
        assert_eq!(s["frames"][1], "@9.00s: V2 S1 src 12.00s [0,0 1920x1080] fills frame; V3 \"other.mp4\" src 1.00s [960,0 960x1080]");
        // every source named once: nothing to save, the answer stays as it is
        let one = json!({"frames": [format!("@1.00s: V2 \"{cam}\" src 3.00s")], "verdict": "ok"});
        assert_eq!(shape("qc.review", one.clone()), one);
    }

    #[test]
    fn snap_keeps_only_what_an_agent_acts_on() {
        let s = shape("sequence.fromTranscript", json!({"clips": 3, "snap": {"cuts": 2, "moved": 1, "edges": 0, "why": {"fused": 1}, "duration": [9.0, 9.0]}}));
        assert_eq!(s, json!({"clips": 3}));
        let s = shape("sequence.cutList", json!({"count": 1, "snap": {"cuts": 1, "leftIn": [{"text": "um"}]}}));
        assert_eq!(s, json!({"count": 1, "snap": {"leftIn": [{"text": "um"}]}}));
        // an edge past a seconds range (to keep a word whole) is reported, not hidden: agents re-trimmed them by hand
        let edge = json!([{"range": 1, "edge": "out", "at": 12.4, "why": "a kept word still sounds there"}]);
        let s = shape("sequence.fromTranscript", json!({"clips": 2, "snap": {"cuts": 1, "rangeEdges": edge}}));
        assert_eq!(s, json!({"clips": 2, "snap": {"rangeEdges": edge}}));
        // and a builder's `run` line shows it even when long (else it sits under `more`)
        let long = json!({"clips": 2, "snap": {"rangeEdges": [edge[0].clone(), edge[0].clone(), edge[0].clone()]}});
        let line = crate::script::summarize_keeping(&shape("sequence.fromTranscript", long.clone()), keep("sequence.fromTranscript"));
        assert_eq!(line["snap"], long["snap"], "{line}");
    }

    #[test]
    fn tighten_and_episode_drop_their_repeats() {
        let s = shape("sequence.tighten", json!({"relay": ["removed 0.4 s", "A) ..."], "summary": "removed 0.4 s", "shotTails": [], "after_s": 9.6}));
        assert_eq!(s, json!({"relay": ["removed 0.4 s", "A) ..."], "after_s": 9.6}));
        let s = shape("sequence.tighten", json!({"summary": "removed 0.4 s", "shotTails": [[1, 2]]}));
        assert_eq!(s["summary"], "removed 0.4 s", "no relay: the summary stays");
        let e = json!({"findings": ["Mix: not checked", "cut mid-word \"home\""], "findingsCount": 2,
            "report": ["Episode = sequence 4: 60s; qc: Mix: not checked | cut mid-word \"home\"", "dropped aside"]});
        let s = shape("episode.make", e.clone());
        assert!(s.get("findings").is_none() && s["findingsCount"] == 2, "{s}");
        let mut other = e;
        other["findings"][1] = json!("a finding the report leaves out");
        assert!(shape("episode.make", other).get("findings").is_some());
    }

    #[test]
    fn rough_cut_broll_is_one_line_each() {
        let s = shape(
            "footage.roughCut",
            json!({"broll": [{"duration": null, "hint": "photo", "item": 3, "name": "a.jpg"}, {"duration": 12.45, "hint": "no speech", "item": 14, "name": "b.mov"}]}),
        );
        assert_eq!(s["broll"], json!(["item 3 a.jpg: photo", "item 14 b.mov: no speech, 12.45 s"]));
        assert_eq!(keep("footage.roughCut"), ["segments", "broll", "joins"]);
    }

    #[test]
    fn a_run_line_keeps_the_source_sheets_of_look() {
        let rows: Vec<String> = (1..=7).map(|i| format!("{i} IMG_05{i:02}.MOV 0.0-122.9 s")).collect();
        let sheet = |n: u32| json!({"sheet": format!("/abs/p/Stills/sources-sheet-{n}.png"), "size": "692x1424", "rows": rows});
        let keep = keep("look");
        let many = crate::script::summarize_keeping(&shape("look", json!({"sheets": [sheet(1), sheet(2)]})), keep);
        assert_eq!(many["sheets"][1]["sheet"], "/abs/p/Stills/sources-sheet-2.png", "{many}");
        let one = crate::script::summarize_keeping(&shape("look", sheet(1)), keep);
        assert_eq!((one["sheet"].as_str(), one["rows"].as_array().map(Vec::len)), (Some("/abs/p/Stills/sources-sheet-1.png"), Some(7)), "{one}");
    }

    #[test]
    fn cut_replies_keep_verdicts_and_rough_joins_only() {
        let rough = "join 4 @20.05 ROUGH: \"for\" is cut while it still sounds  options: (a) out=\"videos one day\"";
        let v = json!({"clips": 8, "duration": 39.7, "next": "sequence.editList to read the cut",
            "joins": {"lines": [rough], "more": "cut.report full=true lists every join", "n": 7, "ok": 6, "rough": 1},
            "snap": {"rangeEdges": [{"at": 11.245, "edge": "start", "range": [1, 11.34, 13.1], "why": "0.095 s past the range: ..."},
                {"at": 98.164, "edge": "end", "range": [1, 95.0, 98.16], "why": "0.004 s past the range: ..."}],
                "rough": {"at": [20.053], "why": "no gap in the sound"}}});
        let s = shape("sequence.fromTranscript", v);
        assert_eq!(s["joins"], json!({"lines": [rough], "n": 7, "ok": 6, "rough": 1}), "ROUGH lines with their options stay");
        assert_eq!(s["snap"]["rangeEdges"], json!(["start 11.245: 0.095 s before 11.34", "end 98.164: 0.004 s past 98.16"]));
        assert!(s["snap"].get("rough").is_none() && s.get("next").is_none(), "{s}");
        // a rough cut the join lines do not cover stays
        let s = shape("sequence.cutList", json!({"snap": {"rough": {"at": [3.0]}}, "joins": {"n": 2, "ok": 2, "rough": 0, "lines": []}}));
        assert_eq!(s, json!({"snap": {"rough": {"at": [3.0]}}, "joins": {"n": 2, "ok": 2, "rough": 0}}));
        // a move: only the ROUGH joins at the three it made
        let old = "join 12 @54.53 \"...was in this\" | \"early 1970s\"  ROUGH: \"this\" is cut while it still sounds";
        let new = "join 2 @25.70 \"...States.\" | \"West Texas\"  ROUGH: \"States\" is cut while it still sounds";
        let ok = "join 3 @3.00 \"...\" | \"do you know\"  pause 0.30 s  clean  no crossfade  ok";
        let s = shape("sequence.move", json!({"seams": [3.0, 25.67, 140.4], "joins": {"lines": [ok, old, new], "n": 30, "ok": 28, "rough": 2}}));
        assert_eq!(s, json!({"joins": {"lines": [new], "n": 30, "ok": 28, "rough": 2}}), "{s}");
        // tick echoes go; a change that said nothing else says ok
        assert_eq!(shape("captions.setTimes", json!({"start": 762810048000_i64, "end": 1017080064000_i64})), json!({"ok": true}));
        let s = shape("timeline.trim", json!({"delta": 93985920000_i64, "joins": {"n": 7, "ok": 7, "rough": 0, "lines": [], "more": "x"}}));
        assert_eq!(s, json!({"joins": {"n": 7, "ok": 7, "rough": 0}}));
        let s = shape("cut.join", json!({"join": 2, "line": "join 2 ...", "moved": {"in": 0.1}, "set": {"pause": 0.0, "pauseNote": "only 0.00 s of quiet"}}));
        assert_eq!(s, json!({"join": 2, "line": "join 2 ...", "moved": {"in": 0.1}, "note": "only 0.00 s of quiet"}));
    }

    #[test]
    fn storyboard_says_a_layer_that_plays_on_once() {
        let mg = "V8 \"over\" motion graphic (qc.motion {item: 6, layout: true} lists its layers)";
        let v = json!({"storyboard": ["\"Main\" 1080x1920",
            format!(" 1 0.00-3.77 \"Hi\" | {mg}; V7 \"cam.mp4\" src 2.86s [-0,786 1080x1134] fx Crop; C1 \"Hi\" [1,2 3x4]"),
            format!(" 2 3.77-4.00 | V9 \"dip\" motion graphic; {mg}; V7 \"cam.mp4\" src 4.86s [0,786 1080x1134] fx Crop; C1 \"Are\" [1,2 3x4]")]});
        let s = shape("look", v);
        let l = s["storyboard"].as_array().unwrap();
        assert!(l[0].as_str().unwrap().contains("`V8 =`"), "{s}");
        assert_eq!(l[1], format!(" 1 0.00-3.77 \"Hi\" | {mg}; V7 \"cam.mp4\" src 2.86s [-0,786 1080x1134] fx Crop; C1 \"Hi\" [1,2 3x4]"));
        assert_eq!(l[2], " 2 3.77-4.00 | V9 \"dip\" motion graphic; V8 =; V7 = src 4.86s; C1 \"Are\" [1,2 3x4]");
    }

    #[test]
    fn check_is_findings_and_one_not_checked_line() {
        let fix = "a craft call: cut.join";
        let v = json!({"findings": [{"at": 3.9, "check": "joins", "fix": fix, "label": "measured", "what": "join 1 @3.94 ROUGH options: (a) ..."},
            {"at": 19.5, "check": "joins", "fix": fix, "label": "measured", "what": "join 4 @19.49 ROUGH"},
            {"at": 2.0, "check": "captions", "label": "measured", "what": "caption off screen"}],
            "lines": ["joins: measured 7 joins", "graphics text: not checked here (qc.motion)", "sync: not checked"], "scope": "physics only", "verdict": "3 finding(s)"});
        let s = shape("qc.physics", v);
        assert_eq!(
            s,
            json!({"findings": ["joins: join 1 @3.94 ROUGH options: (a) ...", "joins: join 4 @19.49 ROUGH", "captions @2: caption off screen"],
            "fix": {"joins": fix}, "notChecked": "graphics text: not checked here (qc.motion); sync: not checked", "verdict": "3 finding(s)"})
        );
    }

    #[test]
    fn page_keeps_the_ids() {
        let s = shape(
            "podcast.graphic.replay",
            json!({"audio": [], "capture": "/abs/captures/dip", "clips": [717], "items": [716], "source": "<html>", "windows": 1}),
        );
        assert_eq!(s, json!({"clips": [717], "items": [716]}));
        let s = shape(
            "page.place",
            json!({"at": 0.0, "captions": {"active": null, "captions": 70, "font": "SF", "name": "c", "size_px": 46.0, "track": 645, "y": 0.38}, "capture": "/abs", "graphics": [{"clip": 632}]}),
        );
        assert_eq!(s, json!({"at": 0.0, "captions": {"captions": 70, "name": "c", "track": 645}, "graphics": [{"clip": 632}]}));
    }

    #[test]
    fn sound_says_each_fact_once() {
        let v = json!({"mix": {"faderDb": 7.1, "lufs": -16.2, "truePeakDbtp": -1.5},
            "music": [{"askedDb": 16.0, "clip": 276, "depthDb": 16.0, "duckDepthDb": null, "fadeInS": 1.0, "fadeOutS": 1.0, "floorDb": 10.0,
                "lifts": 0, "note": "ducked 16.0 dB as asked; usual 11-16 dB", "speechOverMusicDb": 19.0, "track": "A2"}],
            "tracks": [{"clips": 27, "ducked": false, "lufs": -23.0, "name": "Audio 1", "track": "A1", "truePeakDbtp": -2.5, "type": "dialogue"},
                {"clips": 2, "ducked": true, "lufs": -25.4, "name": "Score", "track": "A2", "truePeakDbtp": -10.9, "type": "music"}],
            "usualDuckDb": [11.0, 16.0]});
        let s = shape("audio.levels", v);
        assert_eq!(
            s,
            json!({"mix": {"faderDb": 7.1, "lufs": -16.2, "truePeakDbtp": -1.5},
                "music": [{"clip": 276, "depthDb": 16.0, "fadeInS": 1.0, "fadeOutS": 1.0, "lifts": 0, "note": "ducked 16.0 dB as asked; usual 11-16 dB",
                    "speechOverMusicDb": 19.0, "track": "A2"}],
                "tracks": [{"clips": 27, "ducked": false, "lufs": -23.0, "track": "A1", "truePeakDbtp": -2.5, "type": "dialogue"},
                    {"clips": 2, "ducked": true, "lufs": -25.4, "name": "Score", "track": "A2", "truePeakDbtp": -10.9, "type": "music"}]})
        );
        // levels only (no music under speech): passes through
        let v = json!({"mix": {"lufs": -16.0}, "tracks": [{"track": "A1", "name": "VO", "lufs": -16.0}]});
        assert_eq!(shape("audio.levels", v.clone()), v);
    }

    #[test]
    fn other_answers_pass_through() {
        let v = json!({"tracks": {"V1": [[0.0, 1.0, 3, 0.0, 9]]}, "fixed": []});
        assert_eq!(shape("sequence.editList", v.clone()), v);
        assert_eq!(shape("fonts.list", json!([{"family": "Anton"}])), json!([{"family": "Anton"}]));
    }

    #[test]
    fn captions_say_where_they_were_placed_in_one_line() {
        // shorts n4 (12-11): the placement hid under `more: ["placed"]`, so every caption change was checked on stills
        let line = "96 px at 55-65% down (y 1052-1240 px): 0 of 41 pages on a face, 0 outside the safe zone";
        let v = json!({"captions": 41, "track": 3, "placed": {"line": line, "block": [1052, 1240], "face": [0, 300, 600, 900], "qc": {"cps": 3}}});
        let line_out = crate::script::summarize(&shape("transcript.createCaptions", v));
        assert_eq!(line_out["report"], json!([line]), "{line_out}");
        assert!(line_out.get("more").is_none(), "{line_out}");
    }
}
