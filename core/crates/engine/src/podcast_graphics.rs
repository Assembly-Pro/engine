//! Podcast graphics use the motion engine in-process. Their complete compositions live in
//! Assembly Pro Engine's project snapshots, so preview, export, save and undo see the same data.
use std::sync::Arc;

use assembly_frame::{AudioBuffer, VideoFrame};
use assembly_media::{FrameRequest, Generator, MediaInfo, MediaSource};
use assembly_motion_engine as ec;
use assembly_project::{ClipId, ItemId, ItemKind, Label, MediaClip, MediaRef, PodcastGraphic, Project};
use assembly_time::Tick;
use serde_json::{Value, json};

use crate::commands::{CommandSpec, always, bad, has_seq};
use crate::{EngineError, Result, Session};

#[cfg(test)]
#[path = "compact_io_tests.rs"]
mod compact_io_tests;
#[path = "podcast_graphic_convert.rs"]
pub(crate) mod convert;
#[path = "podcast_graphics_gpu.rs"]
pub(crate) mod gpu;
#[path = "podcast_graphics_graph.rs"]
mod graph_samples;

fn ec_run(s: &mut ec::Session, command: &str, params: Value) -> Result<Value> {
    s.execute(command, params).map_err(|e| EngineError::Other(format!("Graphic: {e}")))
}

fn number(p: &Value, key: &str, default: f64, low: f64, high: f64) -> Result<f64> {
    let value = match p.get(key) {
        None => default,
        Some(v) => v.as_f64().ok_or_else(|| bad("podcast.graphic", format!("{key} must be a number")))?,
    };
    if !value.is_finite() || value < low || value > high {
        return Err(bad("podcast.graphic", format!("{key} must be between {low} and {high}")));
    }
    Ok(value)
}

fn text(p: &Value, key: &str, default: &str) -> Result<String> {
    let value = match p.get(key) {
        None => default,
        Some(v) => v.as_str().ok_or_else(|| bad("podcast.graphic", format!("{key} must be text")))?,
    };
    if value.chars().count() > 240 {
        return Err(bad("podcast.graphic", format!("{key} is limited to 240 characters")));
    }
    Ok(value.to_owned())
}

fn color(p: &Value, default: &str) -> Result<String> {
    let color = text(p, "color", default)?;
    if color.len() != 7 || !color.starts_with('#') || !color.bytes().skip(1).all(|c| c.is_ascii_hexdigit()) {
        return Err(bad("podcast.graphic", "color must be #RRGGBB"));
    }
    Ok(color)
}

pub fn selected(s: &Session) -> Option<ItemId> {
    let sequence = s.active_sequence()?;
    s.state.selection.iter().filter_map(|id| sequence.find_item(*id).map(|(_, clip)| clip.item)).find(|id| s.project.podcast_graphics.contains_key(id))
}

/// Whether a clip other than `clip` (in any sequence) uses the composition `item`.
fn shared_by_other_clip(p: &Project, item: ItemId, clip: ClipId) -> bool {
    p.sequences().filter_map(|i| i.as_sequence()).flat_map(|q| q.all_tracks()).flat_map(|t| &t.items).any(|c| c.item == item && c.id != clip)
}

/// Give `clip` (in `seq`) its own copy of its native composition: a new project item next to
/// the original with the same name and a deep copy of the composition. A Nest is a sequence,
/// not a composition, so it stays shared. Returns the new item.
pub(crate) fn fork_clip(p: &mut Project, seq: ItemId, clip: ClipId) -> Option<ItemId> {
    let item = p.sequence(seq)?.find_item(clip)?.1.item;
    let graphic = p.podcast_graphics.get(&item)?.clone();
    let source = p.item(item)?.clone();
    let bin = p.root.parent_of(item);
    let copy = p.add_item(&source.name, source.label, source.kind, bin);
    if let Some(made) = p.item_mut(copy) {
        made.metadata = source.metadata;
    }
    p.podcast_graphics.insert(copy, graphic);
    p.sequence_mut(seq)?.find_item_mut(clip)?.1.item = copy;
    Some(copy)
}

/// Razor halves, pasted and Alt-dragged copies: every clip of `seq` that is new since `before`
/// and still shares its native composition with another clip gets its own (the reference editor/the reference motion graphics app users
/// expect independent clips). Old projects whose clips already share are left alone, and so are
/// workflow-generated scenes (`_assemblyScene` metadata): their split fragments deliberately keep
/// one owned composition so reruns update every fragment.
pub(crate) fn unshare_new_clips(p: &mut Project, seq: ItemId, before: &std::collections::HashSet<ClipId>) {
    let new: Vec<(ClipId, ItemId)> = p
        .sequence(seq)
        .into_iter()
        .flat_map(|q| q.all_tracks())
        .flat_map(|t| &t.items)
        .filter(|c| !before.contains(&c.id) && p.podcast_graphics.get(&c.item).is_some_and(|g| crate::podcast_scene::metadata(g).is_null()))
        .map(|c| (c.id, c.item))
        .collect();
    for (clip, item) in new {
        if shared_by_other_clip(p, item, clip) {
            fork_clip(p, seq, clip);
        }
    }
}

pub(crate) fn target(s: &Session, p: &Value) -> Result<ItemId> {
    let id = match p.get("item") {
        Some(value) => ItemId(value.as_u64().ok_or_else(|| bad("podcast.graphic", "item must be an id"))?),
        None => selected(s).ok_or_else(|| bad("podcast.graphic", "select a podcast graphic"))?,
    };
    if !s.project.podcast_graphics.contains_key(&id) {
        return Err(bad("podcast.graphic", "item is not a podcast graphic"));
    }
    Ok(id)
}

pub(crate) fn load(graphic: &PodcastGraphic) -> Result<ec::Session> {
    crate::podcast_scene::register_fonts();
    let project = crate::podcast_composition::decode(&graphic.project, graphic.comp)?;
    let mut session = ec::Session::new();
    session.expr = Some(Arc::new(assembly_motion_expr::Expressions));
    session.expr_check = Some(assembly_motion_expr::check_syntax);
    session.replace_project(project, None);
    session.open_comp(ec::project::ItemId(graphic.comp));
    Ok(session)
}

/// The reference motion graphics app expression runtime (stateless; compiled scripts are cached per thread). Runaway
/// scripts stop at its loop, recursion, nesting and instruction limits; it has no file,
/// network or process access.
pub(crate) const EXPR: &assembly_motion_expr::Expressions = &assembly_motion_expr::Expressions;

/// Expression state of `p` for the property tree: text, switch, post-expression value and
/// the error the timeline shows (evaluation error, or the syntax error that disabled it).
fn expression_state(ctx: &ec::render::EvalCtx, layer: &ec::project::Layer, p: &ec::project::Property, at: ec::time::Tick) -> Value {
    let Some(e) = &p.expr else { return Value::Null };
    let pre = p.value_at(at);
    let (value, error) = if e.text.trim().is_empty() {
        (pre, None)
    } else if e.enabled {
        match ec::render::ExprHost::eval(EXPR, ctx, layer, p, &pre) {
            Ok(v) => (v, None),
            Err(message) => (pre, Some(message)),
        }
    } else {
        (pre, assembly_motion_expr::check_syntax(&e.text).err())
    };
    json!({"text":e.text,"enabled":e.enabled,"value":value.to_json(),"error":error})
}

/// The runtime's Expression Language menu: (category, [(label, inserted text)]).
/// Graphic frames composited on appa-motion's GPU so far in this process (diagnostics, tests).
pub fn gpu_frames() -> u64 {
    gpu::GPU_FRAMES.load(std::sync::atomic::Ordering::Relaxed)
}

/// Before the process exits: wait (at most `max`) for the background graphics GPU start to leave the
/// GPU driver (see `gpu::wait_for_warm_up`). True when nothing is left running.
pub fn wait_for_background_gpu(max: std::time::Duration) -> bool {
    gpu::wait_for_warm_up(max) != gpu::WarmUp::Running
}

/// Start the graphics GPU in the background now (it otherwise starts when the first graphic
/// source is made; preview frames asked for before it is ready render on the CPU, an export's
/// wait for it).
pub fn warm_up_gpu() {
    gpu::warm_up();
}

