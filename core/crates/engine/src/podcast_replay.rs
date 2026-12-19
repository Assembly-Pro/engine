//! Native replay of captured agent graphics (`podcast.graphic.replay`, docs/replay.md).
//!
//! A capture folder (written by `tools/capture`: `capture.mjs` records the agent's page frame by
//! frame, `replay.mjs` maps that capture to native layers with a key on every frame) holds
//! `spec.json` (a comp spec) and `source.json` (the agent's code: path + sha256). This command places
//! the spec as graphic clips. A spec too big for one graphic (64 MB / 1024 layers / 16 MB spec text) is
//! cut into back-to-back time windows; each window keeps only the layers alive in it and only its own
//! keys (plus one neighbour each side, so every value inside the window is unchanged). Each placed
//! graphic is a captured graphic: its project item's metadata keeps the source link and the capture
//! folder, so an editor can upgrade it to editable layers in place. The page's sound (`audio.json`, from
//! `<audio>` / `<video>` / Remotion `<Audio>`) is placed as ordinary audio clips under the graphic.
//! Replaying the same graphic again (same source code; see [`identity`]) replaces the earlier replay in
//! place instead of stacking a new clip on it (`new: true` adds it as another clip).
//!
//! `editable` (a converted spec the editor's converter wrote, graphic_code.rs `convert_capture`) places that spec
//! instead, marked converted (`convert.*`), and `not_editable` (why the converter could not) places the replay
//! labelled "Not editable yet" with the reason in `convert.error`: either way ONE undo step the editor's converter
//! watcher leaves alone (it converts only items with neither field).
use std::path::Path;

use assembly_project::{ClipId, ItemId, PodcastGraphic, TrackItem};
use assembly_time::{FrameRate, Tick, TimeRange};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::commands::bad;
use crate::{Result, Session};

pub(crate) const CMD: &str = "podcast.graphic.replay";
/// Project item metadata field naming the capture folder; its presence marks a captured graphic.
pub const META_DIR: &str = "capture.dir";
/// Item metadata: which graphic of the agent's code this is ([`identity`]).
const META_ID: &str = "capture.identity";
/// Item metadata: a hash of the graphic's layers as placed; a different hash later = edited by hand.
const META_LAYERS: &str = "capture.layers";
/// Largest `spec.json` read (bytes).
const SPEC_LIMIT: u64 = 512 * 1024 * 1024;
/// Layers above which a window keeps its layers in full-frame precomps of [`GROUP`] layers.
const FLAT_MAX: usize = 1000;
const GROUP: usize = 800;
/// The words on a graphic that could not be made editable (the editor's converter uses the same, auto.mjs).
pub const NOT_EDITABLE: &str = "Not editable yet";

/// `name` labelled "<name> - Not editable yet" (`on`) or without that label.
fn labelled(name: &str, on: bool) -> String {
    let base = name.strip_suffix(&format!(" - {NOT_EDITABLE}")).unwrap_or(name);
    if on { format!("{base} - {NOT_EDITABLE}") } else { base.to_string() }
}

/// The `convert.*` fields a replay call sets: a converted spec (`editable`: its folder, route and sha256), the
/// reason it is not editable (`not_editable`), or all cleared (the editor converts it later). Second: whether the
/// graphic is labelled "Not editable yet".
fn convert_fields(p: &Value) -> Result<(Value, bool)> {
    if let Some(spec) = p["editable"].as_str().filter(|e| !e.is_empty()) {
        let spec = Path::new(spec);
        let bytes = std::fs::read(spec).map_err(|e| bad(CMD, format!("{}: {e}", spec.display())))?;
        let dir = spec.parent().unwrap_or(Path::new("."));
        let route = std::fs::read_to_string(dir.join("conversion.json"))
            .ok()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .and_then(|c| c["route"].as_str().map(str::to_string))
            .unwrap_or_else(|| "capture".into());
        let sha: String = sha2::Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
        return Ok((json!({"convert.dir": dir.to_string_lossy(), "convert.route": route, "convert.sha256": sha, "convert.error": ""}), false));
    }
    if let Some(why) = p["not_editable"].as_str().filter(|w| !w.is_empty()) {
        let why: String = why.chars().take(300).collect();
        return Ok((json!({"convert.error": why, "convert.dir": "", "convert.route": "", "convert.sha256": ""}), true));
    }
    Ok((json!({"convert.sha256": "", "convert.error": "", "convert.dir": "", "convert.route": ""}), false))
}

/// Spec time (seconds as a number, or an exact `"num/den"` string) in seconds.
fn secs(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => {
            let (a, b) = s.split_once('/')?;
            let (a, b) = (a.trim().parse::<f64>().ok()?, b.trim().parse::<f64>().ok()?);
            (b != 0.0).then(|| a / b)
        }
        _ => None,
    }
}

