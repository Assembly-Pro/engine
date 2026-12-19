//! Graphics commands (`graphics.*`, `fonts.list`): the New Layer menu.
//!
//! Creation (`graphics.newText` / `newShape` / `newFromFile` and the New Layer menu, Cmd+T,
//! Cmd+Alt+R/E) makes native (industry-standard) graphics: new layers go into the native graphic named by
//! `clip`, else the selected one, else the one under the playhead, else a new native graphic at
//! the playhead. The reference editor graphic kind is gone (product decision, 2026-11-03): old projects' the reference editor
//! graphics convert to native ones when they open (`podcast_graphic_convert`), so the reference editor
//! layer editing commands (graphics.set / setText / align / group / copyLayers …) were removed;
//! native layers edit with the reference motion graphics app tools.

use assembly_geom::Vec2;
use assembly_project::graphic::SHAPE_OPTS;
use assembly_project::{ClipId, ItemId, ItemKind, Label, Sequence, TrackKind};
use assembly_time::{Tick, TimeRange};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, always, bad, f64_p, has_seq, str_p, time_p, u64_p};
use crate::{EngineError, Result, Session};

type Run = fn(&mut Session, &Value) -> Result<Value>;
type Enabled = fn(&Session) -> std::result::Result<(), String>;

fn spec(
    id: &'static str,
    label: &'static str,
    menu: &'static [&'static str],
    shortcut: Option<&'static str>,
    params: &'static str,
    enabled: Enabled,
    run: Run,
) -> CommandSpec {
    CommandSpec { id, label, menu, shortcut, params, enabled, run, journal: true }
}
fn query(id: &'static str, label: &'static str, params: &'static str, run: Run) -> CommandSpec {
    CommandSpec { id, label, menu: &[], shortcut: None, params, enabled: always, run, journal: false }
}

/// Whether a track item is a graphic clip.
pub fn is_graphic(s: &Session, seq: &Sequence, c: ClipId) -> bool {
    seq.find_item(c).and_then(|(_, it)| s.project.item(it.item)).is_some_and(|p| matches!(p.kind, ItemKind::Graphic { .. }))
}

/// The graphic clip a command acts on: `clip`, else the first selected graphic clip, else the
/// topmost graphic clip under the playhead.
pub fn target_clip(s: &Session, p: &Value) -> Option<ClipId> {
    let seq = s.active_sequence()?;
    if let Some(c) = u64_p(p, "clip").map(ClipId) {
        return is_graphic(s, seq, c).then_some(c);
    }
    if let Some(c) = s.state.selection.iter().copied().find(|c| is_graphic(s, seq, *c)) {
        return Some(c);
    }
    let t = s.playhead();
    seq.video_tracks.iter().rev().filter_map(|tr| tr.item_at(t)).map(|it| it.id).find(|c| is_graphic(s, seq, *c))
}

pub(crate) fn vec2_p(p: &Value, k: &str) -> Option<Vec2> {
    let a = p.get(k)?.as_array()?;
    Some(Vec2::new(a.first()?.as_f64()?, a.get(1)?.as_f64()?))
}

/// Find or create the graphic source item for the active sequence's frame size (source graphics
/// have their own items and are never reused here).
pub(crate) fn graphic_source(p: &mut assembly_project::Project, w: u32, h: u32, rate: assembly_time::FrameRate) -> ItemId {
    if let Some((id, _)) = p.items.iter().find(|(id, i)| {
        !p.source_graphics.contains_key(id) && matches!(i.kind, ItemKind::Graphic { width, height, rate: r } if width == w && height == h && r == rate)
    }) {
        return *id;
    }
    p.add_item("Graphic", Label::Rose, ItemKind::Graphic { width: w, height: h, rate }, None)
}

/// Place a video clip of the item `source` returns (with its duration) at the playhead (or
/// `time`), above clips overlapping its full duration, as one undo step; selects it.
pub(crate) fn place_video_clip(
    s: &mut Session,
    name: &str,
    p: &Value,
    label: &str,
    extra: Vec<assembly_project::EffectInstance>,
    source: impl FnOnce(&mut assembly_project::Project, (u32, u32, assembly_time::FrameRate)) -> (ItemId, Tick),
) -> Result<ClipId> {
    place_video_clip_timed(s, name, p, label, extra, None, source)
}