/// Start the graphics GPU now (blocking) and say whether this machine has one.
pub fn gpu_available() -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    {
        gpu::gpu().is_some()
    }
    #[cfg(target_arch = "wasm32")]
    {
        false
    }
}

pub fn expression_language_menu() -> Vec<(&'static str, Vec<(&'static str, &'static str)>)> {
    ec::commands::expr_tools::language_menu()
}

/// `expression_state` at comp time `t` (ticks) of comp `cid`, for callers outside the tree.
pub(crate) fn expression_at(
    project: &ec::project::Project,
    cid: ec::project::ItemId,
    comp: &ec::project::Comp,
    layer: &ec::project::Layer,
    p: &ec::project::Property,
    t: i64,
) -> Value {
    let ctx = ec::render::EvalCtx { expr: Some(EXPR), ..ec::render::EvalCtx::new(project, cid, comp, ec::time::Tick(t)) };
    expression_state(&ctx, layer, p, layer.layer_time(ec::time::Tick(t)))
}

/// Post-expression values for the graph editor (the reference motion graphics app's Show Post-Expression Graph) across the
/// layer's span in the displayed comp, up to the first failing frame.
// ponytail: at most 120 evenly spaced frames per property, from the shared graph budget;
// sample per visible pixel if fast expressions look coarse.
fn expression_samples(
    ctx: &ec::render::EvalCtx,
    layer: &ec::project::Layer,
    p: &ec::project::Property,
    budget: &mut usize,
    root_at: &dyn Fn(ec::time::Tick) -> ec::time::Tick,
) -> Vec<Value> {
    let (start, end) = (layer.in_point.0.max(0), layer.out_point.0.min(ctx.comp.duration.0));
    let step = ctx.comp.frame_duration().0.max(1).max(end.saturating_sub(start) / 120 + 1);
    let mut samples = Vec::new();
    let mut t = start;
    while t < end && *budget > 0 {
        *budget -= 1;
        let pre = p.value_at(layer.layer_time(ec::time::Tick(t)));
        match ec::render::ExprHost::eval(EXPR, &ctx.at(ec::time::Tick(t)), layer, p, &pre) {
            Ok(v) => samples.push(json!({"compTime":root_at(ec::time::Tick(t)).0,"value":v.to_json()})),
            // Stop at the first failing frame: errors can be slow (runaway budget).
            Err(_) => break,
        }
        t = t.saturating_add(step);
    }
    samples
}

pub(crate) fn save(graphic: &mut PodcastGraphic, session: &ec::Session) -> Result<()> {
    let raw = session.project.to_file_json().map_err(|e| bad("podcast.graphic", e.to_string()))?;
    crate::podcast_composition::decode(&raw, graphic.comp)?;
    graphic.project = crate::podcast_scene::preserve_metadata(graphic, &raw)?.into();
    Ok(())
}

fn apply(session: &mut ec::Session, graphic: &PodcastGraphic, p: &Value) -> Result<()> {
    let current = describe_session(session, graphic)?;
    if current["simple"] != true {
        return Err(bad("podcast.graphic", "use layer commands for a layered composition"));
    }
    let title = text(p, "title", current["title"].as_str().unwrap_or(""))?;
    let subtitle = text(p, "subtitle", current["subtitle"].as_str().unwrap_or(""))?;
    let size = number(p, "size", current["size"].as_f64().unwrap_or(56.0), 12.0, 240.0)?;
    let fill = color(p, current["color"].as_str().unwrap_or("#FFFFFF"))?;
    let x = number(p, "x", current["x"].as_f64().unwrap_or(8.0), 0.0, 90.0)?;
    let y = number(p, "y", current["y"].as_f64().unwrap_or(78.0), 5.0, 85.0)?;
    let fade = number(p, "fade", current["fade"].as_f64().unwrap_or(0.3), 0.0, 2.0)?;
    let comp = session.project.comp(ec::project::ItemId(graphic.comp)).ok_or_else(|| bad("podcast.graphic", "missing composition"))?;
    let (width, height, duration) = (comp.width as f64, comp.height as f64, comp.duration.seconds());
    if fade >= duration {
        return Err(bad("podcast.graphic", "fade must be shorter than the graphic"));
    }
    for (layer, value, font_size, dy) in [(graphic.title, title, size, 0.0), (graphic.subtitle, subtitle, size * 0.6, size * 1.3)] {
        ec_run(session, "layer.setText", json!({"layer":layer,"text":value,"size":font_size,"fill":fill,"justify":"left","strokeOverFill":false}))?;
        ec_run(session, "prop.set", json!({"layer":layer,"path":"transform/position","value":[width*x/100.0,height*y/100.0+dy,0.0]}))?;
        ec_run(session, "prop.toggleAnimation", json!({"layer":layer,"path":"transform/opacity","value":false}))?;
        ec_run(session, "prop.set", json!({"layer":layer,"path":"transform/opacity","value":100.0}))?;
        if fade > 0.0 {
            ec_run(session, "prop.addKey", json!({"layer":layer,"path":"transform/opacity","time":0.0,"value":0.0}))?;
            ec_run(session, "prop.addKey", json!({"layer":layer,"path":"transform/opacity","time":fade,"value":100.0}))?;
        }
    }
    Ok(())
}

fn describe_session(session: &ec::Session, graphic: &PodcastGraphic) -> Result<Value> {
    let comp = session.project.comp(ec::project::ItemId(graphic.comp)).ok_or_else(|| bad("podcast.graphic", "missing composition"))?;
    if graphic.title == 0 || comp.layer(ec::project::LayerId(graphic.title)).is_none() || comp.layers.len() != 2 {
        return Ok(json!({"simple":false,"width":comp.width,"height":comp.height,"duration":comp.duration.seconds()}));
    }
    let layer = comp.layer(ec::project::LayerId(graphic.title)).ok_or_else(|| bad("podcast.graphic", "missing title"))?;
    let doc = layer.props.prop("text/sourceText").and_then(|p| p.value.as_text()).ok_or_else(|| bad("podcast.graphic", "missing title text"))?;
    let subtitle = comp
        .layer(ec::project::LayerId(graphic.subtitle))
        .and_then(|l| l.props.prop("text/sourceText"))
        .and_then(|p| p.value.as_text())
        .map(|t| t.text.as_str())
        .unwrap_or("");
    let position = layer.props.prop("transform/position").map(|p| p.value.to_json()).unwrap_or(json!([0, 0, 0]));
    let fade = layer.props.prop("transform/opacity").and_then(|p| p.keys.last()).map_or(0.0, |key| key.time.seconds());
    let rgb: Vec<u8> = doc.fill.iter().take(3).map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8).collect();
    let hex = format!("#{:02X}{:02X}{:02X}", rgb.first().copied().unwrap_or(255), rgb.get(1).copied().unwrap_or(255), rgb.get(2).copied().unwrap_or(255));
    Ok(json!({"simple":true,"title":doc.text,"subtitle":subtitle,"size":doc.size,"color":hex,
        "x":position[0].as_f64().unwrap_or(0.0)*100.0/comp.width.max(1) as f64,
        "y":position[1].as_f64().unwrap_or(0.0)*100.0/comp.height.max(1) as f64,"fade":fade,
        "width":comp.width,"height":comp.height,"duration":comp.duration.seconds()}))
}

