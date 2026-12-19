//! Read-only queries for agents (not journaled).

use assembly_motion_project::{GroupKind, ItemId, ItemKind, Layer, LayerId, LayerSource, Node, ParamUi, Project, PropGroup, Property, Value as V};
use serde_json::{Value, json};

use super::{CommandSpec, b_p, comp_id, layer_p, str_p};
use crate::{EngineError, Result, Session, query};

fn list(s: &mut Session, p: &Value) -> Result<Value> {
    let filter = str_p(p, "filter").map(str::to_ascii_lowercase);
    let only = b_p(p, "enabledOnly").unwrap_or(false);
    let schemas = b_p(p, "schemas").unwrap_or(false);
    let v: Vec<Value> = super::command_specs()
        .iter()
        .filter(|c| filter.as_ref().is_none_or(|f| c.id.to_ascii_lowercase().contains(f) || c.label.to_ascii_lowercase().contains(f)))
        .filter_map(|c| {
            let en = (c.enabled)(s);
            if only && en.is_err() {
                return None;
            }
            let mut o =
                json!({"id": c.id, "label": c.label, "menu": c.menu, "shortcut": c.shortcut, "params": c.params, "enabled": en.is_ok(), "why": en.err()});
            if schemas {
                o["schema"] = super::params_schema(c);
            }
            Some(o)
        })
        .collect();
    Ok(json!(v))
}

fn summary(s: &mut Session, _: &Value) -> Result<Value> {
    let items: Vec<Value> = s
        .project
        .items
        .values()
        .map(|i| {
            let mut o = json!({"id": i.id.0, "name": i.name, "type": i.type_name(), "label": i.label.name(), "parent": i.parent.map(|p| p.0)});
            if let Some((w, h)) = i.dimensions() {
                o["size"] = json!([w, h]);
            }
            if let Some(d) = i.duration() {
                o["duration"] = json!(d.seconds());
            }
            if let ItemKind::Comp(c) = &i.kind {
                o["layers"] = json!(c.layers.len());
                o["frameRate"] = json!(c.frame_rate.as_f64());
            }
            o
        })
        .collect();
    Ok(json!({
        "path": s.path,
        "dirty": s.is_dirty(),
        "bitDepth": s.project.settings.bit_depth.label(),
        "renderer": super::file::backend_status(s),
        "items": items,
        "activeComp": s.state.active_comp.map(|c| c.0),
        "time": s.time().seconds(),
        "selectedLayers": s.state.selected_layers.iter().map(|l| l.0).collect::<Vec<_>>(),
        "undo": s.history.undo.iter().map(|u| u.0.clone()).collect::<Vec<_>>(),
    }))
}

fn layer_json(l: &Layer, idx: usize) -> Value {
    json!({
        "id": l.id.0, "index": idx, "name": l.name, "type": l.source.type_name(), "label": l.label.name(),
        "in": l.in_point.seconds(), "out": l.out_point.seconds(), "start": l.start_time.seconds(), "stretch": l.stretch,
        "blendMode": l.blend_mode.label(), "parent": l.parent.map(|p| p.0),
        "trackMatte": l.track_matte.map(|m| json!({"layer": m.layer.0, "kind": m.kind.label()})),
        "switches": serde_json::to_value(&l.switches).unwrap_or_default(),
    })
}

fn comp_info(s: &mut Session, p: &Value) -> Result<Value> {
    let cid = comp_id(s, p)?;
    let c = s.project.comp(cid).ok_or(EngineError::NoComp)?;
    let name = s.project.item(cid).map(|i| i.name.clone()).unwrap_or_default();
    Ok(json!({
        "id": cid.0, "name": name, "width": c.width, "height": c.height, "frameRate": c.frame_rate.as_f64(), "duration": c.duration.seconds(),
        "workArea": [c.work_area.0.seconds(), c.work_area.1.seconds()], "background": c.background,
        "preserveFrameRate": c.preserve_frame_rate, "preserveResolution": c.preserve_resolution,
        "layers": c.layers.iter().enumerate().map(|(i, l)| layer_json(l, i + 1)).collect::<Vec<_>>(),
    }))
}