/// [`place_video_clip`] with Responsive Design - Time (protected intro / outro) on the new clip.
pub(crate) fn place_video_clip_timed(
    s: &mut Session,
    name: &str,
    p: &Value,
    label: &str,
    extra: Vec<assembly_project::EffectInstance>,
    graphic: Option<assembly_project::graphic_design::GraphicMeta>,
    source: impl FnOnce(&mut assembly_project::Project, (u32, u32, assembly_time::FrameRate)) -> (ItemId, Tick),
) -> Result<ClipId> {
    let seq_id = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let t = time_p(s, p, "").unwrap_or_else(|| s.playhead());
    let want_track = u64_p(p, "track").map(|v| v as usize);
    // The name of a track made for this graphic (the stacking order's, by its role), else "Graphics".
    let track_name = p["trackName"].as_str().unwrap_or("Graphics").to_string();
    let name = name.to_string();
    s.edit(label, |pr, st| {
        let (w, h, rate) = {
            let q = pr.sequence(seq_id).ok_or(EngineError::NoSequence)?;
            (q.settings.width, q.settings.height, q.settings.frame_rate)
        };
        let (src, dur) = source(pr, (w, h, rate));
        let source_size = pr.item(src).and_then(|i| i.as_media()).and_then(|m| m.info.video.as_ref()).map(|v| (v.width, v.height)).unwrap_or((w, h));
        let t = rate.snap(t);
        let dur = dur.max(rate.frame_duration());
        let mut ti = pr.make_track_item(src, TrackKind::Video, t, TimeRange::new(Tick::ZERO, dur), rate).ok_or_else(|| bad("graphics.newText", "bad item"))?;
        ti.name = name;
        ti.effects.extend(extra);
        ti.graphic = graphic.map(Box::new);
        for e in &mut ti.effects {
            assembly_project::resolve_auto_points(e, (w, h), source_size);
        }
        let id = ti.id;
        let track_id = assembly_project::TrackId(pr.alloc_id());
        let q = pr.sequence_mut(seq_id).ok_or(EngineError::NoSequence)?;
        let range = TimeRange::new(t, dur);
        let free = |tr: &assembly_project::Track| !tr.items.iter().any(|i| i.range().overlaps(&range));
        let idx = match want_track {
            // A new "Graphics" track inserted at `i` (the stacking order asked for it).
            Some(i) if p["insertTrack"] == true => {
                let i = i.min(q.video_tracks.len());
                q.video_tracks.insert(i, assembly_project::Track::new(track_id, TrackKind::Video, track_name.clone()));
                i
            }
            // The track the stacking order picked: an empty one with only its default name takes the graphic's name too.
            Some(i) if i < q.video_tracks.len() && free(&q.video_tracks[i]) => {
                if let Some(tr) = q.video_tracks.get_mut(i).filter(|tr| tr.items.is_empty() && is_default_video_name(&tr.name)) {
                    tr.name = track_name.clone();
                }
                i
            }
            Some(i) if i < q.video_tracks.len() => return Err(bad("graphics.newText", format!("V{} is not free here", i + 1))),
            _ => {
                let top = q.video_tracks.iter().rposition(|tr| tr.items.iter().any(|i| i.range().overlaps(&range))).map_or(0, |k| k + 1);
                // A track named for other material (a camera, "Cutout", "B-roll") is not a graphics track.
                let ours = |tr: &assembly_project::Track| tr.name == "Graphics" || is_default_video_name(&tr.name);
                match (top..q.video_tracks.len()).find(|&i| free(&q.video_tracks[i]) && !q.video_tracks[i].locked && ours(&q.video_tracks[i])) {
                    // An empty track with only its default name ("Video 2") becomes the graphics track it now is.
                    Some(i) => {
                        if let Some(tr) = q.video_tracks.get_mut(i).filter(|tr| tr.items.is_empty() && is_default_video_name(&tr.name)) {
                            tr.name = "Graphics".to_string();
                        }
                        i
                    }
                    None => {
                        // ponytail: every caller places a graphic, so a new track is a graphics track
                        q.video_tracks.push(assembly_project::Track::new(track_id, TrackKind::Video, "Graphics".to_string()));
                        q.video_tracks.len() - 1
                    }
                }
            }
        };
        q.video_tracks[idx].items.push(ti);
        q.video_tracks[idx].sort();
        q.check().map_err(EngineError::Other)?;
        st.selection = vec![id];
        Ok(id)
    })
}