pub fn describe(s: &Session, item: ItemId) -> Result<Value> {
    let graphic = s.project.podcast_graphics.get(&item).ok_or_else(|| bad("podcast.graphic", "missing graphic"))?;
    let mut value = describe_session(&load(graphic)?, graphic)?;
    value["item"] = json!(item.0);
    value["composition"] = serde_json::from_str::<Value>(&graphic.project).map_err(|e| bad("podcast.graphic", e.to_string()))?;
    value["comp"] = json!(graphic.comp);
    value["generation"] = crate::podcast_scene::metadata(graphic);
    // The generated baseline is private merge state, not editable composition data.
    // Keep it saved in the project without duplicating it in inspection/provider context.
    if let Some(meta) = value["generation"].as_object_mut() {
        meta.remove("baseline");
    }
    if let Some(meta) = value["composition"]["_assemblyScene"].as_object_mut() {
        meta.remove("baseline");
    }
    let loaded = load(graphic)?;
    let root = loaded.project.comp(ec::project::ItemId(graphic.comp)).ok_or_else(|| bad("podcast.graphic", "missing composition"))?;
    value["fps"] = json!(root.frame_rate.as_f64());
    value["layers"] = json!(
        loaded
            .project
            .comps()
            .flat_map(|(id, c)| c.layers.iter().map(move |l| {
                let prop = |path| l.props.prop(path).map(|p| p.value.to_json()).unwrap_or(Value::Null);
                let doc = l.props.prop("text/sourceText").and_then(|p| p.value.as_text());
                let mut properties=Vec::new();
                l.props.walk("", &mut |path,p| { properties.push(json!({"path":path,"name":p.name,"match":p.match_id,"value":p.value.to_json(),"keys":p.keys.iter().map(|k|json!({"time":k.time.seconds(),"value":k.value.to_json(),"interpolation":k.out_interp})).collect::<Vec<_>>(),"animatable":!p.static_only})); });
                json!({"comp":id.0,"id":l.id.0,"name":l.name,"kind":l.source.type_name(),"position":prop("transform/position"),"scale":prop("transform/scale"),
            "opacity":prop("transform/opacity"),"textMetrics":doc.map(crate::podcast_scene::text_metrics),"text":doc.map(|t| &t.text),"size":doc.map(|t|t.size),"properties":properties,
            "scene3d":crate::compose3d::layer::snapshot(l),
            "code":crate::compose3d::code_layer::snapshot(c, l, *id, ec::time::Tick::ZERO)})
            }))
            .collect::<Vec<_>>()
    );

    Ok(value)
}

/// `podcast.graphic.inspect {compact:true}`: The motion engine's `comp.outline` of the graphic (or of the
/// precomp at `compPath`) plus each 3D Scene layer's summary; no serialized
/// composition. `layer` = that one layer with every property.
fn describe_compact(s: &Session, item: ItemId, p: &Value) -> Result<Value> {
    const CMD: &str = "podcast.graphic.inspect";
    let graphic = s.project.podcast_graphics.get(&item).ok_or_else(|| bad(CMD, "missing graphic"))?;
    let loaded = load(graphic)?;
    let path: Vec<u64> = match p.get("compPath") {
        None => Vec::new(),
        Some(v) => serde_json::from_value(v.clone()).map_err(|_| bad(CMD, "compPath must contain nested layer ids"))?,
    };
    // resolve_path names `podcast.graphic.command` in its errors; this is the inspect.
    let (comp, _) = crate::podcast_composition::resolve_path(&loaded.project, graphic.comp, &path, Tick::ZERO).map_err(|e| match e {
        EngineError::BadParams { msg, .. } => bad(CMD, format!("compPath: {msg}")),
        e => e,
    })?;
    let layer = match p.get("layer") {
        None => None,
        // a layer id, or a layer name (exact, then any case)
        Some(v) => Some(match (v.as_u64(), v.as_str()) {
            (Some(id), _) => ec::project::LayerId(id),
            (None, Some(name)) => {
                let layers = &loaded.project.comp(ec::project::ItemId(comp)).ok_or_else(|| bad(CMD, "missing composition"))?.layers;
                let lower = name.to_lowercase();
                layers.iter().find(|l| l.name == name).or_else(|| layers.iter().find(|l| l.name.to_lowercase() == lower)).map(|l| l.id).ok_or_else(|| {
                    let names: Vec<String> = layers.iter().map(|l| format!("{} \"{}\"", l.id.0, l.name)).collect();
                    bad(CMD, format!("no layer named \"{name}\" in this composition; its layers (id \"name\"): {}", names.join(", ")))
                })?
            }
            _ => return Err(bad(CMD, "layer must be a layer id or a layer name")),
        }),
    };
    let mut out = ec::commands::query::outline(&loaded.project, ec::project::ItemId(comp), layer).ok_or_else(|| bad(CMD, "missing composition"))?;
    for c in out["comps"].as_array_mut().into_iter().flatten() {
        let Some(comp) = c["id"].as_u64().and_then(|id| loaded.project.comp(ec::project::ItemId(id))) else { continue };
        for row in c["layers"].as_array_mut().into_iter().flatten() {
            let Some(l) = row["id"].as_u64().and_then(|id| comp.layer(ec::project::LayerId(id))) else { continue };
            let value = crate::compose3d::layer::snapshot(l);
            if !value.is_null() {
                row["scene3d"] = value;
            }
        }
    }
    if layer.is_some() && out["comps"][0]["layers"].as_array().is_none_or(Vec::is_empty) {
        return Err(bad(CMD, "no such layer in this composition (a layer of a nested comp needs that comp's compPath)"));
    }
    out["item"] = json!(item.0);
    out["root"] = json!(graphic.comp);
    out["compPath"] = json!(path);
    out["revision"] = json!(crate::podcast_scene::metadata(graphic)["revision"].as_u64().unwrap_or(0));
    Ok(out)
}

/// Root-layer property schema evaluated at the same source time as the timeline renderer.
/// Keys carry both layer and composition ticks: commands take layer time, lanes show comp time.
/// The reference motion graphics app layer-snapping geometry, shared with the motion engine's viewer.
pub use assembly_motion_engine::viewer::{Snap, SnapKind, SnapSource, SnapTarget, snap};
/// Animate / Add ▸ Property entries for native text layers: (`layer.addTextAnimator` property,
/// menu label); `"-"` is a separator.
pub const TEXT_ANIMATOR_KINDS: &[(&str, &str)] = assembly_motion_engine::project::build::TEXT_ANIMATOR_KINDS;

/// Snap targets of the displayed composition in composition pixels: other layers' edges,
/// centres, anchor points and path vertices, plus the composition edges and centre.
pub fn snap_targets(s: &Session, item: ItemId, root_time: Tick, path: &[u64], exclude: &[u64]) -> Result<Vec<SnapTarget>> {
    let graphic = s.project.podcast_graphics.get(&item).ok_or_else(|| bad("podcast.graphic", "missing graphic"))?;
    let loaded = load(graphic)?;
    let (comp_id, time) = crate::podcast_composition::resolve_path(&loaded.project, graphic.comp, path, root_time)?;
    let comp = loaded.project.comp(ec::project::ItemId(comp_id)).ok_or_else(|| bad("podcast.graphic", "Missing composition"))?;
    let ctx = ec::render::EvalCtx { expr: Some(EXPR), ..ec::render::EvalCtx::new(&loaded.project, ec::project::ItemId(comp_id), comp, ec::time::Tick(time.0)) };
    let exclude: Vec<_> = exclude.iter().map(|id| ec::project::LayerId(*id)).collect();
    Ok(ec::viewer::targets(&ctx, &exclude, ec::viewer::SnapOptions { guides: false, grid: false, grid_spacing: 0.0 }))
}

/// Child compositions remain opaque here until their parent-time path can be represented.
pub fn motion_properties(s: &Session, item: ItemId, time: Tick) -> Result<Value> {
    motion_properties_at_path(s, item, time, &[])
}
/// Effects ids the embedded CPU composition path can apply and render, as (id, name, category),
/// sorted by category then name. Left out: audio (graphics have no audio stream), Paint and the
/// analysis effects (their strokes, trackers and solves need tools the embedded editor does not
/// expose), and plug-ins (not loaded in embedded graphics).
pub fn native_effects() -> Vec<(&'static str, &'static str, &'static str)> {
    const ANALYSIS: &[&str] = &[
        "ec.distort.warpstabilizer",
        "ec.perspective.cameratracker",
        "ec.matte.rotobrush",
        "ec.distort.puppet",
        "ec.utility.facetrackpoints",
        "ec.utility.facemeasurements",
        "ec.obsolete.mochashape",
    ];
    ec::effects::registry()
        .iter()
        .filter(|e| !matches!(e.category, "Audio" | "Paint") && !ANALYSIS.contains(&e.id))
        .map(|e| (e.id, e.name, e.category))
        .collect()
}

/// Whether a native effect works in 32 bpc (float) projects: The reference motion graphics app's bit-depth badge in Effects &
/// Presets. There is no GPU badge: embedded graphics render every effect on the CPU.
pub fn native_effect_float(id: &str) -> bool {
    ec::effects::find(id).is_some_and(|e| e.float)
}