/// The path segment that addresses child `i` of `g` (see `assembly_motion_project::parse_path`): the match
/// id (with `#n` when it is not the first sibling matching it), or `#index` when the match id is not
/// path-safe (effects and other ids containing `.`).
fn segment(g: &PropGroup, i: usize) -> String {
    let c = &g.children[i];
    let m = c.match_id();
    if m.is_empty() || m.contains(['/', '.', '#', '@']) || m.parse::<u64>().is_ok() {
        return format!("#{}", i + 1);
    }
    let n = g.children[..i].iter().filter(|x| x.match_id() == m || x.name().eq_ignore_ascii_case(m)).count() + 1;
    if n == 1 { m.to_string() } else { format!("{m}#{n}") }
}

fn group_json(g: &PropGroup, path: &str, l: &Layer, t: assembly_motion_time::Tick, depth: usize, max_depth: usize) -> Value {
    let children: Vec<Value> = if depth >= max_depth {
        vec![]
    } else {
        g.children
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let seg = segment(g, i);
                let cpath = if path.is_empty() { seg } else { format!("{path}/{seg}") };
                match c {
                    Node::Prop(p) => {
                        let mut o = json!({"path": cpath, "uid": p.uid, "match": p.match_id, "name": p.name, "type": p.value.kind_name(), "value": p.value_at(l.layer_time(t)).to_json()});
                        if !p.keys.is_empty() {
                            o["keys"] = json!(
                                p.keys
                                    .iter()
                                    .map(|k| json!({"time": k.time.seconds(), "value": k.value.to_json(), "in": k.in_interp.label(), "out": k.out_interp.label()}))
                                    .collect::<Vec<_>>()
                            );
                        }
                        if let Some(e) = &p.expr {
                            o["expression"] = json!(e.text);
                        }
                        o
                    }
                    Node::Group(g) => group_json(g, &cpath, l, t, depth + 1, max_depth),
                }
            })
            .collect()
    };
    let mut o = json!({"path": path, "uid": g.uid, "match": g.match_id, "name": g.name, "enabled": g.enabled, "children": children});
    if depth >= max_depth && !g.children.is_empty() {
        // Not expanded at this `depth`: ask again with a larger one (or for this group's layer).
        o["truncated"] = json!(true);
    }
    match &g.kind {
        GroupKind::Mask { mode, inverted, .. } => {
            o["mask"] = json!({"mode": mode.label(), "inverted": inverted});
        }
        GroupKind::Effect { effect } => {
            o["effect"] = json!(effect);
        }
        _ => {}
    }
    o
}

fn layer_tree(s: &mut Session, p: &Value) -> Result<Value> {
    let (cid, lid) = layer_p(s, p, "layer.tree")?;
    let c = s.project.comp(cid).ok_or(EngineError::NoComp)?;
    let idx = c.index_of(lid).unwrap_or(0);
    let l = c.layer(lid).ok_or(EngineError::NoComp)?;
    let depth = p.get("depth").and_then(Value::as_u64).unwrap_or(16) as usize;
    let t = p.get("time").and_then(Value::as_f64).map(assembly_motion_time::Tick::from_seconds_f64).unwrap_or_else(|| s.time());
    let mut o = layer_json(l, idx);
    o["time"] = json!(t.seconds());
    o["properties"] = group_json(&l.props, "", l, t, 0, depth);
    Ok(o)
}

/// Numbers to 3 decimals: agents read values, not float noise.
fn rounded(v: Value) -> Value {
    match v {
        Value::Number(n) if n.is_f64() => n.as_f64().map_or(Value::Null, |f| json!((f * 1000.0).round() / 1000.0)),
        Value::Array(a) => Value::Array(a.into_iter().map(rounded).collect()),
        Value::Object(o) => Value::Object(o.into_iter().map(|(k, v)| (k, rounded(v))).collect()),
        v => v,
    }
}