/// The native graphic new layers go into: `clip` when it is native, else the selected native
/// graphic, else the topmost native graphic under the playhead.
fn native_target(s: &Session, p: &Value) -> Option<(ClipId, ItemId)> {
    let seq = s.active_sequence()?;
    let native = |c: ClipId| seq.find_item(c).map(|(_, it)| (c, it.item)).filter(|(_, i)| s.project.podcast_graphics.contains_key(i));
    if let Some(c) = u64_p(p, "clip").map(ClipId) {
        return native(c);
    }
    if let Some(hit) = s.state.selection.iter().find_map(|c| native(*c)) {
        return Some(hit);
    }
    let t = s.playhead();
    seq.video_tracks.iter().rev().filter_map(|tr| tr.item_at(t)).find_map(|it| native(it.id))
}

/// Native (industry-standard) creation for the graphics commands: `commands` (a native layer creation,
/// optionally followed by `prop.set`) go into the native target graphic, or start a new one at
/// the playhead (`time`) lasting `seconds`; `newClip` forces a new graphic. One undo step.
/// Returns `clip`, `item` and the native `layer` id, with `native: true`.
fn native_create(s: &mut Session, p: &Value, commands: Vec<Value>) -> Result<Value> {
    let into = if p.get("newClip").and_then(Value::as_bool) == Some(true) { None } else { native_target(s, p) };
    let mut out = match into {
        Some((clip, item)) => {
            let r = crate::podcast_composition::command(s, &json!({"item": item.0, "commands": commands}))?;
            s.state.selection = vec![clip];
            let layer = r["results"].as_array().and_then(|a| a.iter().find_map(|x| x["layer"].as_u64()));
            json!({"clip": clip.0, "item": item.0, "layer": layer})
        }
        None => {
            let mut q = json!({"commands": commands, "duration": f64_p(p, "seconds").unwrap_or(5.0).clamp(0.1, 120.0)});
            if let Some(t) = p.get("time") {
                q["time"] = t.clone();
            }
            crate::podcast_graphics::new_empty(s, &q)?
        }
    };
    out["native"] = json!(true);
    Ok(out)
}

fn new_shape_cmd(s: &mut Session, p: &Value, shape: &str) -> Result<Value> {
    let mut q = p.clone();
    q["shape"] = json!(shape);
    (find_spec("graphics.newShape")?.run)(s, &q)
}

fn find_spec(id: &str) -> Result<CommandSpec> {
    commands().into_iter().find(|c| c.id == id).ok_or_else(|| EngineError::UnknownCommand(id.to_string()))
}