/// A native text layer's Source Text at `root_time` for the on-picture editor and the Properties
/// panel: `doc` (the document with its base style), `style` (the first run's character style),
/// `shadow` (Drop Shadow layer style on, off or absent),
/// and one caret per character boundary (`carets`: `[x, top, x, bottom]` in layer pixels, `lines`:
/// the visual line of each). Hit testing, selection and caret moves derive from these.
pub fn text_document(s: &Session, item: ItemId, root_time: Tick, path: &[u64], layer: u64) -> Result<Value> {
    let graphic = s.project.podcast_graphics.get(&item).ok_or_else(|| bad("podcast.graphic", "missing graphic"))?;
    let loaded = load(graphic)?;
    let (comp_id, time) = crate::podcast_composition::resolve_path(&loaded.project, graphic.comp, path, root_time)?;
    let l = loaded
        .project
        .comp(ec::project::ItemId(comp_id))
        .and_then(|c| c.layer(ec::project::LayerId(layer)))
        .ok_or_else(|| bad("podcast.graphic", "missing text layer"))?;
    let doc = match l.props.prop("text/sourceText").map(|p| p.value_at(l.layer_time(ec::time::Tick(time.0)))) {
        Some(ec::keyframe::Value::Text(d)) => *d,
        Some(ec::keyframe::Value::Str(t)) => ec::keyframe::TextDoc::plain(&t),
        _ => return Err(bad("podcast.graphic", "not a text layer")),
    };
    // Same bound as the text metrics inspection: saved documents are untrusted.
    if doc.text.len() > 8000 {
        return Err(bad("podcast.graphic", "Text editing on the picture is limited to 8000 bytes"));
    }
    crate::podcast_scene::register_fonts();
    let lay = ec::text::layout_doc(&doc);
    let carets: Vec<[f64; 4]> = (0..=lay.chars).map(|i| lay.caret(i)).map(|(a, b)| [a.x, a.y, b.x, b.y]).collect();
    let lines: Vec<usize> = (0..=lay.chars).map(|i| lay.line_of_char(i)).collect();
    let style = doc.runs().first().map(|r| r.style.clone()).unwrap_or_default();
    let shadow = drop_shadow_of(l);
    Ok(json!({"text":doc.text,"doc":doc,"style":style,"carets":carets,"lines":lines,"shadow":shadow}))
}

/// Layer ▸ Layer Styles ▸ Drop Shadow: on, off, or None when the layer has none.
fn drop_shadow_of(l: &ec::project::Layer) -> Option<bool> {
    l.layer_styles().and_then(|g| g.sub("dropShadow")).map(|g| g.enabled)
}

/// The Drop Shadow layer style state of any native layer (see `text_document`'s `shadow`).
pub fn drop_shadow(s: &Session, item: ItemId, root_time: Tick, path: &[u64], layer: u64) -> Result<Option<bool>> {
    let graphic = s.project.podcast_graphics.get(&item).ok_or_else(|| bad("podcast.graphic", "missing graphic"))?;
    let loaded = load(graphic)?;
    let (comp_id, _) = crate::podcast_composition::resolve_path(&loaded.project, graphic.comp, path, root_time)?;
    let l = loaded
        .project
        .comp(ec::project::ItemId(comp_id))
        .and_then(|c| c.layer(ec::project::LayerId(layer)))
        .ok_or_else(|| bad("podcast.graphic", "missing layer"))?;
    Ok(drop_shadow_of(l))
}

pub fn motion_properties_at_path(s: &Session, item: ItemId, root_time: Tick, path: &[u64]) -> Result<Value> {
    let graphic = s.project.podcast_graphics.get(&item).ok_or_else(|| bad("podcast.graphic", "missing graphic"))?;
    motion_properties_of(graphic, root_time, path)
}