fn secs(t: assembly_motion_time::Tick) -> Value {
    rounded(json!(t.seconds()))
}

/// Every property below `g` with its path-safe path (the `path` of `layer.tree`).
fn walk_paths<'a>(g: &'a PropGroup, path: &str, f: &mut dyn FnMut(&str, &'a Property)) {
    for (i, c) in g.children.iter().enumerate() {
        let seg = segment(g, i);
        let p = if path.is_empty() { seg } else { format!("{path}/{seg}") };
        match c {
            Node::Prop(pr) => f(&p, pr),
            Node::Group(sub) => walk_paths(sub, &p, f),
        }
    }
}

/// Keys as `[time (layer s), value]` pairs, plus `ease` when every key uses one interpolation.
fn animation(path: &str, p: &Property) -> Value {
    let mut o = json!({"path": path, "name": p.name});
    if !p.keys.is_empty() {
        o["keys"] = rounded(json!(p.keys.iter().map(|k| json!([k.time.seconds(), k.value.to_json()])).collect::<Vec<_>>()));
        let first = (p.keys[0].in_interp, p.keys[0].out_interp);
        if p.keys.iter().all(|k| (k.in_interp, k.out_interp) == first) {
            o["ease"] = json!(first.1.label());
        } else {
            o["ease"] = json!(p.keys.iter().map(|k| k.out_interp.label()).collect::<Vec<_>>());
        }
    }
    if let Some(e) = &p.expr {
        o["expr"] = json!(e.text);
        if !e.enabled {
            o["exprOff"] = json!(true);
        }
    }
    o
}

/// Transform values worth reading when they are not animated (anchor, point of interest and
/// position always, the rest when set).
const TRANSFORM: &[(&str, Option<V>)] = &[
    ("anchor", None),
    ("poi", None),
    ("position", None),
    ("scale", Some(V::Vec3([100.0, 100.0, 100.0]))),
    ("rotation", Some(V::Scalar(0.0))),
    ("opacity", Some(V::Scalar(100.0))),
    ("orientation", Some(V::Vec3([0.0; 3]))),
    ("rotationX", Some(V::Scalar(0.0))),
    ("rotationY", Some(V::Scalar(0.0))),
];