/// New Layer ▸ From file…: the picture / video imported, then a footage layer on top of the
/// selected motion graphic (`clip`), else of a new one at the playhead lasting as long as the
/// video (stills 5 s, at most 120 s). A picture larger than the graphic is scaled to fit. One
/// undo step after the import.
fn new_from_file(s: &mut Session, p: &Value) -> Result<Value> {
    const ID: &str = "graphics.newFromFile";
    let path = str_p(p, "path").ok_or_else(|| bad(ID, "need `path`"))?.to_string();
    let r = s.execute("file.import", json!({"paths": [path]}))?;
    let media = r["items"]
        .as_array()
        .and_then(|a| a.first())
        .and_then(Value::as_u64)
        .map(ItemId)
        .ok_or_else(|| bad(ID, r["errors"].as_array().and_then(|e| e.first()).and_then(Value::as_str).unwrap_or("nothing imported").to_string()))?;
    let pi = s.project.item(media).ok_or_else(|| bad(ID, "no such item"))?;
    let (name, dur, still) = (pi.name.clone(), pi.duration(), matches!(&pi.kind, ItemKind::Media(m) if m.info.kind == assembly_media::MediaKind::Still));
    let size = assembly_render::source_size(&s.project, media).unwrap_or((1, 1));
    let before = s.history.undo.len();
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let native = |c: ClipId| seq.find_item(c).map(|(_, it)| (c, it.item)).filter(|(_, i)| s.project.podcast_graphics.contains_key(i));
    let into = match u64_p(p, "clip").map(ClipId) {
        Some(c) => native(c),
        None => s.state.selection.iter().find_map(|c| native(*c)),
    };
    let (clip, item) = match into {
        Some(hit) => hit,
        None => {
            let seconds = if still || dur <= Tick::ZERO { 5.0 } else { dur.seconds().clamp(0.1, 120.0) };
            let mut q = json!({"duration": seconds, "name": name});
            if let Some(t) = p.get("time") {
                q["time"] = t.clone();
            }
            let r = crate::podcast_graphics::new_empty(s, &q)?;
            let ids = (r["clip"].as_u64(), r["item"].as_u64());
            let (Some(c), Some(i)) = ids else { return Err(bad(ID, "the new graphic was not placed")) };
            (ClipId(c), ItemId(i))
        }
    };
    let layer = s.execute("podcast.graphic.addFootage", json!({"item": item.0, "media": media.0}))?["layer"].clone();
    let canvas = s.project.podcast_graphics.get(&item).and_then(|g| {
        crate::podcast_graphics::load(g).ok().and_then(|w| w.project.comp(assembly_motion_engine::project::ItemId(g.comp)).map(|c| (c.width, c.height)))
    });
    if let Some((w, h)) = canvas {
        let fit = (w as f64 / size.0.max(1) as f64).min(h as f64 / size.1.max(1) as f64) * 100.0;
        if fit < 100.0 {
            let set = json!([{"id": "prop.set", "params": {"layer": layer, "path": "transform/scale", "value": [fit, fit, 100.0]}}]);
            crate::podcast_composition::command(s, &json!({"item": item.0, "commands": set}))?;
        }
    }
    crate::graphic_templates::fold_undo(s, before, "New Layer From File");
    s.state.selection = vec![clip];
    Ok(json!({"clip": clip.0, "item": item.0, "layer": layer, "media": media.0, "native": true}))
}

/// Graphics ▸ New Layer menu commands (shapes, vertical text, from file).
fn menu_commands() -> Vec<CommandSpec> {
    vec![
        spec(
            "graphics.newVerticalText",
            "Vertical Text",
            &["Graphics and Titles", "New Layer"],
            None,
            r#"{"text":str="New Text","position":[x,y]?,"clip":id?,"size":px=100,"seconds":f64=5,"time":ticks?}"#,
            has_seq,
            |s, p| {
                let mut p = if p.is_object() { p.clone() } else { json!({}) };
                p["vertical"] = json!(true);
                (find_spec("graphics.newText")?.run)(s, &p)
            },
        ),
        spec(
            "graphics.newRectangle",
            "Rectangle",
            &["Graphics and Titles", "New Layer"],
            Some("Cmd+Alt+R"),
            r#"{"position":[x,y]?,"size":[w,h]=[400,200],"clip":id?}"#,
            has_seq,
            |s, p| new_shape_cmd(s, p, "rectangle"),
        ),
        spec(
            "graphics.newEllipse",
            "Ellipse",
            &["Graphics and Titles", "New Layer"],
            Some("Cmd+Alt+E"),
            r#"{"position":[x,y]?,"size":[w,h]=[400,200],"clip":id?}"#,
            has_seq,
            |s, p| new_shape_cmd(s, p, "ellipse"),
        ),
        spec(
            "graphics.newPolygon",
            "Polygon",
            &["Graphics and Titles", "New Layer"],
            None,
            r#"{"position":[x,y]?,"size":[w,h]=[300,300],"sides":n=6,"clip":id?}"#,
            has_seq,
            |s, p| {
                let mut q = if p.is_object() { p.clone() } else { json!({}) };
                if q.get("size").is_none() {
                    q["size"] = json!([300, 300]);
                }
                new_shape_cmd(s, &q, "polygon")
            },
        ),
        spec(
            "graphics.newFromFile",
            "From file…",
            &["Graphics and Titles", "New Layer"],
            None,
            r#"{"path":str,"clip":id?,"time":ticks?} (imports the picture or video as a footage layer: into the selected motion graphic, else a new one at the playhead)"#,
            has_seq,
            new_from_file,
        ),
    ]
}