/// [`motion_properties_at_path`] of a graphic that is not in the session: LARP mode's partly built composition
/// (assembly_engine::graphic_outline::partial_keys), shown in the inline composition view during a show only.
pub fn motion_properties_of(graphic: &PodcastGraphic, root_time: Tick, path: &[u64]) -> Result<Value> {
    let loaded = load(graphic)?;
    let (comp_id, time) = crate::podcast_composition::resolve_path(&loaded.project, graphic.comp, path, root_time)?;
    let comp = loaded.project.comp(ec::project::ItemId(comp_id)).ok_or_else(|| bad("podcast.graphic", "Missing composition"))?;
    let mut chain = Vec::new();
    let mut parent = ec::project::ItemId(graphic.comp);
    for id in path {
        let layer =
            loaded.project.comp(parent).and_then(|c| c.layer(ec::project::LayerId(*id))).ok_or_else(|| bad("podcast.graphic", "Missing nested layer"))?;
        chain.push(layer);
        if let ec::project::LayerSource::Comp { item } = layer.source {
            parent = item;
        }
    }
    let root_at = |mut at: ec::time::Tick| {
        for layer in chain.iter().rev() {
            at = layer.comp_time(at);
        }
        at
    };

    let projection = crate::podcast_composition::projection(&loaded, comp_id, time);
    let metadata = crate::podcast_scene::metadata(graphic);
    let mut layers = Vec::new();
    // Bound graph evaluation independently of imported project key counts.
    let mut graph_budget = 8192usize;
    for (index, layer) in comp.layers.iter().enumerate() {
        if !layer.stretch.is_finite() || layer.stretch == 0.0 {
            return Err(bad("podcast.graphic", "invalid layer time stretch"));
        }
        let at = layer.layer_time(ec::time::Tick(time.0));
        let ctx =
            ec::render::EvalCtx { expr: Some(EXPR), ..ec::render::EvalCtx::new(&loaded.project, ec::project::ItemId(comp_id), comp, ec::time::Tick(time.0)) };
        let mut properties = Vec::new();
        layer.props.walk("", &mut |path, p| {
            if matches!(p.ui, ec::project::ParamUi::Hidden) || (p.three_d_only && !layer.is_3d()) || (p.two_d_only && layer.is_3d()) {
                return;
            }
            let channels = p.value.components().len();
            let numeric = channels > 0 && p.value.interpolates();
            let spatial = p.spatial && matches!(p.value, ec::keyframe::Value::Vec2(_) | ec::keyframe::Value::Vec3(_));
            let ease_dims = if spatial { 1 } else { channels };
            let units = match p.ui {
                ec::project::ParamUi::Percent => "%",
                ec::project::ParamUi::Angle => "degrees",
                ec::project::ParamUi::Pixels | ec::project::ParamUi::Point | ec::project::ParamUi::Point3 => "px",
                _ => "",
            };
            let (samples, complete) = if numeric {
                graph_samples::samples(&p.keys, spatial, &mut graph_budget, |time| root_at(layer.comp_time(time)).0)
            } else { (Vec::new(), true) };
            let mut expression = expression_state(&ctx, layer, p, at);
            // A failing expression is not sampled (a runaway one would cost its budget per frame).
            if numeric && expression["enabled"] == true && expression["error"].is_null() {
                expression["samples"] = json!(expression_samples(&ctx, layer, p, &mut graph_budget, &root_at));
            }
            properties.push(json!({
                "uid":p.uid,"userModified":metadata["modifiedProperties"][format!("{}/{}/{}",comp_id,layer.id.0,p.uid)]==true,"separatedPosition":layer.props.prop("transform/positionX").is_some(),"spatial":spatial,"numeric":numeric,"units":units,"channels":channels,
                "graphSamples":samples,"graphSamplesComplete":complete,"velocityTimebase":"layer-second",
                "path":path, "matchPath":layer.props.match_path_of(p.uid), "label":layer.props.name_path_of(p.uid), "name":p.name, "animatable":!p.static_only,
                "ui":p.ui, "shownDims":if layer.is_3d() { 0 } else { p.shown_dims },
                "groups":layer.props.node_chain(p.uid).unwrap_or_default().iter().filter_map(|node| match node {
                    ec::project::Node::Group(group) => Some(match &group.kind {
                        // Masks carry their mode and Inverted switch (the mask heading's pop-up).
                        ec::project::GroupKind::Mask { mode, inverted, .. } => json!({"id":group.uid,"name":group.name,"matchId":group.match_id,"maskMode":mode.label(),"maskInverted":inverted}),
                        _ => json!({"id":group.uid,"name":group.name,"matchId":group.match_id}),
                    }),
                    ec::project::Node::Prop(_) => None,
                }).collect::<Vec<_>>(),
                "value":p.value_at(at).to_json(),
                "expression":expression,
                "keys":p.keys.iter().enumerate().map(|(i,k)| json!({
                    "time":k.time.0, "compTime":root_at(layer.comp_time(k.time)).0, "value":k.value.to_json(),
                    "incomingVelocity":i.checked_sub(1).map(|segment|ec::keyframe::segment_velocity(&p.keys,segment,k.time,spatial)),
                    "outgoingVelocity":(i+1<p.keys.len()).then(||ec::keyframe::segment_velocity(&p.keys,i,k.time,spatial)),
                    "incomingDiscontinuity":i.checked_sub(1).is_some_and(|j|p.keys[j].out_interp==ec::keyframe::Interp::Hold && p.keys[j].value!=k.value),
                    "nativeKey":k,"inInterp":k.in_interp,"outInterp":k.out_interp,
                    "inEase":(0..ease_dims).map(|d|ec::keyframe::side_ease(&p.keys,i,d,spatial,false)).collect::<Vec<_>>(),
                    "outEase":(0..ease_dims).map(|d|ec::keyframe::side_ease(&p.keys,i,d,spatial,true)).collect::<Vec<_>>(),
                    "temporalContinuous":k.continuous,"temporalAuto":k.auto_bezier,
                    "spatialContinuous":k.spatial_continuous,"spatialAuto":k.spatial_auto,
                    "inSpatial":k.spatial_in,"outSpatial":k.spatial_out,"roving":k.roving
                })).collect::<Vec<_>>()
            }));
        });
        properties.sort_by_key(|p| !p["matchPath"].as_str().is_some_and(|path| path.starts_with("transform/")));
        let sw = &layer.switches;
        let visual = layer.source.is_av();
        let sampled = matches!(layer.source, ec::project::LayerSource::Footage { .. } | ec::project::LayerSource::Comp { .. });
        let collapse = matches!(layer.source, ec::project::LayerSource::Comp { .. });
        let quality = match sw.quality {
            ec::project::Quality::Best => "best",
            ec::project::Quality::Draft => "draft",
            ec::project::Quality::Wireframe => "wireframe",
        };
        let sampling = match sw.sampling {
            ec::project::Sampling::Bilinear => "bilinear",
            ec::project::Sampling::Bicubic => "bicubic",
        };
        let frame_blend = match sw.frame_blend {
            ec::project::FrameBlend::Off => "off",
            ec::project::FrameBlend::FrameMix => "frameMix",
            ec::project::FrameBlend::PixelMotion => "pixelMotion",
        };
        let matte = layer.track_matte.map(|m| {
            json!({"layer":m.layer.0,"kind":match m.kind {
                ec::project::MatteKind::Alpha => "alpha", ec::project::MatteKind::AlphaInverted => "alphaInverted",
                ec::project::MatteKind::Luma => "luma", ec::project::MatteKind::LumaInverted => "lumaInverted"
            }})
        });
        let state = json!({
            "index":index,"kind":layer.source.type_name(),"label":layer.label.name(),"canEdit":!sw.locked,
            "switches":{"video":sw.video,"audio":sw.audio,"solo":sw.solo,"locked":sw.locked,"shy":sw.shy,
                "collapse":sw.collapse,"quality":quality,"sampling":sampling,"effects":sw.effects,
                "frameBlend":frame_blend,"motionBlur":sw.motion_blur,"adjustment":sw.adjustment,
                "threeD":sw.three_d,"guide":sw.guide},
            "blendMode":layer.blend_mode.label(),"preserveTransparency":layer.preserve_transparency,
            "trackMatte":matte,"parent":layer.parent.map(|p| p.0)
        });
        let capabilities = json!({
            "video":visual,"audio":false,"solo":visual,"lock":true,"shy":true,"collapse":collapse,
            "quality":visual,"sampling":visual,"effects":visual,"frameBlend":sampled && comp.enable_frame_blending,
            "motionBlur":visual && comp.enable_motion_blur,"adjustment":visual,"threeD":visual || matches!(layer.source,ec::project::LayerSource::Null),
            "blendMode":visual,"preserveTransparency":visual,"trackMatte":visual,"parent":true,"label":true
        });
        layers.push(json!({"id":layer.id.0, "name":layer.name, "time":at.0, "locked":sw.locked, "in":layer.in_point.0, "out":layer.out_point.0,"rootIn":root_at(layer.in_point).0,"rootOut":root_at(layer.out_point).0,
            "start":layer.start_time.0,"stretch":layer.stretch,
            "projection":projection["layers"][layer.id.0.to_string()],
            "childComp":match layer.source {ec::project::LayerSource::Comp {item}=>Some(item.0),_=>None},
            "scene3d":crate::compose3d::layer::snapshot(layer),
            "code":crate::compose3d::code_layer::snapshot(comp, layer, ec::project::ItemId(comp_id), at),
            "textMetrics":layer.props.prop("text/sourceText").map(|p|p.value_at(at)).and_then(|v|v.as_text().map(crate::podcast_scene::text_metrics)),
            "perChar3d":layer.props.prop("text/perChar3d").is_some_and(|p|p.value.as_bool()),
            "markers":layer.markers.iter().enumerate().map(|(i,m)|json!({
                "index":i,"time":m.time.0,"compTime":root_at(layer.comp_time(m.time)).0,
                "duration":m.duration.0,"compDuration":(layer.comp_time(m.time + m.duration)-layer.comp_time(m.time)).0,
                "comment":m.comment,"label":m.label.name(),"chapter":m.chapter,"protected":m.protected
            })).collect::<Vec<_>>(),"properties":properties,"layerState":state,"capabilities":capabilities,
            "effects":layer.effects().map(|fx| fx.groups().map(|g| json!({"uid":g.uid,"name":g.name,"matchId":g.match_id,"enabled":g.enabled})).collect::<Vec<_>>()).unwrap_or_default()}));
    }
    Ok(
        json!({"comp":comp_id,"compPath":path,"rootSlope":chain.iter().map(|l|l.stretch/100.0).product::<f64>(),"time":time.0,"timeTicks":time.0,"frameTicks":comp.frame_duration().0,"camera":projection["camera"],"rootTime":root_time.0,
        "width":comp.width,"height":comp.height,"fps":comp.frame_rate.as_f64(),"duration":comp.duration.0,"workArea":[comp.work_area.0.0,comp.work_area.1.0],
        "renderSettings":{"shutterAngle":comp.shutter_angle,"shutterPhase":comp.shutter_phase,"samples":comp.motion_blur_samples,"adaptiveLimit":comp.motion_blur_adaptive_limit}, "layers":layers,
        "markers":comp.markers.iter().enumerate().map(|(i,m)|json!({
            "index":i,"time":m.time.0,"compTime":root_at(m.time).0,"duration":m.duration.0,"compDuration":(root_at(m.time+m.duration)-root_at(m.time)).0,
            "comment":m.comment,"label":m.label.name(),"chapter":m.chapter,"protected":m.protected
        })).collect::<Vec<_>>(), "revision":crate::podcast_scene::metadata(graphic)["revision"],
        "compSwitches":{"hideShy":comp.hide_shy,"motionBlur":comp.enable_motion_blur,"frameBlend":comp.enable_frame_blending,"draft3d":comp.draft_3d}}),
    )
}