/// One layer for `comp.outline`; `detail` adds every visible property's path and value.
fn outline_layer(project: &Project, comp: &assembly_motion_project::Comp, l: &Layer, detail: bool) -> Value {
    let mut o = json!({"id": l.id.0, "name": l.name, "kind": l.source.type_name(), "in": secs(l.in_point), "out": secs(l.out_point)});
    if l.start_time != assembly_motion_time::Tick::ZERO {
        o["start"] = secs(l.start_time);
    }
    if (l.stretch - 100.0).abs() > 1e-9 {
        o["stretch"] = json!(l.stretch);
    }
    if let Some(p) = l.parent {
        o["parent"] = json!(p.0);
    }
    if let LayerSource::Comp { item } = l.source {
        o["comp"] = json!(item.0);
    }
    if l.switches.three_d {
        o["3d"] = json!(true);
    }
    if l.source.is_av() && !l.switches.video {
        o["hidden"] = json!(true);
    }
    if l.switches.locked {
        o["locked"] = json!(true);
    }
    if l.blend_mode != assembly_motion_color::BlendMode::Normal {
        o["blend"] = json!(l.blend_mode.label());
    }
    if let Some(m) = l.track_matte {
        o["matte"] = json!({"layer": m.layer.0, "kind": m.kind.label()});
    }
    if let Some(doc) = l.props.prop("text/sourceText").and_then(|p| p.value.as_text()) {
        o["text"] = json!(doc.text);
        o["fontSize"] = rounded(json!(doc.size));
    }
    for (m, default) in TRANSFORM {
        if let Some(p) = l.transform().and_then(|t| t.get(m))
            && p.keys.is_empty()
            && default.as_ref() != Some(&p.value)
            && (!p.three_d_only || l.is_3d())
        {
            o[*m] = rounded(p.value.to_json());
        }
    }
    let mut anim = vec![];
    let mut props = vec![];
    walk_paths(&l.props, "", &mut |path, p| {
        if !p.keys.is_empty() || p.expr.is_some() {
            anim.push(animation(path, p));
        } else if detail && !matches!(p.ui, ParamUi::Hidden) {
            props.push(json!([path, p.name, rounded(p.value.to_json())]));
        }
    });
    if !anim.is_empty() {
        o["anim"] = json!(anim);
    }
    let (w, h) = assembly_motion_render::source_size(project, l);
    let size = if w == 0 { [comp.width as f64, comp.height as f64] } else { [w as f64, h as f64] };
    let effects: Vec<Value> = l
        .effects()
        .into_iter()
        .flat_map(|fx| fx.children.iter().enumerate().map(move |(i, c)| (fx, i, c)))
        .filter_map(|(fx, i, c)| {
            let g = c.as_group()?;
            let mut e = json!({"name": g.name, "path": format!("effects/{}", segment(fx, i))});
            if !g.enabled {
                e["off"] = json!(true);
            }
            if let GroupKind::Effect { effect } = &g.kind
                && let Some(spec) = assembly_motion_effects::find(effect)
            {
                // Static parameters that differ from the effect's defaults (animated ones are in `anim`).
                let set: serde_json::Map<String, Value> = spec
                    .params
                    .iter()
                    .filter(|ps| !matches!(ps.ui, ParamUi::Hidden))
                    .filter_map(|ps| {
                        let p = g.prop(ps.id)?;
                        (p.keys.is_empty() && p.value != assembly_motion_effects::default_value(ps, size))
                            .then(|| (ps.id.to_string(), rounded(p.value.to_json())))
                    })
                    .collect();
                if !set.is_empty() {
                    e["set"] = json!(set);
                }
            }
            Some(e)
        })
        .collect();
    if !effects.is_empty() {
        o["effects"] = json!(effects);
    }
    if detail {
        o["props"] = json!(props);
    }
    o
}

/// A composition and every composition nested in it (once each), compactly: per layer its id,
/// name, kind, in/out (comp s), parent, precomp, switches that are on, text, transform values,
/// animated properties by path-safe path and name with `[time, value]` keys, effects by name with
/// the parameters that differ from their defaults. `detail` = one layer of `root`, with every
/// property. None when `root` is not a composition.
pub fn outline(project: &Project, root: ItemId, detail: Option<LayerId>) -> Option<Value> {
    let mut comps = vec![];
    let mut queue = std::collections::VecDeque::from([root]);
    let mut seen = std::collections::HashSet::new();
    while let Some(id) = queue.pop_front() {
        let Some(c) = project.comp(id).filter(|_| seen.insert(id)) else { continue };
        let layers: Vec<Value> = c
            .layers
            .iter()
            .filter(|l| detail.is_none_or(|d| d == l.id))
            .map(|l| {
                if let LayerSource::Comp { item } = l.source
                    && detail.is_none()
                {
                    queue.push_back(item);
                }
                outline_layer(project, c, l, detail.is_some())
            })
            .collect();
        let name = project.item(id).map(|i| i.name.as_str()).unwrap_or_default();
        comps.push(json!({"id": id.0, "name": name, "size": [c.width, c.height], "duration": secs(c.duration), "fps": rounded(json!(c.frame_rate.as_f64())), "layers": layers}));
    }
    (!comps.is_empty()).then(|| json!({"comps": comps}))
}