pub fn commands() -> Vec<CommandSpec> {
    let mut v = vec![
        spec(
            "graphics.newText",
            "Text",
            &["Graphics and Titles", "New Layer"],
            Some("Cmd+T"),
            r#"{"text":str="New Text","position":[x,y]?,"clip":id? (a native graphic: the layer goes into it),"newClip":bool?,"vertical":bool=false,"size":px=100,"font":str?,"fontStyle":str?,"seconds":f64=5,"track":index?,"time":ticks?}"#,
            has_seq,
            |s, p| {
                let text = str_p(p, "text").unwrap_or("New Text").to_string();
                // Settings ▸ Graphics ▸ Text: smart quotes, ligatures, default font
                let gp = s.prefs.graphics.clone();
                let text = if gp.smart_quotes { crate::settings::smart_quotes(&text) } else { text };
                let (w, h) = s.active_sequence().map(|q| (q.settings.width, q.settings.height)).unwrap_or((1920, 1080));
                let pos = vec2_p(p, "position").unwrap_or(Vec2::new(w as f64 / 2.0, h as f64 / 2.0));
                let size = f64_p(p, "size").unwrap_or(100.0);
                // Native text: centred on the frame by default, left aligned at a given point.
                let mut q = json!({
                    "text": text, "position": [pos.x, pos.y], "size": size, "fill": [1.0, 1.0, 1.0], "ligatures": gp.ligatures,
                    "justify": if p.get("position").is_some() { "left" } else { "center" },
                    "vertical": p.get("vertical").and_then(Value::as_bool) == Some(true),
                });
                if !gp.default_font.trim().is_empty() {
                    q["font"] = json!(gp.default_font.trim());
                }
                for (k, id) in [("font", "font"), ("fontStyle", "style")] {
                    if let Some(v) = str_p(p, k) {
                        q[id] = json!(v);
                    }
                }
                native_create(s, p, vec![json!({"id": "layer.newText", "params": q})])
            },
        ),
        spec(
            "graphics.newShape",
            "Shape",
            &[],
            None,
            r#"{"shape":"rectangle|ellipse|polygon|path","position":[x,y]?,"size":[w,h]=[400,200],"points":[[x,y],…]?,"handles":[[dx,dy],…]? (path: in, out per point),"closed":bool=true (path: false = an open, stroke-only path),"clip":id?,"newClip":bool?,"seconds":f64=5}"#,
            has_seq,
            |s, p| {
                let shape = str_p(p, "shape").unwrap_or("rectangle").to_ascii_lowercase();
                let k = SHAPE_OPTS
                    .iter()
                    .position(|o| o.to_ascii_lowercase() == shape)
                    .ok_or_else(|| bad("graphics.newShape", format!("unknown shape `{shape}`")))? as u32;
                let (w, h) = s.active_sequence().map(|q| (q.settings.width, q.settings.height)).unwrap_or((1920, 1080));
                let pos = vec2_p(p, "position").unwrap_or(Vec2::new(w as f64 / 2.0, h as f64 / 2.0));
                let size = vec2_p(p, "size").unwrap_or(Vec2::new(400.0, 200.0));
                let points: Vec<[f32; 2]> = p
                    .get("points")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(|q| Some([q.get(0)?.as_f64()? as f32, q.get(1)?.as_f64()? as f32])).collect())
                    .unwrap_or_default();
                let closed = p.get("closed").and_then(Value::as_bool).unwrap_or(true);
                if k == 3 && points.len() < if closed { 3 } else { 2 } {
                    return Err(bad("graphics.newShape", if closed { "a closed path needs at least 3 points" } else { "a path needs at least 2 points" }));
                }
                let command = match k {
                    0 | 1 => {
                        json!({"id": "layer.newShape", "params": {"kind": if k == 0 { "rect" } else { "ellipse" }, "size": [size.x, size.y], "position": [pos.x, pos.y]}})
                    }
                    2 => json!({"id": "layer.newShape", "params": {"kind": "polygon", "size": [size.x, size.y], "position": [pos.x, pos.y]}}),
                    // Pen handles: entry 2i is point i's in handle, 2i + 1 its out handle
                    _ => {
                        let h = |k: usize| {
                            p.get("handles").and_then(|a| a.get(k)).and_then(|v| Some([v.get(0)?.as_f64()?, v.get(1)?.as_f64()?])).unwrap_or([0.0; 2])
                        };
                        json!({"id": "shape.newPath", "params": {
                            "space": "comp", "closed": closed,
                            "vertices": points.iter().map(|q| [pos.x + q[0] as f64, pos.y + q[1] as f64]).collect::<Vec<_>>(),
                            "inTangents": (0..points.len()).map(|i| h(2 * i)).collect::<Vec<_>>(),
                            "outTangents": (0..points.len()).map(|i| h(2 * i + 1)).collect::<Vec<_>>(),
                        }})
                    }
                };
                let mut commands = vec![command];
                if let (2, Some(n)) = (k, f64_p(p, "sides")) {
                    commands.push(json!({"id": "prop.set", "params": {"path": "contents/group/contents/star/points", "value": n.clamp(3.0, 100.0)}}));
                }
                native_create(s, p, commands)
            },
        ),
        query(
            "fonts.list",
            "List Fonts",
            r#"{"system":bool=true (scan the system font folders)} -> [{family, styles, bundled, origin: "bundled"|"system"|"user", file? (an installed font: may be missing on another machine)}]; Apple's system fonts are listed as "SF Pro", "SF Pro Rounded", "SF Mono", "SF Compact""#,
            |_, p| {
                if p.get("system").and_then(Value::as_bool).unwrap_or(true) {
                    assembly_text::fonts::scan_system();
                }
                let faces = assembly_text::fonts::all_faces();
                // bundled = ships with the app (the font library and the podcast scene fonts): never read from the system
                let bundled = |f: &str| faces.iter().any(|g| g.info.origin != "system" && g.info.family == f);
                // where a family is drawn from: the engine's own fonts, or a file installed on this machine (may be missing on another)
                let source = |f: &str| {
                    let face = faces.iter().find(|g| g.info.family == f && g.info.coords.is_empty()).or_else(|| faces.iter().find(|g| g.info.family == f));
                    let file = face.and_then(|g| match &g.info.data {
                        assembly_text::fonts::FaceData::File(p) => Some(p.to_string_lossy().into_owned()),
                        _ => None,
                    });
                    (face.map_or("bundled", |g| g.info.origin), file)
                };
                Ok(json!(
                    assembly_text::families()
                        .into_iter()
                        .map(|(f, st)| {
                            let (origin, file) = source(&f);
                            let mut e = json!({"bundled": bundled(&f), "family": f, "styles": st, "origin": origin});
                            if let Some(file) = file {
                                e["file"] = json!(file);
                            }
                            e
                        })
                        .collect::<Vec<_>>()
                ))
            },
        ),
    ];
    v.extend(menu_commands());
    v
}

/// Motion graphics draw with the motion engine's own font database: give it the bundled library too, so a
/// bundled family renders the same there as in captions and titles (and never from an installed copy).
pub(crate) fn register_bundled_fonts() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        for bytes in assembly_text::fonts::LIBRARY.iter() {
            assembly_motion_engine::text::fonts::add_font_data(bytes.to_vec());
        }
    });
}

#[cfg(test)]
#[path = "graphics_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "graphics_native_tests.rs"]
mod native_tests;

/// "Video 3": the name a video track gets when nobody named it.
fn is_default_video_name(name: &str) -> bool {
    name.strip_prefix("Video ").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}