/// Frame grid of the spec's root composition: exact `"k/fps"` times when fps is a whole number.
#[derive(Clone, Copy)]
struct Grid {
    fps: f64,
}

impl Grid {
    fn frame(self, sec: f64) -> i64 {
        (sec * self.fps).round() as i64
    }
    fn time(self, k: i64) -> Value {
        let whole = self.fps.fract() == 0.0 && self.fps >= 1.0;
        let f = self.fps as i64;
        if whole && k.checked_rem(f).is_some_and(|r| r != 0) { json!(format!("{k}/{f}")) } else { json!(((k as f64 / self.fps) * 1e6).round() / 1e6) }
    }
}

/// Every key array (`{"keys": [[t, v, ..], ..]}`) under `o`, recursively (bounded depth).
fn each_keys(o: &mut Value, depth: usize, f: &mut dyn FnMut(&mut Vec<Value>)) {
    if depth > 64 {
        return;
    }
    match o {
        Value::Array(a) => a.iter_mut().for_each(|x| each_keys(x, depth + 1, f)),
        Value::Object(m) => {
            if let Some(Value::Array(keys)) = m.get_mut("keys") {
                f(keys);
            }
            for (k, v) in m.iter_mut() {
                if k != "keys" {
                    each_keys(v, depth + 1, f);
                }
            }
        }
        _ => {}
    }
}

/// Shift a layer's keys by `-shift` frames and keep only the keys of frames `[lo, hi]` (shifted; plus one
/// neighbour on each side, so values inside the window are unchanged).
fn retime_keys(layer: &mut Value, g: Grid, shift: i64, lo: i64, hi: i64) {
    each_keys(layer, 0, &mut |keys| {
        let mut t = Vec::with_capacity(keys.len());
        for k in keys.iter_mut() {
            let Some(arr) = k.as_array_mut() else { continue };
            let Some(s) = arr.first().and_then(secs) else { continue };
            let f = g.frame(s) - shift;
            arr[0] = g.time(f);
            t.push(f);
        }
        if t.len() != keys.len() || keys.len() <= 2 {
            return;
        }
        let mut i0 = 0;
        while i0 + 1 < t.len() && t[i0 + 1] <= lo {
            i0 += 1;
        }
        let mut i1 = t.len() - 1;
        while i1 > i0 && t[i1 - 1] >= hi {
            i1 -= 1;
        }
        keys.truncate(i1 + 1);
        keys.drain(..i0);
    });
}

fn name_of(l: &Value) -> Option<&str> {
    l["name"].as_str()
}