fn comp_outline(s: &mut Session, p: &Value) -> Result<Value> {
    let cid = comp_id(s, p)?;
    let layer = match p.get("layer") {
        Some(_) => Some(layer_p(s, p, "comp.outline")?.1),
        None => None,
    };
    outline(&s.project, cid, layer).ok_or(EngineError::NoComp)
}

/// One command in full, with the JSON Schema of its parameters.
fn describe(s: &mut Session, p: &Value) -> Result<Value> {
    let id = str_p(p, "command").or(str_p(p, "id")).ok_or_else(|| super::bad("command.describe", "missing `command`"))?;
    let c = super::find(id).ok_or_else(|| EngineError::UnknownCommand(id.to_string()))?;
    let en = (c.enabled)(s);
    Ok(json!({
        "id": c.id, "label": c.label, "menu": c.menu, "shortcut": c.shortcut, "params": c.params,
        "schema": super::params_schema(c), "undoable": c.journal, "enabled": en.is_ok(), "why": en.err(),
    }))
}

/// What this build can do: counts agents use to orient themselves.
fn capabilities(s: &mut Session, _: &Value) -> Result<Value> {
    let fx = assembly_motion_effects::registry();
    let formats: Vec<Value> = s.exporter.as_ref().map(|e| e.formats().iter().map(|f| json!(format!("{f:?}"))).collect()).unwrap_or_default();
    Ok(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "commands": super::command_specs().len(),
        "effects": {"total": fx.len(), "gpu": fx.iter().filter(|e| e.gpu).count(), "float": fx.iter().filter(|e| e.float).count()},
        "export": formats,
        "import": s.importer.is_some(),
        "expressions": s.expr.is_some(),
        "scripting": s.script.is_some(),
        "gpu": s.accel.is_some(),
    }))
}

fn state(s: &mut Session, _: &Value) -> Result<Value> {
    Ok(serde_json::to_value(&s.state).unwrap_or_default())
}

pub fn specs() -> Vec<CommandSpec> {
    vec![
        query!("command.list", "List Commands", "{filter?, enabledOnly?, schemas? (add each command's params JSON Schema)}", list),
        query!("command.describe", "Describe Command", "{command} → id, label, menu, shortcut, params doc, JSON `schema`, enabled", describe),
        query!("app.capabilities", "App Capabilities", "{} → version, command/effect counts, export formats", capabilities),
        query!("project.summary", "Project Summary", "{}", summary),
        query!("comp.info", "Composition Info", "{comp?}", comp_info),
        query!(
            "comp.outline",
            "Composition Outline",
            "{comp?, layer? (one layer with every property)} → comps (this one and its nested ones): layers with id, name, kind, in/out, parent, text, transform, animated `anim` [{path, name, keys:[[s, value]], ease}], effects with changed params; compact, for agents",
            comp_outline
        ),
        query!("layer.tree", "Layer Property Tree", "{layer?, comp?, depth?, time? (comp s)} → nodes with `path`", layer_tree),
        query!("editor.state", "Editor State", "{}", state),
        query!(
            "qc.motion",
            "Check Composition",
            "{comp?, times?: [comp s] (default: every frame for layout, 8 frames + markers for pixels), cues?: [{name, time: comp s}], safe?: \"title\"|\"short\" (title: 10% in from each edge; short: 9:16 app UI, top 14% bottom 25% right 14% left 6%, small non-text layers too; default short for a portrait comp), compact?: true (at most 20 findings, no fix hints), layout?: true (also `layout`: what is on screen at `times` or 3 spread moments, one line each: `@t: Name [x,y wxh] opacity% \"text\"; ...`, top first)} → findings: one line each, `layer @time: problem; fix` (judged where each layer settles: entrances, exits and crossfades are not findings; off-frame/cut off/outside the safe zone, text boxes too small (hidden lines), small or overlapping text, low contrast, never-visible layers, keys outside layer time, blank/near-black frames, missed cues)",
            crate::qc::run
        ),
    ]
}