fn add(s: &mut Session, p: &Value) -> Result<Value> {
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let settings = q.settings.clone();
    let (w, h, rate) = (settings.width, settings.height, settings.frame_rate);
    if w == 0 || h == 0 || w > 3840 || h > 3840 || w as u64 * h as u64 > 8_294_400 {
        return Err(bad("podcast.graphic.add", "supported canvas is up to 4K"));
    }
    let seconds = number(p, "duration", 8.0, 0.1, 120.0)?;
    let duration = rate.snap_nearest(Tick::from_seconds_f64(seconds));
    let time = crate::commands::time_p(s, p, "").unwrap_or_else(|| s.playhead());
    if time.0 < 0 || time.0.checked_add(duration.0).is_none() {
        return Err(bad("podcast.graphic.add", "invalid timeline position"));
    }
    let mut ec = ec::Session::new();
    let result = ec_run(
        &mut ec,
        "comp.new",
        json!({"name":"Podcast graphic","width":w,"height":h,"frameRate":rate.num as f64/rate.den.max(1) as f64,"duration":duration.seconds()}),
    )?;
    let comp = result["comp"].as_u64().or_else(|| ec.state.active_comp.map(|id| id.0)).ok_or_else(|| bad("podcast.graphic", "composition creation failed"))?;
    let mut layers = Vec::new();
    for (name, value, size, y) in
        [("Title", "Podcast title", w as f64 * 0.035, h as f64 * 0.78), ("Subtitle", "Episode or speaker", w as f64 * 0.021, h as f64 * 0.86)]
    {
        let layer = ec_run(
            &mut ec,
            "layer.newText",
            json!({"name":name,"text":value,"size":size,"position":[w as f64*0.08,y],"justify":"left","fill":"#FFFFFF","stroke":"#161616","applyStroke":true,"strokeWidth":2}),
        )?;
        layers.push(layer["layer"].as_u64().ok_or_else(|| bad("podcast.graphic", "text creation failed"))?);
    }
    let mut graphic = PodcastGraphic {
        project: "".into(),
        comp,
        title: layers.first().copied().ok_or_else(|| bad("podcast.graphic", "missing title"))?,
        subtitle: layers.get(1).copied().ok_or_else(|| bad("podcast.graphic", "missing subtitle"))?,
    };
    apply(&mut ec, &graphic, p)?;
    save(&mut graphic, &ec)?;
    let info = assembly_media::generators::GeneratorSource::new(Generator::TransparentVideo, w, h, rate, duration).info().clone();
    let clip = crate::graphics::place_video_clip(s, "Podcast graphic", &json!({"time":time.0}), "Add podcast graphic", vec![], move |project, _| {
        let item = project.add_item(
            "Podcast graphic",
            Label::Rose,
            ItemKind::Media(MediaClip {
                media: MediaRef::Generator(Generator::TransparentVideo),
                info,
                interpret: Default::default(),
                mark_in: None,
                mark_out: None,
                markers: vec![],
                offline: false,
                proxy: None,
                identity: None,
            }),
            None,
        );
        project.podcast_graphics.insert(item, graphic);
        (item, duration)
    })?;
    let item = selected(s).ok_or_else(|| bad("podcast.graphic", "new graphic was not selected"))?;
    Ok(json!({"item":item.0,"clip":clip.0}))
}

/// The reference motion graphics app "start from empty": a new native composition the size of the sequence at the playhead
/// (or `time`), optionally holding the layers that `commands` draw (one undo step). Returns the
/// placed `item`/`clip` and the last created `layer`.
pub(crate) fn new_empty(s: &mut Session, p: &Value) -> Result<Value> {
    const NEW: &str = "podcast.graphic.new";
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let (w, h, rate) = (q.settings.width, q.settings.height, q.settings.frame_rate);
    if w == 0 || h == 0 || w > 3840 || h > 3840 || w as u64 * h as u64 > 8_294_400 {
        return Err(bad(NEW, "supported canvas is up to 4K"));
    }
    let seconds = number(p, "duration", 5.0, 0.1, 120.0)?;
    let duration = rate.snap_nearest(Tick::from_seconds_f64(seconds));
    let time = crate::commands::time_p(s, p, "").unwrap_or_else(|| s.playhead());
    let mut ec = ec::Session::new();
    let fps = rate.num as f64 / rate.den.max(1) as f64;
    // Named `name`, else after its first text, else "Motion Graphic" (clip and composition).
    let name = p["name"].as_str().filter(|n| !n.trim().is_empty()).map(|n| n.chars().take(40).collect::<String>());
    let name = name
        .or_else(|| {
            p["commands"]
                .as_array()
                .into_iter()
                .flatten()
                .find_map(|c| c["params"]["text"].as_str().and_then(|t| t.lines().map(str::trim).find(|l| !l.is_empty())))
                .map(|t| t.chars().take(40).collect())
        })
        .unwrap_or_else(|| "Motion Graphic".to_string());
    let made = ec_run(&mut ec, "comp.new", json!({"name":name,"width":w,"height":h,"frameRate":fps,"duration":duration.seconds()}))?;
    let comp = made["comp"].as_u64().or_else(|| ec.state.active_comp.map(|id| id.0)).ok_or_else(|| bad(NEW, "composition creation failed"))?;
    let mut layer = None;
    for (i, c) in p["commands"].as_array().into_iter().flatten().take(16).enumerate() {
        let id = c["id"].as_str().unwrap_or("");
        // A property tweak may follow the creation (e.g. a polygon's side count).
        if i > 0 && id == "prop.set" {
            ec_run(&mut ec, id, c["params"].clone())?;
            continue;
        }
        if !matches!(id, "layer.newShape" | "layer.newText" | "layer.newSolid" | "shape.newPath") {
            return Err(bad(NEW, format!("`{id}` cannot start a graphic; use layer.newShape, layer.newText, layer.newSolid or shape.newPath")));
        }
        layer = ec_run(&mut ec, id, c["params"].clone())?["layer"].as_u64().or(layer);
    }
    let mut graphic = PodcastGraphic { project: "".into(), comp, title: 0, subtitle: 0 };
    save(&mut graphic, &ec)?;
    let mut out = crate::podcast_composition::place(s, graphic, &name, time)?;
    out["layer"] = json!(layer);
    Ok(out)
}

fn update(s: &mut Session, p: &Value) -> Result<Value> {
    let item = target(s, p)?;
    let mut graphic = s.project.podcast_graphics.get(&item).cloned().ok_or_else(|| bad("podcast.graphic", "missing graphic"))?;
    crate::podcast_scene::check_revision(&graphic, p)?;
    let mut ec = load(&graphic)?;
    apply(&mut ec, &graphic, p)?;
    save(&mut graphic, &ec)?;
    if s.project.podcast_graphics.get(&item) != Some(&graphic) {
        s.edit("Edit podcast graphic", |project, _| {
            project.podcast_graphics.insert(item, graphic);
            Ok(())
        })?;
    }
    describe(s, item)
}

pub fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: "podcast.graphic.add",
            label: "Add Podcast Graphic",
            menu: &["Graphics and Titles"],
            shortcut: None,
            params: "{title?, subtitle?, duration? seconds | until? seconds or \"marker:<ref>\", time? ticks | at? seconds or \"marker:<ref>\" (+ offset? s), size? px, color? #RRGGBB, x? %, y? %, fade? seconds}",
            enabled: has_seq,
            run: add,
            journal: true,
        },
        CommandSpec {
            id: "podcast.graphic.new",
            label: "New Motion Graphic",
            menu: &[],
            shortcut: None,
            params: "{time? ticks | at? seconds or \"marker:<ref>\" (+ offset? s), duration? seconds (5) | until? seconds or \"marker:<ref>\", name?, commands?:[{id: layer.newShape|layer.newText|layer.newSolid|shape.newPath (then prop.set), params}]} native composition named `name`, else after its first text, else Motion Graphic, at the playhead; returns item, clip, layer",
            enabled: has_seq,
            run: new_empty,
            journal: true,
        },
        CommandSpec {
            id: convert::ID,
            label: "Convert to Motion Graphic",
            // runs by itself when a project opens; no menu entry
            menu: &[],
            shortcut: None,
            params: "{clip? (default: the selected legacy graphic, else the one under the playhead)} replaces a legacy graphic clip in place with a native composition (one undo step); returns item, layers, unmapped (what has no native equivalent), message",
            enabled: convert::has_premiere_graphic,
            run: convert::run,
            journal: true,
        },
        CommandSpec {
            id: "podcast.graphic.update",
            label: "Edit Podcast Graphic",
            menu: &[],
            shortcut: None,
            params: "{item? selected item, title?, subtitle?, size? px, color? #RRGGBB, x? %, y? %, fade? seconds}",
            enabled: has_seq,
            run: update,
            journal: true,
        },
        CommandSpec {
            id: "podcast.graphic.motionProperties",
            label: "Inspect Graphic Motion Properties",
            menu: &[],
            shortcut: None,
            params: "{item? selected item, timeTicks? source ticks (default 0)}",
            enabled: always,
            run: |s, p| {
                let time = match p.get("timeTicks") {
                    Some(value) => Tick(value.as_i64().ok_or_else(|| bad("podcast.graphic.motionProperties", "timeTicks must be integer source ticks"))?),
                    None => Tick::ZERO,
                };
                let path: Vec<u64> = match p.get("compPath") {
                    None => Vec::new(),
                    Some(v) => serde_json::from_value(v.clone()).map_err(|e| bad("podcast.graphic.motionProperties", e.to_string()))?,
                };
                motion_properties_at_path(s, target(s, p)?, time, &path)
            },
            journal: false,
        },
        CommandSpec {
            id: "podcast.graphic.inspect",
            label: "Inspect Podcast Graphic",
            menu: &[],
            shortcut: None,
            params: "{item? selected item, compact? true = small agent read: comps (this one and its nested ones) with layers by id, name, kind, in/out, parent, text, transform, animated `anim` [{path, name, keys:[[layer s, value]], ease}], effects with changed params, scene3d; no serialized composition, compPath? root-to-child layer ids, layer? (id or name) one layer with every property `props` [[path, name, value]]}",
            enabled: always,
            run: |s, p| match crate::commands::compact_p("podcast.graphic.inspect", p)? {
                true => describe_compact(s, target(s, p)?, p),
                false => describe(s, target(s, p)?),
            },
            journal: false,
        },
    ]
}