/// The part of `spec` (one root composition) between frames `a` and `b`, as its own spec rooted at `name`.
fn window(spec: &Value, g: Grid, a: i64, b: i64, name: &str) -> Result<Value> {
    let root = spec["root"].as_str().ok_or_else(|| bad(CMD, "spec has no root"))?;
    let comp = &spec["comps"][root];
    let layers = comp["layers"].as_array().ok_or_else(|| bad(CMD, "spec root has no layers"))?;
    let frame = |v: &Value| secs(v).map(|s| g.frame(s));
    let alive = |l: &Value| frame(&l["in"]).is_none_or(|i| i < b) && frame(&l["out"]).is_none_or(|o| o > a);
    let names: Vec<&str> = layers.iter().filter(|l| alive(l)).filter_map(name_of).collect();
    let mattes: Vec<&str> = layers.iter().filter(|l| alive(l)).filter_map(|l| l["track_matte"]["layer"].as_str()).collect();
    let len = b - a;
    let mut keep: Vec<Value> = Vec::new();
    for l in layers.iter().filter(|l| name_of(l).is_some_and(|n| names.contains(&n) || mattes.contains(&n))) {
        let mut l = l.clone();
        // Key times are layer time (comp time minus `start`). A layer whose `start` moves with the window keeps its
        // layer time, so its keys stay as they are (only trimmed to the window); any other layer's keys move by `-a`.
        // Moving both put a footage layer `a` frames ahead of the rest: hidden sprites showed up as ghosts and
        // later windows played early (crab bench 2026-12-17).
        let moves_start = (l.get("footage").is_some() || l.get("code").is_some()) && a > 0;
        if moves_start {
            let st = l.get("start").and_then(frame).unwrap_or(0);
            retime_keys(&mut l, g, 0, a - st, b - st);
        } else {
            retime_keys(&mut l, g, a, 0, len);
        }
        if let Some(m) = l.as_object_mut() {
            match m.get("in").and_then(frame) {
                Some(i) if i - a > 0 => _ = m.insert("in".into(), g.time(i - a)),
                Some(_) => _ = m.remove("in"),
                None => {}
            }
            match m.get("out").and_then(frame) {
                Some(o) if o - a < len => _ = m.insert("out".into(), g.time(o - a)),
                Some(_) => _ = m.remove("out"),
                None => {}
            }
            // footage (a canvas captured as an image sequence) keeps playing the capture's frame at each time; a
            // code layer (a converted graphic's) runs on its own clock the same way
            if moves_start {
                let start = m.get("start").and_then(frame).unwrap_or(0) - a;
                m.insert("start".into(), g.time(start));
            }
        }
        keep.push(l);
    }
    let duration = json!(((len as f64 / g.fps) * 1e6).round() / 1e6);
    let mut comps: Map<String, Value> =
        spec["comps"].as_object().map(|m| m.iter().filter(|(k, _)| *k != root).map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default();
    let body = |layers: Vec<Value>| json!({"size": comp["size"], "fps": comp["fps"], "duration": duration, "layers": layers});
    if keep.len() > FLAT_MAX {
        // Too many layers for one composition: full-frame precomps of GROUP layers (z order kept,
        // collapsed so blend modes still see what is below), each with the hidden matte layers it uses.
        let is_matte = |l: &Value| l.get("switches").is_some() && name_of(l).is_some_and(|n| n.starts_with("Clip "));
        let bg = keep.pop();
        let (mattes, rest): (Vec<Value>, Vec<Value>) = keep.into_iter().partition(is_matte);
        let mut root_layers = Vec::new();
        for (i, chunk) in rest.chunks(GROUP).enumerate() {
            let used: Vec<&str> = chunk.iter().filter_map(|l| l["track_matte"]["layer"].as_str()).collect();
            let mut ls: Vec<Value> = mattes.iter().filter(|m| name_of(m).is_some_and(|n| used.contains(&n))).cloned().collect();
            ls.extend(chunk.iter().cloned());
            let pn = format!("{name} · group {}", i + 1);
            comps.insert(pn.clone(), body(ls));
            root_layers.push(json!({"name": format!("Group {}", i + 1), "comp": pn, "switches": {"collapse": true}}));
        }
        root_layers.extend(bg);
        comps.insert(name.into(), body(root_layers));
    } else {
        comps.insert(name.into(), body(keep));
    }
    let mut out = json!({"format": spec["format"], "root": name, "comps": comps});
    if let Some(f) = spec["footage"].as_object() {
        let used: Vec<String> = out["comps"]
            .as_object()
            .map(|m| m.values().flat_map(|c| c["layers"].as_array().into_iter().flatten()).filter_map(|l| l["footage"].as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        let f: Map<String, Value> = f.iter().filter(|(k, _)| used.contains(k)).map(|(k, v)| (k.clone(), v.clone())).collect();
        if !f.is_empty() {
            out["footage"] = Value::Object(f);
        }
    }
    Ok(out)
}

/// An engine cap that more, shorter windows can get under.
fn is_cap(e: &crate::EngineError) -> bool {
    let m = e.to_string();
    ["64 MB", "16 MB", "1024-layer", "too many items"].iter().any(|c| m.contains(c))
}

fn read_json(path: &Path, limit: u64) -> Result<(Value, usize)> {
    let len = std::fs::metadata(path).map_err(|e| bad(CMD, format!("{}: {e}", path.display())))?.len();
    if len > limit {
        return Err(bad(CMD, format!("{} is larger than {} MB", path.display(), limit / (1024 * 1024))));
    }
    let text = std::fs::read_to_string(path).map_err(|e| bad(CMD, format!("{}: {e}", path.display())))?;
    let v = serde_json::from_str(&text).map_err(|e| bad(CMD, format!("{}: {e}", path.display())))?;
    Ok((v, text.len()))
}

/// Window counts to try: an estimate from the spec's size first, then more.
fn tries(text_len: usize, layers: usize, frames: i64, fixed: Option<i64>) -> Vec<i64> {
    let cap = |n: i64| n.clamp(1, frames.max(1));
    if let Some(n) = fixed {
        return vec![cap(n)];
    }
    let est = (text_len.div_ceil(1_000_000)).max(layers.div_ceil(2000)).max(1) as i64;
    let mut v: Vec<i64> = Vec::new();
    for n in [est, est + 1, (est * 3 + 1) / 2, est * 2, est * 3, est * 4, est * 8] {
        if !v.contains(&cap(n)) {
            v.push(cap(n));
        }
    }
    v
}

pub(crate) fn replay(s: &mut Session, p: &Value) -> Result<Value> {
    let dir = p["capture"].as_str().ok_or_else(|| bad(CMD, "capture is required: the folder tools/capture wrote (spec.json + source.json)"))?;
    let dir = Path::new(dir);
    let (convert, not_editable) = convert_fields(p)?;
    let spec_path = p["editable"].as_str().filter(|e| !e.is_empty()).map_or_else(|| dir.join("spec.json"), std::path::PathBuf::from);
    let (spec, text_len) = read_json(&spec_path, SPEC_LIMIT)?;
    let source = read_json(&dir.join("source.json"), 1024 * 1024).map(|v| v.0).unwrap_or(Value::Null);
    let root = spec["root"].as_str().ok_or_else(|| bad(CMD, "spec.json has no root"))?.to_string();
    let comp = &spec["comps"][&root];
    let fps = comp["fps"].as_f64().filter(|f| f.is_finite() && *f > 0.0 && *f <= 240.0).ok_or_else(|| bad(CMD, "spec root needs fps"))?;
    let g = Grid { fps };
    let total = secs(&comp["duration"]).map(|d| g.frame(d)).filter(|f| *f > 0).ok_or_else(|| bad(CMD, "spec root needs a duration"))?;
    let layers = comp["layers"].as_array().map_or(0, Vec::len);
    let name = p["name"].as_str().unwrap_or(&root).chars().take(200).collect::<String>();
    let link = Link {
        dir: dir.to_string_lossy().to_string(),
        source: source["path"].as_str().or(source["url"].as_str()).unwrap_or_default().to_string(),
        sha256: source["sha256"].as_str().unwrap_or_default().to_string(),
        identity: identity(&source),
    };
    // Chat's edit of a graphic it made: swap this capture into that item (same clip, time and length)
    if p.get("item").is_some() {
        return replace(s, p, &spec, &link, source, convert, not_editable);
    }
    let time = match (p.get("time"), p.get("start")) {
        (Some(v), _) => Some(Tick(v.as_i64().filter(|t| *t >= 0).ok_or_else(|| bad(CMD, "time must be ticks"))?)),
        (None, Some(v)) => Some(Tick::from_seconds_f64(v.as_f64().filter(|t| t.is_finite() && *t >= 0.0).ok_or_else(|| bad(CMD, "start must be seconds"))?)),
        (None, None) => None,
    };
    let add_new = p.get("new").map(|v| v.as_bool().ok_or_else(|| bad(CMD, "new must be true or false"))).transpose()?.unwrap_or(false);
    let fixed = p.get("windows").map(|v| v.as_i64().filter(|n| *n >= 1).ok_or_else(|| bad(CMD, "windows must be a whole number >= 1"))).transpose()?;
    // Build (and check) every window's graphic before placing any, so a cap hit places nothing.
    let mut built = None;
    let mut last = None;
    for n in tries(text_len, layers, total, fixed) {
        let mut parts = Vec::new();
        let mut err = None;
        for i in 0..n {
            let a = total * i / n;
            let b = if i + 1 == n { total } else { total * (i + 1) / n };
            let wname = if n > 1 { format!("{name} ({}/{n})", i + 1) } else { name.clone() };
            let ws = if n == 1 && layers <= FLAT_MAX { spec.clone() } else { window(&spec, g, a, b, &wname)? };
            let wname = if not_editable { labelled(&wname, true) } else { wname };
            match crate::podcast_composition::comp_spec::new_graphic(s, &ws) {
                Ok((graphic, _)) => parts.push((graphic, wname, a)),
                Err(e) => {
                    err = Some(e);
                    break;
                }
            }
        }
        match err {
            None => {
                built = Some((n, parts));
                break;
            }
            Some(e) if is_cap(&e) => last = Some(e),
            Some(e) => return Err(e),
        }
    }
    let Some((n, parts)) = built else {
        return Err(last.unwrap_or_else(|| bad(CMD, "the capture does not fit the engine's graphic limits")));
    };
    let earlier = if add_new { None } else { earlier(s, &link.identity) };
    // a replacement starts where the earlier replay starts, on its track (unless `time` / `start` say otherwise)
    let time = time.or(earlier.as_ref().map(|e| e.clips[0].1.start)).unwrap_or_else(|| s.playhead());
    let undo0 = s.history.undo.len();
    // (a failure part way is rolled back by Session::execute, like any failed command)
    if let Some(e) = &earlier {
        clear_earlier(s, e)?;
    }
    let track = earlier.as_ref().map(|e| e.clips[0].0);
    let (items, clips) = place_all(s, parts, n, time, FrameRate::from_f64(fps), &link, track, &convert)?;
    let audio = place_audio(s, dir, time)?;
    let replaced = match &earlier {
        Some(e) => Some(carry_over(s, e, &clips, track)?),
        None => None,
    };
    let steps = s.history.undo.len().saturating_sub(undo0);
    if steps > 1 {
        s.history.squash_last(steps, "Replay captured graphic");
    }
    let mut out = json!({"items": items, "clips": clips, "windows": n, "source": source, "capture": link.dir, "audio": audio});
    if let Some(r) = replaced {
        out["replaced"] = r;
    }
    mark(&mut out, &convert, not_editable);
    Ok(out)
}

/// What makes two replays the same graphic: the agent's code (page path, module, project folder or URL), plus the
/// composition and capture start when the capture names them. Not the hash: fixing the code is the point of a replay.
fn identity(source: &Value) -> String {
    let mut id = source["path"].as_str().or(source["url"].as_str()).unwrap_or_default().to_string();
    if id.is_empty() {
        return id;
    }
    if let Some(c) = source["composition"].as_str() {
        id.push_str(&format!("#composition={c}"));
    }
    if let Some(t) = source["start"].as_f64().filter(|t| *t != 0.0) {
        id.push_str(&format!("#start={t}"));
    }
    id
}

fn layers_hash(g: &PodcastGraphic) -> String {
    Sha256::digest(format!("{}\n{}", g.comp, g.project).as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// The earlier replay of the same graphic in the active sequence: its enabled video clips (track index, clip) by
/// start, from one placement (one capture folder; the latest when there are several).
struct Earlier {
    clips: Vec<(usize, TrackItem)>,
    /// The page sound clips that placement added.
    audio: Vec<ClipId>,
    /// Its layers were changed after it was placed (or it was placed before that was recorded).
    edited: bool,
    /// Its first clip's graphic length (the clip's trims carry over only when the new one is as long).
    length: Tick,
    /// Other placements of the same graphic, left as they are.
    others: usize,
    /// Its first clip's graphic size (read before the earlier replay is taken off).
    size: Option<(u32, u32)>,
}

fn earlier(s: &Session, identity: &str) -> Option<Earlier> {
    if identity.is_empty() {
        return None;
    }
    let q = s.active_sequence()?;
    let mut groups: Vec<(&String, Vec<(usize, TrackItem)>)> = Vec::new();
    for (ti, t) in q.video_tracks.iter().enumerate().filter(|(_, t)| !t.locked) {
        for c in t.items.iter().filter(|c| c.enabled) {
            let Some(meta) = s.project.item(c.item).map(|i| &i.metadata) else { continue };
            let (Some(dir), Some(id)) = (meta.get(META_DIR), meta.get(META_ID).or(meta.get("capture.source"))) else { continue };
            if id != identity {
                continue;
            }
            match groups.iter_mut().find(|g| g.0 == dir) {
                Some(g) => g.1.push((ti, c.clone())),
                None => groups.push((dir, vec![(ti, c.clone())])),
            }
        }
    }
    let others = groups.len().saturating_sub(1);
    let (dir, mut clips) = groups.into_iter().max_by_key(|g| g.1.iter().map(|c| c.1.item.0).max())?;
    clips.sort_by_key(|c| c.1.start);
    let edited = clips.iter().any(|(_, c)| {
        let placed = s.project.item(c.item).and_then(|i| i.metadata.get(META_LAYERS));
        placed.is_none() || placed != s.project.podcast_graphics.get(&c.item).map(layers_hash).as_ref()
    });
    let in_dir = |c: &&TrackItem| match s.project.item(c.item).and_then(|i| i.as_media()).map(|m| &m.media) {
        Some(assembly_project::MediaRef::File { path }) => Path::new(path).starts_with(dir),
        _ => false,
    };
    let audio = q.audio_tracks.iter().filter(|t| !t.locked).flat_map(|t| &t.items).filter(in_dir).map(|c| c.id).collect();
    let length = s.project.item(clips[0].1.item).map_or(Tick::ZERO, |i| i.duration());
    let size = graphic_size(s, clips[0].1.item);
    Some(Earlier { clips, audio, edited, length, others, size })
}

/// Take the earlier replay off the timeline: removed with its own project items (nothing of the user's is in
/// them), or, when its layers were edited by hand, kept where it is but disabled.
fn clear_earlier(s: &mut Session, e: &Earlier) -> Result<()> {
    let seq_id = s.state.active_sequence.ok_or(crate::EngineError::NoSequence)?;
    let ids: Vec<ClipId> = e.clips.iter().map(|c| c.1.id).chain(e.audio.iter().copied()).collect();
    let label = if e.edited { "Disable earlier replay" } else { "Remove earlier replay" };
    s.edit(label, |pr, _| {
        let q = pr.sequence_mut(seq_id).ok_or(crate::EngineError::NoSequence)?;
        let mut items = Vec::new();
        for c in q.all_tracks_mut().flat_map(|t| t.items.iter_mut()).filter(|c| ids.contains(&c.id)) {
            c.enabled = false;
            items.push(c.item);
        }
        if !e.edited {
            assembly_edit::delete_items(q, &ids);
            // their items go too, unless another sequence still shows them
            let used: std::collections::HashSet<ItemId> =
                pr.sequences().filter_map(|i| i.as_sequence()).flat_map(|q| q.all_tracks()).flat_map(|t| &t.items).map(|c| c.item).collect();
            items.retain(|i| !used.contains(i));
            crate::commands::clear_items(pr, &items);
        }
        Ok(())
    })
}

/// A placed graphic's pixel size.
fn graphic_size(s: &Session, item: ItemId) -> Option<(u32, u32)> {
    match &s.project.item(item)?.kind {
        assembly_project::ItemKind::Media(m) => m.info.video.as_ref().map(|v| (v.width, v.height)),
        assembly_project::ItemKind::Sequence(q) => Some((q.settings.width, q.settings.height)),
        assembly_project::ItemKind::Graphic { width, height, .. } => Some((*width, *height)),
        _ => None,
    }
}

/// After a replacement: the earlier clip's own edits (Motion, opacity, effects; its trims when the graphic is as long
/// and it sits where the earlier one was) carry over to the new clip, and the answer says what happened.
fn carry_over(s: &mut Session, e: &Earlier, clips: &[Value], track: Option<usize>) -> Result<Value> {
    let seq_id = s.state.active_sequence.ok_or(crate::EngineError::NoSequence)?;
    let old = &e.clips[0].1;
    let mut carried = Vec::new();
    let mut reset_note = None;
    if let ([new], [_]) = (clips, e.clips.as_slice()) {
        let new = ClipId(new.as_u64().unwrap_or_default());
        let new_item = s.active_sequence().and_then(|q| q.find_item(new)).map(|(_, c)| c.item);
        let length = new_item.and_then(|i| s.project.item(i)).map(|i| i.duration());
        // Position and scale were fitted to the earlier graphic's size: a graphic of another size starts fresh.
        let (was, now) = (e.size, new_item.and_then(|i| graphic_size(s, i)));
        let resized = was.is_some() && now.is_some() && was != now;
        let mut dropped = false;
        s.edit("Keep the earlier clip's edits", |pr, _| {
            let q = pr.sequence_mut(seq_id).ok_or(crate::EngineError::NoSequence)?;
            let Some((_, c)) = q.find_item_mut(new) else { return Ok(()) };
            if c.effects != old.effects && resized {
                dropped = true;
            }
            if c.effects != old.effects && !resized {
                c.effects = old.effects.clone();
                carried.push("position, scale, opacity and effects");
            }
            let trimmed = (old.source_in, old.duration) != (c.source_in, c.duration);
            if trimmed && !e.edited && length == Some(e.length) && c.start == old.start && c.speed == old.speed && old.speed == 1.0 {
                (c.source_in, c.duration) = (old.source_in, old.duration);
                carried.push("trims");
            }
            Ok(())
        })?;
        if let (true, Some((w0, h0)), Some((w1, h1))) = (dropped, was, now) {
            reset_note = Some(format!(
                " Not kept: the earlier clip's position, scale, opacity and effects, because the graphic's size changed ({w0}x{h0} -> {w1}x{h1}); set them again if needed."
            ));
        }
    }
    let q = s.active_sequence().ok_or(crate::EngineError::NoSequence)?;
    let first = clips.first().and_then(Value::as_u64).map(ClipId);
    let at = first.and_then(|c| q.video_tracks.iter().enumerate().find_map(|(i, t)| t.item(c).map(|c| (i, c.start.seconds()))));
    let where_ = match at {
        Some((i, t)) if Some(i) == track => format!("in place (V{} at {t:.2}s)", i + 1),
        Some((i, t)) if e.edited => format!("at {t:.2}s on V{}, above the earlier clip", i + 1),
        Some((i, t)) => format!("at {t:.2}s on V{} (the earlier clip's track was not free for the new length)", i + 1),
        None => String::new(),
    };
    let ids: Vec<u64> = e.clips.iter().map(|c| c.1.id.0).collect();
    let mut note = if e.edited {
        format!(
            "Replaced the earlier replay of this graphic {where_}. Its layers had been edited by hand, so the earlier clip{} {} kept on the timeline, disabled (clip {}); delete {} if the new one is right.",
            if ids.len() > 1 { "s" } else { "" },
            if ids.len() > 1 { "are" } else { "is" },
            ids.iter().map(u64::to_string).collect::<Vec<_>>().join(", "),
            if ids.len() > 1 { "them" } else { "it" },
        )
    } else {
        format!("Replaced the earlier replay of this graphic {where_}.")
    };
    if !carried.is_empty() {
        note.push_str(&format!(" Kept from the earlier clip: {}.", carried.join(" and ")));
    }
    if let Some(r) = reset_note {
        note.push_str(&r);
    }
    if e.others > 0 {
        note.push_str(&format!(" {} other cop{} of it left as they are.", e.others, if e.others > 1 { "ies" } else { "y" }));
    }
    note.push_str(" To add it as another clip instead, replay with new: true (--new).");
    Ok(json!({"clips": ids, "kept": e.edited, "note": note}))
}

/// Volume (0..1 gain) as the clip Volume level (dB).
fn level_db(v: f64) -> f64 {
    if v <= 1e-15 { -287.5 } else { 20.0 * v.log10() }
}

/// The page's sound (`audio.json`, written by replay.mjs from capture.json `audio`): each clip at `time` + its page
/// time, from its media in-point, for its length, at its volume (keys when it changes) and rate, on the first
/// unlocked audio track free there (a new audio track when none is). Each source file is imported once.
fn place_audio(s: &mut Session, dir: &Path, time: Tick) -> Result<Vec<Value>> {
    let path = dir.join("audio.json");
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let (doc, _) = read_json(&path, 16 * 1024 * 1024)?;
    let mut imported: Vec<(String, u64)> = Vec::new();
    let mut out = Vec::new();
    for c in doc["clips"].as_array().into_iter().flatten() {
        let num = |k: &str| c[k].as_f64().filter(|x| x.is_finite() && *x >= 0.0);
        let (Some(file), Some(at), Some(dur)) = (c["file"].as_str(), num("at"), num("dur").filter(|d| *d > 0.0)) else { continue };
        let file = dir.join(file).to_string_lossy().to_string();
        let item = match imported.iter().find(|(f, _)| *f == file) {
            Some((_, i)) => *i,
            None => {
                let r = s.execute("file.import", json!({"paths": [file]}))?;
                let i = r["items"][0].as_u64().ok_or_else(|| bad(CMD, format!("{file}: the page sound did not import")))?;
                imported.push((file.clone(), i));
                i
            }
        };
        let rate = c["rate"].as_f64().filter(|r| r.is_finite() && *r > 0.0).unwrap_or(1.0);
        let sin = num("in").unwrap_or(0.0);
        // never past the media's end
        let media = s.project.item(ItemId(item)).map_or(f64::INFINITY, |i| i.duration().seconds());
        let src_len = (dur * rate).min(media - sin);
        if src_len <= 0.0 {
            continue;
        }
        let start = Tick(time.0.saturating_add(Tick::from_seconds_f64(at).0));
        let range = TimeRange::new(start, Tick::from_seconds_f64(src_len / rate));
        let seq = s.active_sequence().ok_or(crate::EngineError::NoSequence)?;
        let free = seq.audio_tracks.iter().position(|t| !t.locked && t.items.iter().all(|i| !i.range().overlaps(&range)));
        let track = match free {
            Some(k) => k + 1,
            None => {
                let n = seq.audio_tracks.len();
                s.execute("sequence.addTracks", json!({"video": 0, "audio": 1}))?;
                n + 1
            }
        };
        let r = s.execute(
            "timeline.place",
            json!({"item": item, "time": start.0, "sourceInSeconds": sin, "durationSeconds": src_len, "video": false, "audioTrack": format!("A{track}")}),
        )?;
        let clip = r["clips"][0].as_u64().ok_or_else(|| bad(CMD, "placing a page sound returned no clip"))?;
        if rate != 1.0 {
            s.execute("clip.speedDuration", json!({"clips": [clip], "speed": rate * 100.0}))?;
        }
        let level = |v: &Value| json!({"clip": clip, "effect": "volume", "param": "level", "value": level_db(v.as_f64().unwrap_or(1.0))});
        match c["volumeKeys"].as_array() {
            Some(keys) => {
                let src_in = s.active_sequence().and_then(|q| q.find_item(ClipId(clip))).map(|(_, i)| i.source_in).unwrap_or(Tick::ZERO);
                for k in keys {
                    let (Some(kt), Some(v)) = (k[0].as_f64(), k.get(1)) else { continue };
                    let mt = Tick(src_in.0.saturating_add(Tick::from_seconds_f64(kt * rate).0)).0;
                    s.execute("effects.addKeyframe", json!({"clip": clip, "effect": "volume", "param": "level", "mediaTime": mt}))?;
                    let mut p = level(v);
                    p["mediaTime"] = json!(mt);
                    s.execute("effects.setKeyframe", p)?;
                }
            }
            None if (c["volume"].as_f64().unwrap_or(1.0) - 1.0).abs() > 1e-6 => _ = s.execute("effects.setParam", level(&c["volume"]))?,
            None => {}
        }
        out.push(json!({"clip": clip, "item": item, "track": format!("A{track}"), "key": c["key"]}));
    }
    Ok(out)
}

/// Say in the result whether the placed graphic is editable layers (`editable`) or not yet (`not_editable`: why).
fn mark(out: &mut Value, convert: &Value, not_editable: bool) {
    if not_editable {
        out["not_editable"] = convert["convert.error"].clone();
    } else if convert["convert.sha256"].as_str().is_some_and(|s| !s.is_empty()) {
        out["editable"] = json!(true);
    }
}

/// `item`: swap the capture into that captured graphic in place (same clip, time, position and length; a code
/// change Chat made, graphic_code.rs), as one undo step. Its capture fields point at the new capture, and the
/// converter's `convert.*` fields say the swapped-in spec is converted (`editable`), not editable (labelled), or
/// are cleared so the editor converts it again.
fn replace(s: &mut Session, p: &Value, spec: &Value, link: &Link, source: Value, convert: Value, not_editable: bool) -> Result<Value> {
    let item = p["item"].as_u64().ok_or_else(|| bad(CMD, "item must be a graphic's item id"))?;
    let was = s.project.item(assembly_project::ItemId(item)).ok_or_else(|| bad(CMD, "no such item"))?;
    if !was.metadata.contains_key(META_DIR) || was.metadata.get("capture.window").is_some_and(|w| w != "1/1") {
        return Err(bad(CMD, "item must be a captured graphic placed in one piece; replay the capture as a new graphic instead"));
    }
    let (was_name, rename) = (was.name.clone(), labelled(&was.name, not_editable));
    let mut fields = json!({
        META_DIR: link.dir, "capture.source": link.source, "capture.sha256": link.sha256, "capture.window": "1/1", "capture.start": "0",
        META_ID: link.identity,
    });
    if let (Some(f), Some(c)) = (fields.as_object_mut(), convert.as_object()) {
        f.extend(c.clone());
    }
    let undo0 = s.history.undo.len();
    let r = s.execute("podcast.graphic.fromSpec", json!({"item": item, "spec": spec, "mode": "replace", "metadata": fields}))?;
    let clips: Vec<u64> =
        s.active_sequence().into_iter().flat_map(|q| q.video_tracks.iter().flat_map(|t| &t.items)).filter(|c| c.item.0 == item).map(|c| c.id.0).collect();
    // "Not editable yet" on (or off again) for the item and its clips, in the same undo step.
    if rename != was_name {
        s.execute("clip.rename", json!({"item": item, "name": rename}))?;
        for c in &clips {
            s.execute("clip.rename", json!({"clip": c, "name": rename}))?;
        }
    }
    let steps = s.history.undo.len().saturating_sub(undo0);
    if steps > 1 {
        s.history.squash_last(steps, "Replay captured graphic");
    }
    let mut out = json!({"items": [item], "clips": clips, "windows": 1, "replaced": true, "source": source, "capture": link.dir});
    mark(&mut out, &convert, not_editable);
    // The clip keeps its length: say so when the new code asked for another one (an fps written another way is the same).
    if let Some(note) = r["note"].as_str().filter(|n| n.contains("duration")) {
        out["note"] = json!(note);
    }
    Ok(out)
}

/// Where a captured graphic came from (stored on each placed item, see [`META_DIR`]).
struct Link {
    dir: String,
    source: String,
    sha256: String,
    identity: String,
}

/// Place each window's graphic at `time` + its start (on video track index `track` while it is free there), and mark
/// its item as a captured graphic.
fn place_all(
    s: &mut Session,
    parts: Vec<(PodcastGraphic, String, i64)>,
    n: i64,
    time: Tick,
    rate: FrameRate,
    link: &Link,
    track: Option<usize>,
    convert: &Value,
) -> Result<(Vec<u64>, Vec<Value>)> {
    let (mut items, mut clips) = (Vec::new(), Vec::new());
    for (i, (graphic, wname, a)) in parts.into_iter().enumerate() {
        let at = Tick(time.0.saturating_add(rate.tick_of(a).0));
        let on = track.filter(|t| s.active_sequence().and_then(|q| q.video_tracks.get(*t)).is_some_and(|t| !t.locked));
        let r = match on {
            Some(t) => match crate::podcast_composition::place_on(s, graphic.clone(), &wname, at, Some(t as u64)) {
                Ok(r) => r,
                Err(_) => crate::podcast_composition::place(s, graphic, &wname, at)?,
            },
            None => crate::podcast_composition::place(s, graphic, &wname, at)?,
        };
        let item = r["item"].as_u64().ok_or_else(|| bad(CMD, "placing a window returned no item"))?;
        let layers = s.project.podcast_graphics.get(&ItemId(item)).map(layers_hash).unwrap_or_default();
        let mut fields = json!({
            META_DIR: link.dir,
            META_ID: link.identity,
            META_LAYERS: layers,
            "capture.source": link.source,
            "capture.sha256": link.sha256,
            "capture.window": format!("{}/{n}", i + 1),
            "capture.start": format!("{}", (a as f64 / rate.as_f64() * 1e6).round() / 1e6),
        });
        // only fields with a value (a new item has no convert.* to clear)
        if let (Some(f), Some(c)) = (fields.as_object_mut(), convert.as_object()) {
            f.extend(c.iter().filter(|(_, v)| v.as_str().is_some_and(|t| !t.is_empty())).map(|(k, v)| (k.clone(), v.clone())));
        }
        s.execute("metadata.set", json!({"item": item, "fields": fields}))?;
        items.push(item);
        clips.push(r["clip"].clone());
    }
    Ok((items, clips))
}

#[cfg(test)]
#[path = "podcast_replay_tests.rs"]
mod tests;