/// A motion graphic's frame at source time `t` seen from an orthographic 3D view (`top`, `front`, `left`, `right`,
/// `back`, `bottom`; the reference motion graphics app' 3D views), fitted into `fit`, as RGBA over black, with each 3D layer's
/// outline (blue) and the active camera (yellow: its eye and where it looks) drawn on top. Read-only.
/// Footage layers (pictures, videos) and 3D Scene layers draw their pixels, as in the Program monitor.
/// `cam` places a view the user moved (the app keeps it per view, `view_move`); None = the view's default.
pub fn view_frame(s: &Session, item: ItemId, t: Tick, view: &str, cam: Option<ViewCamera>, fit: (u32, u32)) -> Result<(u32, u32, Vec<u8>)> {
    const VIEW: &str = "assistant.frameGrab";
    let (mut ec, comp, (w, h)) = view_session(s, item, view, cam)?;
    ec.footage = Arc::new(crate::podcast_composition::Footage::new(&ec.project, &s.media, s.services.as_ref())?);
    let scale = (fit.0 as f64 / w.max(1) as f64).min(fit.1 as f64 / h.max(1) as f64).clamp(1.0 / 64.0, 1.0);
    let view_cam = ec.view_camera(comp).ok_or_else(|| bad(VIEW, "no 3D view camera"))?;
    let at = ec::time::Tick(t.0);
    let image = ec.render(comp, at, ec::render::RenderOpts { scale, view: Some(view_cam), ..Default::default() });
    let (iw, ih) = (image.width, image.height);
    let mut px = image.to_rgba8();
    for p in px.chunks_exact_mut(4) {
        let a = u32::from(p[3]);
        for c in p.iter_mut().take(3) {
            *c = (u32::from(*c) * a / 255) as u8;
        }
        p[3] = 255;
    }
    // As in the reference motion graphics app' 3D views: every 3D layer's outline (edge-on cards are invisible otherwise) and the
    // active camera (a box at its eye, a line to where it looks).
    let c = ec.project.comp(comp).ok_or_else(|| bad(VIEW, "missing composition"))?;
    let ctx = ec::render::EvalCtx::new(&ec.project, comp, c, at);
    let mut line = |a: [f64; 2], b: [f64; 2], rgb: [u8; 3]| draw_line(&mut px, (iw, ih), [a[0] * scale, a[1] * scale], [b[0] * scale, b[1] * scale], rgb);
    for layer in c.layers.iter().filter(|l| l.switches.three_d && l.has_video() && l.is_active_at(at)) {
        let Some(b) = ec::render::content_bounds(&ctx, layer) else { continue };
        let m = ec::render::three_d::layer_to_view(&ctx, layer, &view_cam).0;
        let to = |x: f64, y: f64| {
            let w = m[2][0] * x + m[2][1] * y + m[2][2];
            if w.abs() < 1e-9 { [f64::NAN; 2] } else { [(m[0][0] * x + m[0][1] * y + m[0][2]) / w, (m[1][0] * x + m[1][1] * y + m[1][2]) / w] }
        };
        let q = [to(b[0], b[1]), to(b[2], b[1]), to(b[2], b[3]), to(b[0], b[3])];
        for i in 0..4 {
            line(q[i], q[(i + 1) % 4], [80, 200, 255]);
        }
    }
    let cam = ec::render::three_d::active_camera(&ctx);
    let look = cam.eye + cam.forward() * cam.zoom.clamp(1.0, 1.0e6);
    let project = |p: [f64; 3]| ec::render::three_d::project_point(&ctx, &view_cam, p);
    if let (Some(e), Some(l)) = (project([cam.eye.x, cam.eye.y, cam.eye.z]), project([look.x, look.y, look.z])) {
        line(e, l, [255, 210, 60]);
        let r = 12.0 / scale.max(1e-3);
        for (a, b) in [([-r, -r], [r, -r]), ([r, -r], [r, r]), ([r, r], [-r, r]), ([-r, r], [-r, -r])] {
            line([e[0] + a[0], e[1] + a[1]], [e[0] + b[0], e[1] + b[1]], [255, 210, 60]);
        }
    }
    Ok((iw, ih, px))
}

/// Where a non-camera 3D view looks from (comp px), as `view.set3DViewCamera` takes it. Views live in the app, not
/// the project (the reference motion graphics app keeps them per viewer), so moving one is not an edit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewCamera {
    pub eye: [f64; 3],
    pub poi: [f64; 3],
    pub zoom: f64,
}

/// Whether a motion graphic has 3D layers (so it has 3D views and camera tools). False for anything else.
pub fn has_3d_layers(s: &Session, item: ItemId) -> bool {
    s.project
        .podcast_graphics
        .get(&item)
        .and_then(|g| load(g).ok().and_then(|ec| ec.project.comp(ec::project::ItemId(g.comp)).map(|c| c.has_3d())))
        .unwrap_or(false)
}

/// The graphic loaded with its 3D view `view` switched on (and placed at `cam`).
fn view_session(s: &Session, item: ItemId, view: &str, cam: Option<ViewCamera>) -> Result<(ec::Session, ec::project::ItemId, (u32, u32))> {
    const VIEW: &str = "3D view";
    let graphic = s.project.podcast_graphics.get(&item).ok_or_else(|| bad(VIEW, "item is not a podcast graphic"))?;
    let mut ec = load(graphic)?;
    let comp = ec::project::ItemId(graphic.comp);
    let size = ec
        .project
        .comp(comp)
        .filter(|c| c.has_3d())
        .map(|c| (c.width, c.height))
        .ok_or_else(|| bad(VIEW, "This motion graphic has no 3D layers: a 3D view shows layers with the 3D switch on (layer.setSwitch threeD)"))?;
    ec.execute(&format!("view.3d.{view}"), json!({"comp": comp.0})).map_err(|e| bad(VIEW, e.to_string()))?;
    if let Some(c) = cam {
        ec.execute("view.set3DViewCamera", json!({"comp": comp.0, "view": view, "eye": c.eye, "poi": c.poi, "zoom": c.zoom}))
            .map_err(|e| bad(VIEW, e.to_string()))?;
    }
    Ok((ec, comp, size))
}

/// The reference motion graphics app' camera tools on a non-camera 3D view (`tool` orbit|pan|dolly with `camera.<tool>` params): moves
/// the view, not the project, and returns where it now looks from. Read-only. The Active Camera view moves the camera
/// layer instead (`podcast.graphic.command` camera.orbit|pan|dolly).
pub fn view_move(s: &Session, item: ItemId, view: &str, cam: Option<ViewCamera>, tool: &str, params: Value) -> Result<ViewCamera> {
    const VIEW: &str = "3D view";
    if !matches!(tool, "orbit" | "pan" | "dolly") {
        return Err(bad(VIEW, "camera tool is orbit, pan or dolly"));
    }
    if view == "activeCamera" {
        return Err(bad(VIEW, "the Active Camera view moves the camera layer (podcast.graphic.command camera.orbit|pan|dolly)"));
    }
    let (mut ec, comp, _) = view_session(s, item, view, cam)?;
    let mut p = params;
    p["comp"] = json!(comp.0);
    let r = ec.execute(&format!("camera.{tool}"), p).map_err(|e| bad(VIEW, e.to_string()))?;
    let v3 = |k: &str| -> Option<[f64; 3]> { serde_json::from_value(r[k].clone()).ok() };
    match (v3("eye"), v3("poi"), r["zoom"].as_f64()) {
        (Some(eye), Some(poi), Some(zoom)) => Ok(ViewCamera { eye, poi, zoom }),
        _ => Err(bad(VIEW, format!("unexpected view camera {r}"))),
    }
}

/// A 1 px line into an RGBA buffer (clipped; non-finite ends draw nothing).
fn draw_line(px: &mut [u8], (w, h): (u32, u32), a: [f64; 2], b: [f64; 2], rgb: [u8; 3]) {
    if !(a.iter().chain(&b).all(|v| v.is_finite())) {
        return;
    }
    let steps = (b[0] - a[0]).abs().max((b[1] - a[1]).abs()).ceil().clamp(1.0, 8192.0) as usize;
    for i in 0..=steps {
        let f = i as f64 / steps as f64;
        let (x, y) = ((a[0] + (b[0] - a[0]) * f).round(), (a[1] + (b[1] - a[1]) * f).round());
        if x >= 0.0 && y >= 0.0 && x < f64::from(w) && y < f64::from(h) {
            let at = (y as usize * w as usize + x as usize) * 4;
            if let Some(p) = px.get_mut(at..at + 3) {
                p.copy_from_slice(&rgb);
            }
        }
    }
}

pub struct GraphicSource {
    info: MediaInfo,
    project: Arc<ec::project::Project>,
    comp: ec::project::ItemId,
    footage: crate::podcast_composition::Footage,
    cache: Arc<ec::render::LayerCache>,
}

impl GraphicSource {
    pub fn new(graphic: &PodcastGraphic, info: MediaInfo, pool: &crate::media_pool::MediaPool, services: &dyn crate::Services) -> Result<Self> {
        let ec = load(graphic)?;
        let footage = crate::podcast_composition::Footage::new(&ec.project, pool, services)?;
        gpu::warm_up();
        Ok(Self { info, project: ec.project, comp: ec::project::ItemId(graphic.comp), footage, cache: pool.graphic_cache.clone() })
    }
}

/// Threads of the pool graphic frames render on when asked from outside rayon: the cores, 2 to 4.
/// ponytail: fixed cap from the P1 sweep (scrub latency is flat from 2 to 8 threads, CPU grows
/// with each); make it per-machine if a slower Mac measures differently.
fn graphics_pool_threads() -> usize {
    std::thread::available_parallelism().map_or(2, |n| n.get()).clamp(2, 4)
}

/// Run `f` (a graphic frame render) on a small shared pool when the caller is not a rayon thread.
///
/// The Program monitor's frame workers are plain threads, several rendering at once. Their
/// renders' many small per-layer `par_iter`s used to land on the global pool (one thread per
/// core), where most of the CPU went to threads spinning for work: a 48-layer graphic cost ~260 ms
/// of CPU per frame and scrubbed no faster than on one thread. On this pool the same frames cost
/// a fifth of that and scrub about twice as fast (docs/performance.md, "P1"). Callers already inside rayon (the
/// exporter's parallel frame batches) keep running inline. The pixels are the same either way.
pub(crate) fn on_graphics_pool<R: Send>(f: impl FnOnce() -> R + Send) -> R {
    static POOL: std::sync::OnceLock<Option<rayon::ThreadPool>> = std::sync::OnceLock::new();
    let pool = POOL
        .get_or_init(|| rayon::ThreadPoolBuilder::new().num_threads(graphics_pool_threads()).thread_name(|i| format!("assembly-graphics-{i}")).build().ok());
    match pool {
        Some(pool) if rayon::current_thread_index().is_none() => pool.install(f),
        _ => f(),
    }
}

impl GraphicSource {
    /// A frame of the graphic, composited on appa-motion's GPU compositor when `use_gpu` is set and
    /// a device is available ([`gpu`]), on the CPU reference otherwise. The renderer is a few
    /// references; what persists across frames is this source (one per graphic snapshot, kept
    /// by the media pool), its footage and the pool's layer cache, and the GPU's uploads.
    pub(crate) fn frame(&self, request: FrameRequest, use_gpu: bool) -> assembly_media::Result<Arc<VideoFrame>> {
        if !request.scale.is_finite() {
            return Err(assembly_media::MediaError::Decode("invalid graphic scale".into()));
        }
        let mut renderer = ec::render::Renderer::new(
            &self.project,
            &self.footage,
            ec::render::RenderOpts { scale: request.scale.clamp(1.0 / 64.0, 1.0) as f64, ..Default::default() },
        );
        renderer.expr = Some(EXPR);
        renderer.cache = Some(&self.cache);
        let (width, height, rgba) = on_graphics_pool(|| gpu::rgba8(&mut renderer, self.comp, ec::time::Tick(request.time.0), use_gpu));
        Ok(Arc::new(VideoFrame::rgba8(width, height, rgba).with_pts(request.time)))
    }
}

impl MediaSource for GraphicSource {
    fn info(&self) -> &MediaInfo {
        &self.info
    }
    fn video_frame(&self, request: FrameRequest) -> assembly_media::Result<Arc<VideoFrame>> {
        // exports with GPU rendering Off (the default) keep graphics on the CPU reference
        self.frame(request, !assembly_media::cancel::cpu_rendering_required())
    }
    fn audio(&self, _start: i64, _frames: usize, _sample_rate: u32) -> assembly_media::Result<AudioBuffer> {
        Err(assembly_media::MediaError::NoStream("audio"))
    }
}

#[cfg(test)]
mod graphics_pool_tests {
    use super::*;

    /// Preview frame workers (plain threads) render on the small pool; rayon callers (export
    /// batches) stay on their own pool.
    #[test]
    fn plain_threads_render_on_the_bounded_pool_and_rayon_threads_inline() {
        let n = graphics_pool_threads();
        assert!((2..=4).contains(&n));
        let (threads, on_pool) =
            std::thread::spawn(|| on_graphics_pool(|| (rayon::current_num_threads(), rayon::current_thread_index().is_some()))).join().unwrap();
        assert_eq!((threads, on_pool), (n, true));
        let outer = rayon::ThreadPoolBuilder::new().num_threads(n + 3).build().unwrap();
        assert_eq!(outer.install(|| on_graphics_pool(rayon::current_num_threads)), n + 3);
    }

    /// The pool does not change pixels: the same frame from a plain thread (the pool), from a
    /// 1-thread rayon pool and from a 16-thread one (inline) is byte-identical.
    #[test]
    fn graphic_frames_are_the_same_on_any_pool() {
        let mut s = Session::default();
        s.execute("file.newSequence", json!({"width":640,"height":360,"fps":30})).unwrap();
        let spec = json!({"root": "R", "comps": {"R": {"size": [640, 360], "fps": 30, "duration": 2, "layers": [
            {"name": "T", "text": {"text": "Same pixels", "size": 40, "fill": "#ffffff"}, "position": {"keys": [[0, [100, 100]], [1, [300, 200], "ease"]]}},
            {"name": "S", "shape": [{"ellipse": {"size": [120, 80]}}, {"fill": {"color": "#e04020"}}, {"stroke": {"color": "#ffffff", "width": 3}}],
             "position": [320, 180], "rotation": {"keys": [[0, 0], [2, 90]]}, "effects": [{"Gaussian Blur": {"blurriness": 6}}, {"Glow": {}}]},
            {"name": "Bg", "solid": {"color": "#202030", "size": [640, 360]}}
        ]}}});
        let item = ItemId(s.execute("podcast.graphic.fromSpec", json!({"spec": spec, "time": 0})).unwrap()["item"].as_u64().unwrap());
        let source = s.source(item).unwrap();
        let t = Tick::from_seconds_f64(0.7);
        let frame = |source: &assembly_media::SharedSource| {
            s.media.graphic_cache.clear();
            source.video_frame(FrameRequest::full(t)).unwrap().to_rgba8()
        };
        let plain = std::thread::scope(|sc| sc.spawn(|| frame(&source)).join().unwrap());
        for threads in [1, 16] {
            let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().unwrap();
            assert!(pool.install(|| frame(&source)) == plain, "{threads} threads");
        }
    }
}
