//! Layer menu.

use assembly_motion_color::{BlendMode, Label};
use assembly_motion_keyframe::{Justify, ShapePath, TextDoc, Value as KV};
use assembly_motion_project::build::{self, Ids};
use assembly_motion_project::{
    Comp, FrameBlend, GroupKind, ItemId, ItemKind, Layer, LayerId, LayerSource, MaskMode, MatteKind, Project, PropGroup, Quality, Solid, TrackMatte,
};
use assembly_motion_time::Tick;
use serde_json::{Value, json};

use super::{CommandSpec, b_p, bad, comp_id, f_p, has_comp, has_layers, layer_mut, layer_p, layers_p, merge_p, resolve_layer, str_p, unlocked};
use crate::{EngineError, Result, Session, cmd};

pub(crate) fn color_p(p: &Value, k: &str) -> Option<[f32; 3]> {
    match p.get(k)? {
        Value::String(s) => assembly_motion_color::Rgba::from_hex(s).map(|c| [c.r, c.g, c.b]),
        Value::Array(a) => {
            let g = |i: usize| a.get(i).and_then(Value::as_f64).unwrap_or(0.0) as f32;
            Some([g(0), g(1), g(2)])
        }
        _ => None,
    }
}

/// Insert a new layer above the selection (or at the top) and select it.
pub(crate) fn insert_layer(proj: &mut Project, st: &mut crate::EditorState, cid: ItemId, mut layer: Layer) -> Result<LayerId> {
    // Text and shape layers in Advanced 3D comps get Geometry Options (extrusion, bevels).
    if proj.comp(cid).is_some_and(|c| c.renderer == assembly_motion_project::Renderer::Advanced3D) {
        super::model3d::add_geometry_options(&mut proj.next_id, &mut layer);
    }
    let comp = proj.comp_mut(cid).ok_or(EngineError::NoComp)?;
    let at = st.selected_layers.first().and_then(|id| comp.layers.iter().position(|l| l.id == *id)).unwrap_or(0);
    let id = layer.id;
    comp.layers.insert(at, layer);
    st.selected_layers = vec![id];
    st.selected_props.clear();
    st.selected_keys.clear();
    Ok(id)
}

fn solids_folder(proj: &mut Project) -> ItemId {
    proj.folder_named("Solids").unwrap_or_else(|| proj.add_item("Solids", Label::Yellow, None, ItemKind::Folder))
}

fn new_solid_like(s: &mut Session, p: &Value, adjustment: bool) -> Result<Value> {
    let cid = comp_id(s, p)?;
    let comp = s.project.comp(cid).ok_or(EngineError::NoComp)?.clone();
    let color = color_p(p, "color").unwrap_or(if adjustment { [1.0, 1.0, 1.0] } else { [0.85, 0.2, 0.2] });
    let w = p.get("width").and_then(Value::as_u64).map(|v| v as u32).unwrap_or(comp.width);
    let h = p.get("height").and_then(Value::as_u64).map(|v| v as u32).unwrap_or(comp.height);
    let pixel_aspect = pixel_aspect_p(p)?.unwrap_or(comp.pixel_aspect);
    let default_name = if adjustment { next_name(&s.project, "Adjustment Layer") } else { "Solid 1".to_string() };
    let name = str_p(p, "name").map(str::to_string).unwrap_or(default_name);
    let id = s.edit(if adjustment { "New Adjustment Layer" } else { "New Solid" }, None, |proj, st| {
        let folder = solids_folder(proj);
        let sid = proj.add_item(&name, Label::Red, Some(folder), ItemKind::Solid(Solid { color, width: w, height: h, pixel_aspect }));
        let mut l = build::layer(proj, &comp, &name, LayerSource::Solid { item: sid }, (w, h), None);
        if adjustment {
            l.switches.adjustment = true;
            l.label = Label::Purple;
        }
        insert_layer(proj, st, cid, l)
    })?;
    Ok(json!({"layer": id.0}))
}

/// `pixelAspect` (a positive number), when given.
fn pixel_aspect_p(p: &Value) -> Result<Option<f64>> {
    match p.get("pixelAspect").and_then(Value::as_f64) {
        Some(v) if !(v.is_finite() && v > 0.0) => Err(bad("layer.settings", "`pixelAspect` must be a positive number")),
        v => Ok(v),
    }
}

fn new_solid(s: &mut Session, p: &Value) -> Result<Value> {
    new_solid_like(s, p, false)
}
fn new_adjustment(s: &mut Session, p: &Value) -> Result<Value> {
    new_solid_like(s, p, true)
}

/// Parameters of `layer.setText` / `layer.newText` that aren't text attributes.
const NOT_ATTRS: &[&str] = &["layer", "layers", "comp", "merge", "text", "range", "position", "edit"];

/// Apply `layer.setText` keys to `d`: `text` replaces characters `r` (or everything), then each
/// character / paragraph / document attribute applies to `r` (or everything).
fn apply_text_params(cmd: &str, p: &Value, d: &mut TextDoc, r: Option<std::ops::Range<usize>>) -> Result<()> {
    let mut r = r;
    if let Some(t) = str_p(p, "text") {
        match r.clone() {
            Some(rr) => {
                d.replace_range(rr.clone(), t, None);
                r = Some(rr.start..rr.start + t.chars().count());
            }
            None => d.set_text(t),
        }
    }
    let Some(obj) = p.as_object() else { return Ok(()) };
    for (k, v) in obj {
        if NOT_ATTRS.contains(&k.as_str()) {
            continue;
        }
        if !d.set_attr(k, v, r.clone()).map_err(|e| bad(cmd, e))? {
            return Err(bad(cmd, format!("unknown text attribute {k}")));
        }
    }
    Ok(())
}

fn text_range_p(p: &Value) -> Option<std::ops::Range<usize>> {
    let a = p.get("range")?.as_array()?;
    let g = |i: usize| a.get(i).and_then(Value::as_u64).map(|x| x as usize);
    let (x, y) = (g(0)?, g(1).or(g(0))?);
    Some(x.min(y)..x.max(y))
}

fn new_text(s: &mut Session, p: &Value) -> Result<Value> {
    let cid = comp_id(s, p)?;
    let comp = s.project.comp(cid).ok_or(EngineError::NoComp)?.clone();
    let mut doc = TextDoc { text: "Text".into(), justify: Justify::Center, ..Default::default() };
    // A paragraph box given in comp space: the layer sits at its centre.
    let bx = p.get("box").and_then(Value::as_array).map(|a| [0, 1, 2, 3].map(|i| a.get(i).and_then(Value::as_f64).unwrap_or(0.0)));
    let mut q = p.clone();
    if let Some(o) = q.as_object_mut() {
        o.remove("box");
        o.remove("name");
    }
    let layer_name = str_p(p, "name").map(str::to_string);
    apply_text_params("layer.newText", &q, &mut doc, None)?;
    let mut pos = p.get("position").and_then(|v| v.as_array()).map(|a| [a[0].as_f64().unwrap_or(0.0), a.get(1).and_then(Value::as_f64).unwrap_or(0.0)]);
    if let Some([x, y, w, h]) = bx {
        let (w, h) = (w.abs().max(1.0), h.abs().max(1.0));
        doc.box_size = Some([w, h]);
        doc.box_pos = [-w / 2.0, -h / 2.0];
        pos = Some([x + w / 2.0, y + h / 2.0]);
        if p.get("justify").is_none() {
            doc.set_attr("justify", &json!("left"), None).map_err(|e| bad("layer.newText", e))?;
        }
    }
    let edit = b_p(p, "edit").unwrap_or(false);
    let id = s.edit("New Text Layer", None, |proj, st| {
        let name: String = layer_name.clone().unwrap_or_else(|| doc.text.lines().next().unwrap_or("").chars().take(40).collect());
        let mut l = build::layer(proj, &comp, if name.is_empty() { "Text" } else { &name }, LayerSource::Text, (comp.width, comp.height), None);
        if let Some(pr) = l.props.prop_mut("text/sourceText") {
            pr.value = KV::Text(Box::new(doc.clone()));
        }
        if let Some(pos) = pos
            && let Some(pr) = l.props.prop_mut("transform/position")
        {
            pr.value = KV::Vec3([pos[0], pos[1], 0.0]);
        }
        let n = doc.char_len();
        let id = insert_layer(proj, st, cid, l)?;
        if edit {
            st.text_edit = Some(super::text_edit::TextEdit { layer: id, anchor: 0, caret: n, created: true, ..Default::default() });
        }
        Ok(id)
    })?;
    Ok(json!({"layer": id.0}))
}

/// Contents for a new shape (one group with path + fill + stroke).
fn shape_contents(ids: &mut Ids, kind: &str, size: [f64; 2], fill: Option<[f64; 4]>, stroke: Option<([f64; 4], f64)>) -> Option<PropGroup> {
    let (path, gname) = match kind {
        "rect" | "rectangle" => (build::shape_rect(ids, size, [0.0, 0.0], 0.0), "Rectangle 1"),
        "rounded" | "roundedRect" => (build::shape_rect(ids, size, [0.0, 0.0], size[0].min(size[1]) * 0.15), "Rectangle 1"),
        "ellipse" => (build::shape_ellipse(ids, size, [0.0, 0.0]), "Ellipse 1"),
        "star" => (build::shape_star(ids, true, 5.0, [0.0, 0.0], size[0] / 2.0, size[0] / 4.0), "Polystar 1"),
        "polygon" => (build::shape_star(ids, false, 6.0, [0.0, 0.0], size[0] / 2.0, 0.0), "Polystar 1"),
        _ => return None,
    };
    let mut items = vec![path];
    if let Some((c, w)) = stroke {
        items.push(build::shape_stroke(ids, c, w));
    }
    if let Some(c) = fill {
        items.push(build::shape_fill(ids, c));
    }
    Some(build::shape_group(ids, gname, items))
}

fn c4(c: Option<[f32; 3]>, d: [f64; 4]) -> [f64; 4] {
    c.map(|c| [c[0] as f64, c[1] as f64, c[2] as f64, 1.0]).unwrap_or(d)
}

fn new_shape(s: &mut Session, p: &Value) -> Result<Value> {
    let cid = comp_id(s, p)?;
    let comp = s.project.comp(cid).ok_or(EngineError::NoComp)?.clone();
    let kind = str_p(p, "kind").unwrap_or("none").to_string();
    let size = p
        .get("size")
        .and_then(Value::as_array)
        .map(|a| [a[0].as_f64().unwrap_or(200.0), a.get(1).and_then(Value::as_f64).unwrap_or(200.0)])
        .unwrap_or([300.0, 300.0]);
    // `fill: false`: outline only (a stroke and no Fill).
    let fill = (p.get("fill") != Some(&Value::Bool(false))).then(|| c4(color_p(p, "fill"), [0.25, 0.55, 1.0, 1.0]));
    let mut stroke =
        (f_p(p, "strokeWidth").unwrap_or(0.0) > 0.0).then(|| (c4(color_p(p, "stroke"), [1.0, 1.0, 1.0, 1.0]), f_p(p, "strokeWidth").unwrap_or(2.0)));
    // Outline only with a `stroke` colour but no width: a 2 px stroke; with neither it would be invisible.
    if fill.is_none() && stroke.is_none() && kind != "none" {
        if p.get("stroke").is_none() || f_p(p, "strokeWidth").is_some() {
            return Err(bad("layer.newShape", "`fill: false` needs a `stroke` (and `strokeWidth` > 0), or the shape is invisible"));
        }
        stroke = Some((c4(color_p(p, "stroke"), [1.0, 1.0, 1.0, 1.0]), 2.0));
    }
    let pos = p.get("position").and_then(|v| v.as_array()).map(|a| [a[0].as_f64().unwrap_or(0.0), a.get(1).and_then(Value::as_f64).unwrap_or(0.0)]);
    let name = str_p(p, "name").unwrap_or("Shape Layer 1").to_string();
    let id = s.edit("New Shape Layer", None, |proj, st| {
        let mut l = build::layer(proj, &comp, &name, LayerSource::Shape, (comp.width, comp.height), None);
        let mut next = proj.next_id;
        if let Some(g) = shape_contents(&mut Ids(&mut next), &kind, size, fill, stroke)
            && let Some(c) = l.props.sub_mut("contents")
        {
            c.children.push(g.into());
        }
        proj.next_id = next;
        if let Some(pos) = pos
            && let Some(pr) = l.props.prop_mut("transform/position")
        {
            pr.value = KV::Vec3([pos[0], pos[1], 0.0]);
        }
        insert_layer(proj, st, cid, l)
    })?;
    Ok(json!({"layer": id.0}))
}

/// `layer.newGrid`: a `rows` x `cols` grid of cells (a diagram, a table, a list with one column) in one
/// command and one undo step, instead of one shape path and one text layer spelled out per cell.
/// Cells are shape groups on one shape layer per row (`per`: row | col | cell | grid); cell texts
/// are text layers named `{name} r1c1`.
fn new_grid(s: &mut Session, p: &Value) -> Result<Value> {
    const C: &str = "layer.newGrid";
    let cid = comp_id(s, p)?;
    let comp = s.project.comp(cid).ok_or(EngineError::NoComp)?.clone();
    let count = |k: &str| p.get(k).and_then(Value::as_u64).filter(|n| (1..=64).contains(n)).map(|n| n as usize).ok_or_else(|| bad(C, format!("`{k}` is 1–64")));
    let (rows, cols) = (count("rows")?, count("cols")?);
    let pair = |k: &str, d: [f64; 2]| match p.get(k) {
        None => Ok(d),
        Some(v) => v
            .as_f64()
            .map(|x| [x, x])
            .or_else(|| Some([v.get(0)?.as_f64()?, v.get(1)?.as_f64()?]))
            .filter(|a| a.iter().all(|x| x.is_finite() && x.abs() <= 1e6))
            .ok_or_else(|| bad(C, format!("`{k}` is a number or [x, y]"))),
    };
    let (cell, gap) = (pair("cell", [100.0, 100.0])?, pair("gap", [0.0, 0.0])?);
    let at = pair("position", [comp.width as f64 / 2.0, comp.height as f64 / 2.0])?;
    let off = pair("textOffset", [0.0, 0.0])?;
    let center = |r: usize, c: usize| {
        let k = |i: usize, n: usize, d: usize| (cell[d] + gap[d]) * (i as f64 - (n - 1) as f64 / 2.0);
        [at[0] + k(c, cols, 0), at[1] + k(r, rows, 1)]
    };
    // Rows of values (`[[…], …]`) tile as a pattern; a flat list runs in reading order (fills repeat it).
    let pick = |v: &Value, r: usize, c: usize, repeat: bool| -> Option<Value> {
        let a = match v {
            Value::Array(a) if a.is_empty() => return None,
            Value::Array(a) => a,
            v => return Some(v.clone()),
        };
        if a.first().is_some_and(Value::is_array) {
            let row = if repeat { a.get(r % a.len()) } else { a.get(r) }?.as_array()?;
            return if repeat { row.get(c % row.len().max(1)) } else { row.get(c) }.cloned();
        }
        let i = r * cols + c;
        if repeat { a.get(i % a.len()) } else { a.get(i) }.cloned()
    };
    let name = str_p(p, "name").unwrap_or("Grid").to_string();
    let kind = str_p(p, "kind").unwrap_or("rect");
    if !matches!(kind, "rect" | "rounded" | "ellipse") {
        return Err(bad(C, format!("unknown `kind` {kind} (rect | rounded | ellipse)")));
    }
    let fill = p.get("fill").filter(|v| **v != Value::Bool(false));
    let stroke = (f_p(p, "strokeWidth").unwrap_or(0.0) > 0.0).then(|| (c4(color_p(p, "stroke"), [1.0, 1.0, 1.0, 1.0]), f_p(p, "strokeWidth").unwrap_or(2.0)));
    let text = p.get("text");
    if fill.is_none() && stroke.is_none() && text.is_none() {
        return Err(bad(C, "nothing to draw: give `fill`, `stroke` + `strokeWidth`, or `text`"));
    }
    let slot = |r: usize, c: usize| match str_p(p, "per").unwrap_or("row") {
        "row" => Ok((r, format!("{name} row {}", r + 1))),
        "col" => Ok((c, format!("{name} col {}", c + 1))),
        "cell" => Ok((r * cols + c, format!("{name} cell r{}c{}", r + 1, c + 1))),
        "grid" => Ok((0, name.clone())),
        o => Err(bad(C, format!("unknown `per` {o} (row | col | cell | grid)"))),
    };
    let mut layers: Vec<(String, Vec<(usize, usize)>)> = vec![];
    for (r, c) in (0..rows).flat_map(|r| (0..cols).map(move |c| (r, c))) {
        let (i, n) = slot(r, c)?;
        if layers.len() <= i {
            layers.resize(i + 1, (String::new(), vec![]));
        }
        if let Some(l) = layers.get_mut(i) {
            l.0 = n;
            l.1.push((r, c));
        }
    }
    super::batch::one_step(s, "New Grid", |s| {
        let mut shapes = vec![];
        for (lname, cells) in layers.iter().filter(|_| fill.is_some() || stroke.is_some()) {
            let mid = cells.iter().map(|(r, c)| center(*r, *c)).fold([0.0, 0.0], |a, b| [a[0] + b[0], a[1] + b[1]]).map(|v| v / cells.len() as f64);
            let groups: Vec<_> = cells
                .iter()
                .map(|&(r, c)| {
                    ((r, c), fill.and_then(|v| pick(v, r, c, true)).map(|v| c4(color_p(&json!({"c": v}), "c"), [0.25, 0.55, 1.0, 1.0])), center(r, c))
                })
                .collect();
            let id = s.edit("New Shape Layer", None, |proj, st| {
                let mut l = build::layer(proj, &comp, lname, LayerSource::Shape, (comp.width, comp.height), None);
                let mut next = proj.next_id;
                let ids = &mut Ids(&mut next);
                if let Some(contents) = l.props.sub_mut("contents") {
                    for ((r, c), colour, xy) in &groups {
                        let pos = [xy[0] - mid[0], xy[1] - mid[1]];
                        let mut items = vec![match kind {
                            "ellipse" => build::shape_ellipse(ids, cell, pos),
                            "rounded" => build::shape_rect(ids, cell, pos, cell[0].min(cell[1]) * 0.15),
                            _ => build::shape_rect(ids, cell, pos, 0.0),
                        }];
                        items.extend(stroke.map(|(c, w)| build::shape_stroke(ids, c, w)));
                        items.extend(colour.map(|c| build::shape_fill(ids, c)));
                        contents.children.push(build::shape_group(ids, &format!("r{}c{}", r + 1, c + 1), items).into());
                    }
                }
                proj.next_id = next;
                if let Some(pr) = l.props.prop_mut("transform/position") {
                    pr.value = KV::Vec3([mid[0], mid[1], 0.0]);
                }
                insert_layer(proj, st, cid, l)
            })?;
            shapes.push(id.0);
        }
        let mut texts = vec![];
        for (r, c) in (0..rows).flat_map(|r| (0..cols).map(move |c| (r, c))) {
            let t = match text.and_then(|v| pick(v, r, c, false)) {
                Some(Value::String(t)) if !t.is_empty() => t,
                Some(n @ Value::Number(_)) => n.to_string(),
                _ => continue,
            };
            let xy = center(r, c);
            let mut q = json!({"comp": cid.0, "text": t, "name": format!("{name} r{}c{}", r + 1, c + 1), "position": [xy[0] + off[0], xy[1] + off[1]],
                "size": f_p(p, "textSize").unwrap_or((cell[1] * 0.4).round()), "fill": p.get("textFill").cloned().unwrap_or(json!("#ffffff"))});
            for k in ["font", "style"] {
                if let Some(v) = p.get(k) {
                    q[k] = v.clone();
                }
            }
            texts.push(s.execute("layer.newText", q)?["layer"].clone());
        }
        Ok(json!({"shapes": shapes, "texts": texts}))
    })
}

fn new_simple(s: &mut Session, p: &Value, src: LayerSource, name: &str, label: &str) -> Result<Value> {
    let cid = comp_id(s, p)?;
    let comp = s.project.comp(cid).ok_or(EngineError::NoComp)?.clone();
    let name = str_p(p, "name").unwrap_or(name).to_string();
    let id = s.edit(label, None, |proj, st| {
        let l = build::layer(proj, &comp, &name, src, (comp.width, comp.height), None);
        insert_layer(proj, st, cid, l)
    })?;
    Ok(json!({"layer": id.0}))
}

fn new_null(s: &mut Session, p: &Value) -> Result<Value> {
    let name = next_name(&s.project, "Null");
    new_simple(s, p, LayerSource::Null, &name, "New Null Object")
}

/// The reference motion graphics app numbers new nulls and adjustment layers after the highest "<base> <n>" in the
/// project: Null 1, Null 2, Adjustment Layer 1, ... (the reference motion graphics app oracle, tests_ae_complyr `null2`).
fn next_name(proj: &Project, base: &str) -> String {
    let layers = proj.comps().flat_map(|(_, c)| c.layers.iter().map(|l| l.name.as_str()));
    let n = proj
        .items
        .values()
        .map(|i| i.name.as_str())
        .chain(layers)
        .filter_map(|n| n.strip_prefix(base)?.strip_prefix(' ')?.parse::<u64>().ok())
        .max()
        .unwrap_or(0);
    format!("{base} {}", n.saturating_add(1))
}

fn add_item(s: &mut Session, p: &Value) -> Result<Value> {
    let cid = comp_id(s, p)?;
    let item = match p.get("item") {
        Some(Value::Number(n)) => ItemId(n.as_u64().unwrap_or(0)),
        Some(Value::String(name)) => s.project.find_by_name(name).map(|i| i.id).ok_or_else(|| bad("layer.addItem", format!("no item `{name}`")))?,
        _ => *s.state.project_selection.first().ok_or_else(|| bad("layer.addItem", "missing `item`"))?,
    };
    if s.project.comp_contains(item, cid) {
        return Err(bad("layer.addItem", "a composition can't contain itself"));
    }
    let comp = s.project.comp(cid).ok_or(EngineError::NoComp)?.clone();
    let it = s.project.item(item).ok_or_else(|| bad("layer.addItem", "no such item"))?.clone();
    let (src, size, dur) = match &it.kind {
        ItemKind::Comp(c) => (LayerSource::Comp { item }, (c.width, c.height), Some(c.duration)),
        ItemKind::Footage(f) if f.kind == assembly_motion_project::FootageKind::Still => {
            // `duration`, else Settings ▸ Import ▸ Still Footage: length of the composition or a
            // duration.
            let d = f_p(p, "duration")
                .filter(|d| d.is_finite() && *d > 0.0)
                .or((s.prefs.import.still_footage == "seconds").then_some(s.prefs.import.still_seconds))
                .map(Tick::from_seconds_f64);
            (LayerSource::Footage { item }, (f.width, f.height), d)
        }
        ItemKind::Footage(f) if f.kind == assembly_motion_project::FootageKind::Data => {
            return Err(bad("layer.addItem", "data files can't be layers; read them in expressions with footage(\"name\").sourceData"));
        }
        ItemKind::Footage(f) if f.kind == assembly_motion_project::FootageKind::Model => {
            return super::model3d::new_model(s, &serde_json::json!({"comp": cid.0, "item": item.0, "time": f_p(p, "time")}));
        }
        ItemKind::Footage(f) => (LayerSource::Footage { item }, (f.width, f.height), Some(f.duration)),
        ItemKind::Solid(so) => (LayerSource::Solid { item }, (so.width, so.height), None),
        ItemKind::Folder => return Err(bad("layer.addItem", "folders can't be layers")),
    };
    let fr = comp.frame_rate;
    // Settings ▸ General ▸ Create Layers at Composition Start Time (off: at the current time).
    let default_start = if s.prefs.general.create_layers_at_comp_start || s.active_comp_id() != Some(cid) { Tick::ZERO } else { s.time() };
    let start = fr.snap_nearest(f_p(p, "time").map(Tick::from_seconds_f64).unwrap_or(default_start));
    let id = s.edit("Add Footage to Comp", None, |proj, st| {
        let mut l = build::layer(proj, &comp, &it.name, src, size, dur);
        l.start_time = start;
        l.in_point = start;
        l.out_point = fr.snap_nearest((start + dur.unwrap_or(comp.duration)).min(comp.duration)).max(start + fr.frame_duration());
        insert_layer(proj, st, cid, l)
    })?;
    Ok(json!({"layer": id.0}))
}

fn select(s: &mut Session, p: &Value) -> Result<Value> {
    let cid = comp_id(s, p)?;
    let comp = s.project.comp(cid).ok_or(EngineError::NoComp)?;
    let ids: Vec<LayerId> = match p.get("layers").or(p.get("layer")) {
        Some(Value::Array(a)) => a.iter().filter_map(|v| resolve_layer(comp, v)).collect(),
        Some(v) => resolve_layer(comp, v).into_iter().collect(),
        None => vec![],
    };
    let add = b_p(p, "add").unwrap_or(false);
    let toggle = b_p(p, "toggle").unwrap_or(false);
    if toggle {
        for id in ids {
            if let Some(i) = s.state.selected_layers.iter().position(|l| *l == id) {
                s.state.selected_layers.remove(i);
            } else {
                s.state.selected_layers.push(id);
            }
        }
    } else if add {
        for id in ids {
            if !s.state.selected_layers.contains(&id) {
                s.state.selected_layers.push(id);
            }
        }
    } else {
        s.state.selected_layers = ids;
        s.state.selected_props.clear();
        s.state.selected_keys.clear();
        let keep = s.state.selected_layers.clone();
        s.state.selected_vertices.retain(|v| keep.contains(&v.layer));
    }
    Ok(json!(s.state.selected_layers.iter().map(|l| l.0).collect::<Vec<_>>()))
}

fn select_step(s: &mut Session, p: &Value, dir: i64) -> Result<Value> {
    let comp = s.active_comp().ok_or(EngineError::NoComp)?;
    if comp.layers.is_empty() {
        return Ok(Value::Null);
    }
    let cur = s.state.selected_layers.first().and_then(|id| comp.layers.iter().position(|l| l.id == *id));
    let n = comp.layers.len() as i64;
    // The next layer that can be selected (locked and hidden shy layers are stepped over); at
    // the end of the stack the selection stays.
    let start = match cur {
        Some(i) => i as i64 + dir,
        None if dir > 0 => 0,
        None => n - 1,
    };
    let next =
        std::iter::successors(Some(start), |i| Some(i + dir)).take_while(|i| (0..n).contains(i)).find(|i| super::selectable(comp, &comp.layers[*i as usize]));
    let Some(i) = next.or(cur.map(|i| i as i64)) else { return Ok(Value::Null) };
    let id = comp.layers[i as usize].id;
    let add = b_p(p, "add").unwrap_or(false);
    if add {
        if !s.state.selected_layers.contains(&id) {
            s.state.selected_layers.insert(0, id);
        }
    } else {
        s.state.selected_layers = vec![id];
    }
    Ok(json!(id.0))
}

fn select_next(s: &mut Session, p: &Value) -> Result<Value> {
    select_step(s, p, 1)
}
fn select_prev(s: &mut Session, p: &Value) -> Result<Value> {
    select_step(s, p, -1)
}

fn set_switch(s: &mut Session, p: &Value) -> Result<Value> {
    let (cid, ids) = layers_p(s, p)?;
    let name = str_p(p, "switch").ok_or_else(|| bad("layer.setSwitch", "missing `switch`"))?.to_string();
    let v = b_p(p, "value");
    let label = format!("Layer Switch ({name})");
    let r = s.edit(&label, None, |proj, _| {
        let comp = proj.comp_mut(cid).ok_or(EngineError::NoComp)?;
        let mut last = false;
        // Toggle relative to the first layer so a multi-selection ends up consistent.
        let first = comp.layers.iter().find(|l| ids.contains(&l.id)).map(|l| switch_value(l, &name)).unwrap_or(Some(false));
        let Some(first) = first else { return Err(bad("layer.setSwitch", format!("unknown switch `{name}`"))) };
        let target = v.unwrap_or(!first);
        for l in comp.layers.iter_mut().filter(|l| ids.contains(&l.id)) {
            set_switch_value(l, &name, target);
            last = target;
        }
        Ok(last)
    })?;
    Ok(json!(r))
}

fn switch_value(l: &Layer, name: &str) -> Option<bool> {
    let sw = &l.switches;
    Some(match name {
        "video" | "eye" => sw.video,
        "audio" => sw.audio,
        "solo" => sw.solo,
        "lock" | "locked" => sw.locked,
        "shy" => sw.shy,
        "collapse" => sw.collapse,
        "quality" => sw.quality == Quality::Best,
        "fx" | "effects" => sw.effects,
        "frameBlend" => sw.frame_blend != FrameBlend::Off,
        "motionBlur" => sw.motion_blur,
        "adjustment" => sw.adjustment,
        "threeD" | "3d" | "3D" => sw.three_d,
        "guide" => sw.guide,
        "preserveTransparency" => l.preserve_transparency,
        _ => return None,
    })
}

fn set_switch_value(l: &mut Layer, name: &str, v: bool) {
    let sw = &mut l.switches;
    match name {
        "video" | "eye" => sw.video = v,
        "audio" => sw.audio = v,
        "solo" => sw.solo = v,
        "lock" | "locked" => sw.locked = v,
        "shy" => sw.shy = v,
        "collapse" => sw.collapse = v,
        "quality" => sw.quality = if v { Quality::Best } else { Quality::Draft },
        "fx" | "effects" => sw.effects = v,
        "frameBlend" => sw.frame_blend = if v { FrameBlend::FrameMix } else { FrameBlend::Off },
        "motionBlur" => sw.motion_blur = v,
        "adjustment" => sw.adjustment = v,
        "threeD" | "3d" | "3D" => {
            if sw.three_d && !v {
                drop_3d_values(l);
            }
            l.switches.three_d = v;
        }
        "guide" => sw.guide = v,
        "preserveTransparency" => l.preserve_transparency = v,
        _ => {}
    }
}

/// Turning the 3D switch off discards Z values, Orientation and X/Y Rotation (as in the reference motion graphics app).
fn drop_3d_values(l: &mut Layer) {
    let Some(tr) = l.transform_mut() else { return };
    for (m, keep) in [("position", 0.0), ("anchor", 0.0), ("scale", 100.0)] {
        if let Some(pr) = tr.get_mut(m) {
            let flat = |v: &mut KV| {
                if let KV::Vec3(a) = v {
                    a[2] = keep;
                }
            };
            flat(&mut pr.value);
            for k in &mut pr.keys {
                flat(&mut k.value);
            }
        }
    }
    for (m, zero) in [("orientation", KV::Vec3([0.0; 3])), ("rotationX", KV::Scalar(0.0)), ("rotationY", KV::Scalar(0.0))] {
        if let Some(pr) = tr.get_mut(m) {
            pr.keys.clear();
            pr.expr = None;
            pr.value = zero;
        }
    }
}

fn rename(s: &mut Session, p: &Value) -> Result<Value> {
    let (cid, lid) = layer_p(s, p, "layer.rename")?;
    let name = str_p(p, "name").ok_or_else(|| bad("layer.rename", "missing `name`"))?.to_string();
    s.edit("Rename Layer", None, |proj, _| {
        layer_mut(proj, cid, lid)?.name = name.clone();
        Ok(())
    })?;
    Ok(Value::Null)
}

/// The Timeline's Comment column.
fn set_comment(s: &mut Session, p: &Value) -> Result<Value> {
    let (cid, ids) = layers_p(s, p)?;
    let text = str_p(p, "comment").ok_or_else(|| bad("layer.setComment", "missing `comment`"))?.to_string();
    s.edit("Layer Comment", None, |proj, _| {
        let comp = proj.comp_mut(cid).ok_or(EngineError::NoComp)?;
        for l in comp.layers.iter_mut().filter(|l| ids.contains(&l.id)) {
            l.comment = text.clone();
        }
        Ok(())
    })?;
    Ok(Value::Null)
}

fn blend(s: &mut Session, p: &Value) -> Result<Value> {
    let (cid, ids) = layers_p(s, p)?;
    let mode = str_p(p, "mode").and_then(BlendMode::from_name);
    let step = p.get("step").and_then(Value::as_i64).unwrap_or(0);
    if mode.is_none() && step == 0 {
        return Err(bad("layer.setBlendMode", "need `mode` (e.g. Multiply) or `step` ±1"));
    }
    s.edit("Blending Mode", None, |proj, _| {
        let comp = proj.comp_mut(cid).ok_or(EngineError::NoComp)?;
        for l in comp.layers.iter_mut().filter(|l| ids.contains(&l.id)) {
            l.blend_mode = match mode {
                Some(m) => m,
                None if step > 0 => l.blend_mode.next(),
                None => l.blend_mode.previous(),
            };
        }
        Ok(())
    })?;
    Ok(Value::Null)
}

fn track_matte(s: &mut Session, p: &Value) -> Result<Value> {
    let (cid, lid) = layer_p(s, p, "layer.setTrackMatte")?;
    let comp = s.project.comp(cid).ok_or(EngineError::NoComp)?;
    let matte = match p.get("matte") {
        None | Some(Value::Null) => None,
        Some(v) => Some(resolve_layer(comp, v).ok_or_else(|| bad("layer.setTrackMatte", "no such matte layer"))?),
    };
    let kind = match str_p(p, "kind").unwrap_or("alpha").to_ascii_lowercase().replace([' ', '_', '-'], "").as_str() {
        "alpha" => MatteKind::Alpha,
        "alphainverted" | "alphainv" => MatteKind::AlphaInverted,
        "luma" => MatteKind::Luma,
        "lumainverted" | "lumainv" => MatteKind::LumaInverted,
        _ => return Err(bad("layer.setTrackMatte", "unknown matte kind")),
    };
    let mut seen = std::collections::HashSet::new();
    let mut current = matte;
    while let Some(id) = current {
        if id == lid || !seen.insert(id) {
            return Err(bad("layer.setTrackMatte", "track matte would create a cycle"));
        }
        let source = comp.layer(id).ok_or_else(|| bad("layer.setTrackMatte", "no such matte layer"))?;
        current = source.track_matte.map(|m| m.layer);
    }
    let previous_source = comp.layer(lid).and_then(|layer| layer.track_matte).map(|matte| matte.layer);
    s.edit("Track Matte", None, |proj, _| {
        let comp = proj.comp_mut(cid).ok_or(EngineError::NoComp)?;
        if let Some(m) = matte {
            if m == lid {
                return Err(bad("layer.setTrackMatte", "a layer can't be its own matte"));
            }
            if previous_source != Some(m)
                && let Some(ml) = comp.layer_mut(m)
            {
                ml.switches.video = false;
            }
        }
        comp.layer_mut(lid).ok_or(EngineError::NoComp)?.track_matte = matte.map(|layer| TrackMatte { layer, kind });
        Ok(())
    })?;
    Ok(Value::Null)
}

/// How a 2D layer's transform changes so it stays where it is when its parent changes.
pub(crate) struct ParentFix {
    pub layer: LayerId,
    /// Maps Position from the old parent's space into the new one's.
    m: assembly_motion_geom::Mat3,
    /// Added to Rotation.
    rotation: f64,
    /// Multiply Scale.
    scale: [f64; 2],
}

impl ParentFix {
    /// Re-express the layer's Position, Rotation and Scale (every key) in the new parent's space.
    pub fn apply(&self, l: &mut Layer) {
        let Some(tr) = l.props.sub_mut("transform") else { return };
        let map = |pr: &mut assembly_motion_project::Property, f: &dyn Fn(&KV) -> KV| {
            pr.value = f(&pr.value);
            for key in &mut pr.keys {
                key.value = f(&key.value);
            }
        };
        let m = self.m;
        if tr.get("positionX").is_some() {
            // Separated dimensions: X and Y move together, key by key at the same times.
            // Everything is read before anything is written.
            let [x, y] = [tr.get("positionX"), tr.get("positionY")].map(|p| p.map(|p| p.value.as_f64()).unwrap_or(0.0));
            let q = m.apply(assembly_motion_geom::vec2(x, y));
            let keys_x: Vec<(Tick, f64)> = tr.get("positionX").map(|p| p.keys.iter().map(|k| (k.time, k.value.as_f64())).collect()).unwrap_or_default();
            let keys_y: Vec<(Tick, f64)> = tr.get("positionY").map(|p| p.keys.iter().map(|k| (k.time, k.value.as_f64())).collect()).unwrap_or_default();
            let at = |keys: &[(Tick, f64)], name: &str, t: Tick, tr: &PropGroup| {
                keys.iter().find(|k| k.0 == t).map(|k| k.1).unwrap_or_else(|| tr.get(name).map(|p| p.value_at(t).as_f64()).unwrap_or(0.0))
            };
            let (xs, ys): (Vec<f64>, Vec<f64>) = (
                keys_x.iter().map(|&(t, x)| m.apply(assembly_motion_geom::vec2(x, at(&keys_y, "positionY", t, tr))).x).collect(),
                keys_y.iter().map(|&(t, y)| m.apply(assembly_motion_geom::vec2(at(&keys_x, "positionX", t, tr), y)).y).collect(),
            );
            for (name, value, vals) in [("positionX", q.x, xs), ("positionY", q.y, ys)] {
                if let Some(pr) = tr.get_mut(name) {
                    pr.value = KV::Scalar(value);
                    for (k, v) in pr.keys.iter_mut().zip(vals) {
                        k.value = KV::Scalar(v);
                    }
                }
            }
        } else if let Some(pr) = tr.get_mut("position") {
            map(pr, &|v| {
                let c = v.as_vec3();
                let q = m.apply(assembly_motion_geom::vec2(c[0], c[1]));
                KV::Vec3([q.x, q.y, c[2]])
            });
        }
        let (dr, k) = (self.rotation, self.scale);
        if let Some(pr) = tr.get_mut("rotation") {
            map(pr, &|v| KV::Scalar(v.as_f64() + dr));
        }
        if let Some(pr) = tr.get_mut("scale") {
            map(pr, &|v| {
                let c = v.as_vec3();
                KV::Vec3([c[0] * k[0], c[1] * k[1], c[2]])
            });
        }
    }
}

/// Like the pick-whip, a parent change keeps 2D layers where they are: their transform is
/// re-expressed in the new parent's space (`None`: the composition), evaluated at the current
/// time.
pub(crate) fn parent_fixes(s: &Session, cid: ItemId, ids: &[LayerId], parent: Option<LayerId>) -> Vec<ParentFix> {
    let Some(comp) = s.project.comp(cid) else { return vec![] };
    let ectx =
        assembly_motion_render::EvalCtx { project: &s.project, comp_id: cid, comp, time: s.time(), expr: s.expr.as_deref(), footage: Some(s.footage.as_ref()) };
    let space = |id: Option<LayerId>| -> assembly_motion_geom::Mat3 {
        id.and_then(|i| comp.layer(i)).filter(|l| !l.is_3d()).map(|l| ectx.layer_to_comp(l).0).unwrap_or(assembly_motion_geom::Mat3::IDENTITY)
    };
    let decompose = |m: &assembly_motion_geom::Mat3| {
        let a = m.0;
        let sx = (a[0][0] * a[0][0] + a[1][0] * a[1][0]).sqrt();
        let det = a[0][0] * a[1][1] - a[0][1] * a[1][0];
        (a[1][0].atan2(a[0][0]).to_degrees(), sx, if sx > 1e-12 { det / sx } else { 0.0 })
    };
    let new_m = space(parent);
    let Some(inv) = new_m.inverse() else { return vec![] };
    let (rn, sxn, syn) = decompose(&new_m);
    comp.layers
        .iter()
        .filter(|l| ids.contains(&l.id) && !l.is_3d() && l.parent != parent)
        .map(|l| {
            let old_m = space(l.parent);
            let (ro, sxo, syo) = decompose(&old_m);
            let scale = [if sxn.abs() > 1e-12 { sxo / sxn } else { 1.0 }, if syn.abs() > 1e-12 { syo / syn } else { 1.0 }];
            ParentFix { layer: l.id, m: inv * old_m, rotation: ro - rn, scale }
        })
        .collect()
}

fn set_parent(s: &mut Session, p: &Value) -> Result<Value> {
    let (cid, ids) = layers_p(s, p)?;
    let comp = s.project.comp(cid).ok_or(EngineError::NoComp)?;
    let parent = match p.get("parent") {
        None | Some(Value::Null) => None,
        Some(v) => Some(resolve_layer(comp, v).ok_or_else(|| bad("layer.setParent", "no such parent layer"))?),
    };
    // Cycle check.
    if let Some(par) = parent {
        let mut cur = Some(par);
        let mut seen = std::collections::HashSet::new();
        while let Some(c) = cur {
            if ids.contains(&c) || !seen.insert(c) {
                return Err(bad("layer.setParent", "parenting would create a cycle"));
            }
            cur = comp.layer(c).and_then(|l| l.parent);
        }
    }
    // Like the reference motion graphics app's pick-whip, parenting keeps the layer where it is: its transform is re-expressed
    // in the new parent's space (Position, Rotation, Scale), unless `compensate: false`.
    let compensate = b_p(p, "compensate").unwrap_or(true);
    if compensate {
        let ctx = assembly_motion_render::EvalCtx {
            project: &s.project,
            comp_id: cid,
            comp,
            time: s.time(),
            expr: s.expr.as_deref(),
            footage: Some(s.footage.as_ref()),
        };
        for child in comp.layers.iter().filter(|layer| ids.contains(&layer.id) && layer.parent != parent) {
            if child.is_3d() || parent.and_then(|id| comp.layer(id)).is_some_and(|layer| layer.is_3d()) {
                return Err(bad("layer.setParent", "preserving position supports 2D parenting only; use compensate:false to keep local transforms"));
            }
            for ancestor in [child.parent, parent].into_iter().flatten() {
                let Some(layer) = comp.layer(ancestor) else {
                    return Err(bad("layer.setParent", "no such parent layer"));
                };
                if layer.is_3d() {
                    return Err(bad("layer.setParent", "preserving position supports 2D parenting only; use compensate:false to keep local transforms"));
                }
                let a = ctx.layer_to_comp(layer).0.0;
                let x = a[0][0] * a[0][0] + a[1][0] * a[1][0];
                let y = a[0][1] * a[0][1] + a[1][1] * a[1][1];
                let dot = a[0][0] * a[0][1] + a[1][0] * a[1][1];
                let tolerance = 1e-8 * x.max(y).max(1.0);
                if (x - y).abs() > tolerance || dot.abs() > tolerance {
                    return Err(bad(
                        "layer.setParent",
                        "preserving position requires uniformly scaled parents without shear; use compensate:false to keep local transforms",
                    ));
                }
            }
        }
    }
    if compensate && let Some(layer) = parent.and_then(|id| comp.layer(id)).filter(|layer| !layer.is_3d()) {
        let ctx = assembly_motion_render::EvalCtx {
            project: &s.project,
            comp_id: cid,
            comp,
            time: s.time(),
            expr: s.expr.as_deref(),
            footage: Some(s.footage.as_ref()),
        };
        if ctx.layer_to_comp(layer).0.inverse().is_none() {
            return Err(bad("layer.setParent", "cannot preserve position with a zero-scale parent"));
        }
    }
    let fixes = if compensate { parent_fixes(s, cid, &ids, parent) } else { vec![] };
    s.edit("Parent", None, |proj, _| {
        let comp = proj.comp_mut(cid).ok_or(EngineError::NoComp)?;
        for l in comp.layers.iter_mut().filter(|l| ids.contains(&l.id)) {
            l.parent = parent;
            if let Some(f) = fixes.iter().find(|f| f.layer == l.id) {
                f.apply(l);
            }
        }
        Ok(())
    })?;
    Ok(Value::Null)
}

/// Length of a layer's own source time (precomps and moving footage), if it has one.
pub(crate) fn source_duration(p: &assembly_motion_project::Project, l: &Layer) -> Option<Tick> {
    match &l.source {
        LayerSource::Footage { item } => match p.item(*item).map(|i| &i.kind) {
            Some(ItemKind::Footage(f)) if f.kind != assembly_motion_project::FootageKind::Still => {
                Some(Tick(f.duration.0.saturating_mul(f.loop_count.max(1) as i64)))
            }
            _ => None,
        },
        LayerSource::Comp { item } => p.comp(*item).map(|c| c.duration),
        _ => None,
    }
}

/// The comp-time span a layer's source covers; In and Out points can't leave it (the reference motion graphics app), unless the
/// layer is time-remapped.
fn source_span(p: &assembly_motion_project::Project, l: &Layer) -> Option<(Tick, Tick)> {
    if l.props.get("timeRemap").is_some() {
        return None;
    }
    let dur = source_duration(p, l)?;
    let (a, b) = (l.comp_time(Tick::ZERO), l.comp_time(dur));
    Some((a.min(b), a.max(b)))
}

fn timing(s: &mut Session, p: &Value) -> Result<Value> {
    let (cid, ids) = layers_p(s, p)?;
    let t = s.time();
    let op = str_p(p, "op").unwrap_or("set").to_string();
    // Layer times stay on frame boundaries of the comp (as in the reference motion graphics app).
    let fr = s.project.comp(cid).ok_or(EngineError::NoComp)?.frame_rate;
    let snap = |k: &str| f_p(p, k).map(|v| fr.snap_nearest(Tick::from_seconds_f64(v)));
    let (delta, start, inp, outp) = (snap("delta"), snap("start"), snap("in"), snap("out"));
    s.edit("Layer Timing", merge_p(p), |proj, _| {
        let spans: Vec<_> = proj.comp(cid).ok_or(EngineError::NoComp)?.layers.iter().map(|l| (l.id, source_span(proj, l))).collect();
        let comp = proj.comp_mut(cid).ok_or(EngineError::NoComp)?;
        let fd = comp.frame_duration();
        for l in comp.layers.iter_mut().filter(|l| ids.contains(&l.id)) {
            let span = spans.iter().find(|(id, _)| *id == l.id).and_then(|(_, s)| *s);
            let shift = |l: &mut Layer, d: Tick| {
                l.start_time += d;
                l.in_point += d;
                l.out_point += d;
            };
            match op.as_str() {
                "moveInToTime" => {
                    let d = t - l.in_point;
                    shift(l, d);
                }
                "moveOutToTime" => {
                    let d = t - l.out_point;
                    shift(l, d);
                }
                "trimInToTime" => l.in_point = t.min(l.out_point - fd).max(span.map_or(Tick::MIN, |s| s.0)),
                "trimOutToTime" => l.out_point = t.max(l.in_point + fd).min(span.map_or(Tick::MAX, |s| s.1)),
                _ => {
                    let st0 = l.start_time;
                    if let Some(d) = delta {
                        shift(l, d);
                    }
                    if let Some(st) = start {
                        let d = st - l.start_time;
                        shift(l, d);
                    }
                    // A start-time move carries the source span along.
                    let span = span.map(|(a, b)| (a + l.start_time - st0, b + l.start_time - st0));
                    if let Some(i) = inp {
                        l.in_point = i.min(l.out_point - fd).max(span.map_or(Tick::MIN, |s| s.0));
                    }
                    if let Some(o) = outp {
                        l.out_point = o.max(l.in_point + fd).min(span.map_or(Tick::MAX, |s| s.1));
                    }
                }
            }
        }
        Ok(())
    })?;
    Ok(Value::Null)
}

/// Slip edit: move a layer's source (footage or precomp) under its fixed in and out points, like
/// dragging the source-duration bar in the reference motion graphics app. `delta` in seconds or `frames`; positive
/// moves the source later. Clamped so the source still covers the in–out span. Keyframes and
/// layer markers are in layer time, so they travel with the source.
fn slip(s: &mut Session, p: &Value) -> Result<Value> {
    let (cid, ids) = layers_p(s, p)?;
    let comp = s.project.comp(cid).ok_or(EngineError::NoComp)?;
    let fr = comp.frame_rate;
    let delta = match (p.get("frames").and_then(Value::as_i64), f_p(p, "delta")) {
        (Some(f), _) => fr.tick_of(f),
        (None, Some(d)) => fr.snap_nearest(Tick::from_seconds_f64(d)),
        _ => return Err(bad("layer.slip", "delta (seconds) or frames required")),
    };
    // Allowed shift per layer: the source span [lo, hi] in comp time must keep covering in..out.
    let mut shifts: Vec<(LayerId, Tick)> = Vec::new();
    for l in comp.layers.iter().filter(|l| ids.contains(&l.id)) {
        if l.props.get("timeRemap").is_some() {
            continue;
        }
        let Some(dur) = source_duration(&s.project, l) else { continue };
        let (a, b) = (l.comp_time(Tick::ZERO), l.comp_time(dur));
        let (lo, hi) = (a.min(b), a.max(b));
        let (min_d, max_d) = (l.out_point - hi, l.in_point - lo);
        if min_d > max_d {
            continue;
        }
        shifts.push((l.id, delta.max(min_d).min(max_d)));
    }
    if shifts.is_empty() {
        return Err(bad("layer.slip", "select a footage or precomp layer (without time remapping)"));
    }
    s.edit("Slip Edit", merge_p(p), |proj, _| {
        let comp = proj.comp_mut(cid).ok_or(EngineError::NoComp)?;
        for (id, d) in &shifts {
            if let Some(l) = comp.layer_mut(*id) {
                l.start_time += *d;
            }
        }
        Ok(())
    })?;
    Ok(json!({"slipped": shifts.iter().map(|(id, d)| json!({"layer": id.0, "delta": d.seconds()})).collect::<Vec<_>>()}))
}

fn arrange(s: &mut Session, p: &Value) -> Result<Value> {
    let (cid, ids) = layers_p(s, p)?;
    let ids = unlocked(s, cid, ids, "layer.arrange")?;
    let how = str_p(p, "to").unwrap_or("front").to_string();
    let index = p.get("index").and_then(Value::as_u64).map(|i| i as usize);
    // `above`: put the layers right above that one (the timeline's drag to reorder).
    let above = match p.get("above") {
        Some(v) => {
            let comp = s.project.comp(cid).ok_or(EngineError::NoComp)?;
            let a = resolve_layer(comp, v).ok_or_else(|| bad("layer.arrange", "no such layer for `above`"))?;
            if ids.contains(&a) {
                return Err(bad("layer.arrange", "`above` must be a layer that isn't being moved"));
            }
            Some(a)
        }
        None => None,
    };
    s.edit("Arrange Layers", None, |proj, _| {
        let comp = proj.comp_mut(cid).ok_or(EngineError::NoComp)?;
        // Bring Forward / Send Backward move each layer one step past the next layer that isn't
        // moving (a run of selected layers moves as one; one already at the end stays).
        if above.is_none() && index.is_none() && matches!(how.as_str(), "forward" | "backward") {
            let picked = |l: &Layer| ids.contains(&l.id);
            let n = comp.layers.len();
            if how == "forward" {
                for i in 1..n {
                    if picked(&comp.layers[i]) && !picked(&comp.layers[i - 1]) {
                        let run_end = (i..n).find(|j| !picked(&comp.layers[*j])).unwrap_or(n);
                        comp.layers[i - 1..run_end].rotate_left(1);
                    }
                }
            } else {
                for i in (0..n.saturating_sub(1)).rev() {
                    if picked(&comp.layers[i]) && !picked(&comp.layers[i + 1]) {
                        let run_start = (0..=i).rev().find(|j| !picked(&comp.layers[*j])).map_or(0, |j| j + 1);
                        comp.layers[run_start..=i + 1].rotate_right(1);
                    }
                }
            }
            return Ok(());
        }
        let mut picked: Vec<Layer> = Vec::new();
        comp.layers.retain(|l| {
            if ids.contains(&l.id) {
                picked.push(l.clone());
                false
            } else {
                true
            }
        });
        let at = match (how.as_str(), index) {
            _ if above.is_some() => comp.layers.iter().position(|l| Some(l.id) == above).unwrap_or(comp.layers.len()),
            (_, Some(i)) => i.saturating_sub(1).min(comp.layers.len()),
            ("back", _) => comp.layers.len(),
            _ => 0,
        };
        for (k, l) in picked.into_iter().enumerate() {
            comp.layers.insert((at + k).min(comp.layers.len()), l);
        }
        Ok(())
    })?;
    Ok(Value::Null)
}

/// Layer ▸ Pre-compose. `mode: move` (default; "Move all attributes into the new composition")
/// nests the selected layers as they are; `mode: leave` ("Leave all attributes in", one footage,
/// solid or precomp layer) nests only the layer's source, sized to it, and keeps the layer's
/// transform, masks, effects and timing in the current comp. `adjustDuration` (move) trims the
/// new comp to the selected layers' span; `open` opens the new comp.
fn precompose(s: &mut Session, p: &Value) -> Result<Value> {
    let c = "layer.precompose";
    let (cid, ids) = layers_p(s, p)?;
    if ids.is_empty() {
        return Err(bad(c, "no layers"));
    }
    let name = str_p(p, "name").unwrap_or("Pre-comp 1").to_string();
    let comp = s.project.comp(cid).ok_or(EngineError::NoComp)?.clone();
    let leave = match str_p(p, "mode").unwrap_or("move") {
        "move" => false,
        "leave" => true,
        x => return Err(bad(c, format!("mode: move|leave, got `{x}`"))),
    };
    let adjust = b_p(p, "adjustDuration").unwrap_or(false);
    if leave {
        let [lid] = ids[..] else { return Err(bad(c, "\"Leave all attributes\" needs exactly one layer")) };
        let layer = comp.layer(lid).ok_or(EngineError::NoComp)?.clone();
        let Some(src_item) = layer.source.item() else {
            return Err(bad(c, "\"Leave all attributes\" is available for footage, solid and precomp layers only"));
        };
        let (w, h) = assembly_motion_render::source_size(&s.project, &layer);
        let (w, h) = if w == 0 || h == 0 { (comp.width, comp.height) } else { (w, h) };
        let dur = match s.project.item(src_item).map(|i| &i.kind) {
            Some(ItemKind::Comp(nc)) => nc.duration,
            Some(ItemKind::Footage(f)) if f.duration > Tick(0) => f.duration,
            _ => comp.duration,
        };
        let new = s.edit("Pre-compose", None, |proj, st| {
            let mut inner = comp.nested_like(w, h, dur);
            let mut il = build::layer(proj, &inner, &layer.name, layer.source.clone(), (w, h), Some(dur));
            il.name = layer.name.clone();
            inner.layers.push(il);
            let iid = proj.add_item(&name, Label::Sandstone, None, ItemKind::Comp(inner.into()));
            let l = layer_mut(proj, cid, lid)?;
            l.source = LayerSource::Comp { item: iid };
            l.name = name.clone();
            st.selected_layers = vec![lid];
            Ok((iid, lid))
        })?;
        if b_p(p, "open").unwrap_or(false) {
            s.open_comp(new.0);
        }
        return Ok(json!({"comp": new.0.0, "layer": new.1.0}));
    }
    let span = {
        let sel: Vec<&assembly_motion_project::Layer> = comp.layers.iter().filter(|l| ids.contains(&l.id)).collect();
        let a = sel.iter().map(|l| l.in_point).min().unwrap_or(Tick(0)).max(Tick(0));
        let b = sel.iter().map(|l| l.out_point).max().unwrap_or(comp.duration).min(comp.duration);
        (a, b)
    };
    let (offset, dur) = if adjust && span.1 > span.0 { (span.0, span.1 - span.0) } else { (Tick(0), comp.duration) };
    let new = s.edit("Pre-compose", None, |proj, st| {
        let mut inner = comp.nested_like(comp.width, comp.height, dur);
        inner.layers = comp.layers.iter().filter(|l| ids.contains(&l.id)).cloned().collect();
        for l in &mut inner.layers {
            if l.parent.is_some_and(|p| !ids.contains(&p)) {
                l.parent = None;
            }
            if l.track_matte.is_some_and(|m| !ids.contains(&m.layer)) {
                l.track_matte = None;
            }
            l.start_time -= offset;
            l.in_point -= offset;
            l.out_point -= offset;
        }
        let iid = proj.add_item(&name, Label::Sandstone, None, ItemKind::Comp(inner.into()));
        let mut l = build::layer(proj, &comp, &name, LayerSource::Comp { item: iid }, (comp.width, comp.height), Some(dur));
        l.name = name.clone();
        l.start_time = offset;
        l.in_point = offset;
        l.out_point = offset + dur;
        let c = proj.comp_mut(cid).ok_or(EngineError::NoComp)?;
        let at = c.layers.iter().position(|l| ids.contains(&l.id)).unwrap_or(0);
        c.layers.retain(|l| !ids.contains(&l.id));
        let lid = l.id;
        c.layers.insert(at.min(c.layers.len()), l);
        st.selected_layers = vec![lid];
        Ok((iid, lid))
    })?;
    if b_p(p, "open").unwrap_or(false) {
        s.open_comp(new.0);
    }
    Ok(json!({"comp": new.0.0, "layer": new.1.0}))
}

fn add_mask(s: &mut Session, p: &Value) -> Result<Value> {
    let (cid, lid) = layer_p(s, p, "layer.addMask")?;
    let layer = s.project.comp(cid).and_then(|c| c.layer(lid)).ok_or(EngineError::NoComp)?.clone();
    let (w, h) = assembly_motion_render::source_size(&s.project, &layer);
    let (w, h) = if w == 0 { (400.0, 300.0) } else { (w as f64, h as f64) };
    let shape = str_p(p, "shape").unwrap_or("rect");
    let r = p.get("rect").and_then(Value::as_array).map(|a| [0, 1, 2, 3].map(|i| a.get(i).and_then(Value::as_f64).unwrap_or(0.0)));
    let (cx, cy, rw, rh) = match r {
        Some([x, y, rw, rh]) => (x + rw / 2.0, y + rh / 2.0, rw, rh),
        None => (if w > 0.0 { w / 2.0 } else { 0.0 }, h / 2.0, w * 0.6, h * 0.6),
    };
    let path = match shape {
        "ellipse" => ShapePath::ellipse([cx, cy], rw, rh),
        _ => ShapePath::rect([cx, cy], rw, rh),
    };
    let mode = str_p(p, "mode").and_then(MaskMode::from_name).unwrap_or(MaskMode::Add);
    let cycle = s.prefs.appearance.cycle_mask_colors;
    let uid = s.edit("New Mask", None, |proj, _| {
        let mut next = proj.next_id;
        let l = layer_mut(proj, cid, lid)?;
        let masks = l.props.sub_mut("masks").ok_or_else(|| bad("layer.addMask", "this layer can't have masks"))?;
        let n = masks.children.len();
        let g = build::mask(&mut Ids(&mut next), &format!("Mask {}", n + 1), path, mode, crate::prefs::mask_color(cycle, n));
        let uid = g.uid;
        masks.children.push(g.into());
        proj.next_id = next;
        Ok(uid)
    })?;
    Ok(json!({"mask": uid}))
}

fn mask_props(s: &mut Session, p: &Value) -> Result<Value> {
    let (cid, lid) = layer_p(s, p, "layer.setMask")?;
    let target = p.get("mask").cloned().unwrap_or(json!(1));
    let mode = str_p(p, "mode").and_then(MaskMode::from_name);
    let inverted = b_p(p, "inverted");
    s.edit("Mask Settings", None, |proj, _| {
        let l = layer_mut(proj, cid, lid)?;
        let masks = l.props.sub_mut("masks").ok_or_else(|| bad("layer.setMask", "the layer has no masks (add one with layer.addMask)"))?;
        let g = match &target {
            Value::Number(n) => {
                let n = n.as_u64().unwrap_or(1);
                if let Some(i) = masks.children.iter().position(|c| c.uid() == n) {
                    masks.children[i].as_group_mut()
                } else {
                    masks.children.get_mut(n.saturating_sub(1) as usize).and_then(|c| c.as_group_mut())
                }
            }
            Value::String(name) => masks.children.iter_mut().find(|c| c.name() == name).and_then(|c| c.as_group_mut()),
            _ => None,
        }
        .ok_or_else(|| bad("layer.setMask", "no such mask"))?;
        if let GroupKind::Mask { mode: m, inverted: inv, .. } = &mut g.kind {
            if let Some(mm) = mode {
                *m = mm;
            }
            if let Some(i) = inverted {
                *inv = i;
            }
        }
        Ok(())
    })?;
    Ok(Value::Null)
}

/// A new shape item of `kind` with Add ▸ (shape item) defaults (`layer.addShapeItem`, comp specs).
pub fn shape_item(ids: &mut Ids, kind: &str) -> Option<PropGroup> {
    Some(match kind {
        "group" => build::shape_group(ids, "Group 1", vec![]),
        "rect" | "rectangle" => build::shape_rect(ids, [200.0, 200.0], [0.0, 0.0], 0.0),
        "ellipse" => build::shape_ellipse(ids, [200.0, 200.0], [0.0, 0.0]),
        "star" => build::shape_star(ids, true, 5.0, [0.0, 0.0], 100.0, 50.0),
        "polygon" => build::shape_star(ids, false, 5.0, [0.0, 0.0], 100.0, 0.0),
        "fill" => build::shape_fill(ids, [1.0, 0.0, 0.0, 1.0]),
        "stroke" => build::shape_stroke(ids, [1.0, 1.0, 1.0, 1.0], 2.0),
        "gfill" | "gradientFill" => build::shape_gradient_fill(ids, false, [-100.0, 0.0], [100.0, 0.0], Default::default()),
        "gstroke" | "gradientStroke" => build::shape_gradient_stroke(ids, false, [-100.0, 0.0], [100.0, 0.0], Default::default(), 2.0),
        "path" => build::shape_path(ids, ShapePath::default()),
        "trim" | "trimPaths" => build::shape_trim(ids, 0.0, 100.0, 0.0),
        "repeater" => build::shape_repeater(ids, 3.0, [100.0, 0.0]),
        k => return build::shape_simple_op(ids, k),
    })
}

fn add_shape_item(s: &mut Session, p: &Value) -> Result<Value> {
    let (cid, lid) = layer_p(s, p, "layer.addShapeItem")?;
    let kind = str_p(p, "kind").ok_or_else(|| bad("layer.addShapeItem", "missing `kind`"))?.to_string();
    // `group`: a uid or a property path (`contents/group`).
    let group_uid = match p.get("group") {
        Some(Value::String(path)) => Some(
            s.project
                .comp(cid)
                .and_then(|c| c.layer(lid))
                .and_then(|l| l.props.group(path))
                .map(|g| g.uid)
                .ok_or_else(|| bad("layer.addShapeItem", format!("no group `{path}`")))?,
        ),
        v => v.and_then(Value::as_u64),
    };
    let uid = s.edit("Add Shape Item", None, |proj, _| {
        let mut next = proj.next_id;
        let g = shape_item(&mut Ids(&mut next), &kind).ok_or_else(|| bad("layer.addShapeItem", format!("unknown kind `{kind}`")))?;
        let uid = g.uid;
        proj.next_id = next;
        let l = layer_mut(proj, cid, lid)?;
        let contents = l.props.sub_mut("contents").ok_or_else(|| bad("layer.addShapeItem", "not a shape layer"))?;
        let target = match group_uid {
            Some(u) => contents
                .find_group_mut(u)
                .and_then(|g| if g.match_id == "contents" { Some(g) } else { g.sub_mut("contents") })
                .ok_or_else(|| bad("layer.addShapeItem", "no such group"))?,
            None => contents,
        };
        target.children.push(g.into());
        Ok(uid)
    })?;
    // The new item's property path, ready for prop.set / add_keyframe (`contents/trim#2/end`).
    let path = s.project.comp(cid).and_then(|c| c.layer(lid)).and_then(|l| l.props.match_path_of(uid));
    Ok(json!({"uid": uid, "path": path}))
}

fn set_text(s: &mut Session, p: &Value) -> Result<Value> {
    let (cid, lid) = layer_p(s, p, "layer.setText")?;
    // The Character panel's recent fonts (Settings ▸ Type ▸ Number of Recent Fonts to Display).
    if let Some(f) = str_p(p, "font") {
        s.prefs.push_recent_font(f);
        s.save_prefs();
    }
    let t = s.time();
    let range = text_range_p(p);
    // Character attributes with only a caret (no selected text) set the insertion style.
    if let Some(r) = range.clone().filter(|r| r.is_empty() && str_p(p, "text").is_none())
        && s.state.text_edit.as_ref().is_some_and(|e| e.layer == lid)
        && let Some(doc) = super::text_edit::layer_doc(s, lid)
        && doc.char_len() > 0
        && let Some(obj) = p.as_object()
        && let Some(e) = s.state.text_edit.as_mut()
    {
        let mut st = e.pending.clone().unwrap_or_else(|| doc.insertion_style(r.start));
        let mut any = false;
        for (k, v) in obj {
            any |= assembly_motion_keyframe::text_doc::apply_char_attr(&mut st, k, v).map_err(|m| bad("layer.setText", m))?;
        }
        if any {
            e.pending = Some(st);
        }
        s.bump();
    }
    s.edit("Edit Text", merge_p(p), |proj, _| {
        let l = layer_mut(proj, cid, lid)?;
        let lt = l.layer_time(t);
        let pr = l.props.prop_mut("text/sourceText").ok_or_else(|| bad("layer.setText", "not a text layer"))?;
        let mut doc = match pr.value_at(lt) {
            KV::Text(d) => *d,
            KV::Str(t) => TextDoc::plain(&t),
            _ => TextDoc::default(),
        };
        apply_text_params("layer.setText", p, &mut doc, range.clone())?;
        pr.set_value_at(lt, KV::Text(Box::new(doc.clone())));
        if let Some(first) = doc.text.lines().next()
            && str_p(p, "text").is_some()
            && !first.is_empty()
            && (l.name.starts_with("Text") || l.name.is_empty())
        {
            l.name = first.chars().take(40).collect();
        }
        Ok(())
    })?;
    Ok(Value::Null)
}

/// Convert to Point Text / Convert to Paragraph Text: every Source Text value is converted
/// (`assembly_motion_text::convert`); characters stay where they are on screen. Paragraph → point
/// moves the Anchor Point (every key) by the layout shift `d`, and the layer's masks and its
/// child layers' Position / Point of Interest by `-d` (every key), which keeps the frame
/// identical. Not compensated: expressions, and effect points in layer space.
fn convert_text(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "layer.convertText";
    let (cid, lid) = layer_p(s, p, CMD)?;
    let t = s.time();
    let to = str_p(p, "to").map(str::to_string);
    s.edit("Convert Text", None, |proj, _| {
        let l = layer_mut(proj, cid, lid)?;
        let lt = l.layer_time(t);
        let pr = l.props.prop_mut("text/sourceText").ok_or_else(|| bad(CMD, "not a text layer"))?;
        let doc = match pr.value_at(lt) {
            KV::Text(d) => *d,
            KV::Str(t) => TextDoc::plain(&t),
            _ => TextDoc::default(),
        };
        let to_point = match to.as_deref() {
            Some("point") => true,
            Some("paragraph") => false,
            None => doc.box_size.is_some(),
            Some(o) => return Err(bad(CMD, format!("to: expected point or paragraph, got {o}"))),
        };
        let shift = if to_point { assembly_motion_text::convert::to_point(&doc).map_or([0.0; 2], |c| c.1) } else { [0.0; 2] };
        let convert = |v: &mut KV| {
            let d = match v {
                KV::Text(d) => (**d).clone(),
                KV::Str(t) => TextDoc::plain(t),
                _ => return,
            };
            let new = if to_point { assembly_motion_text::convert::to_point(&d).map(|c| c.0) } else { assembly_motion_text::convert::to_paragraph(&d) };
            if let Some(new) = new {
                *v = KV::Text(Box::new(new));
            }
        };
        convert(&mut pr.value);
        for k in &mut pr.keys {
            convert(&mut k.value);
        }
        if shift == [0.0; 2] {
            return Ok(());
        }
        let back = [-shift[0], -shift[1]];
        // The layer's matrix gains a translation by `shift` (in layer space): the anchor and the
        // content absorb it; masks and children take the opposite move so they stay put.
        if let Some(a) = l.transform_mut().and_then(|tr| tr.get_mut("anchor")) {
            move_points(a, back);
        }
        if let Some(masks) = l.props.sub_mut("masks") {
            for n in &mut masks.children {
                if let assembly_motion_project::Node::Group(g) = n
                    && let Some(pr) = g.get_mut("path")
                {
                    move_points(pr, back);
                }
            }
        }
        let comp = proj.comp_mut(cid).ok_or(EngineError::NoComp)?;
        for child in comp.layers.iter_mut().filter(|c| c.parent == Some(lid)) {
            let Some(tr) = child.transform_mut() else { continue };
            for (m, d) in [("position", back), ("poi", back), ("positionX", [back[0], 0.0]), ("positionY", [back[1], 0.0])] {
                if let Some(pr) = tr.get_mut(m) {
                    move_points(pr, d);
                }
            }
        }
        Ok(())
    })?;
    Ok(Value::Null)
}

/// Move a point property (static value and every key) by `d`: Vec2/Vec3 points, mask paths'
/// vertices, and a scalar (one separated dimension) by `d[0]`.
fn move_points(pr: &mut assembly_motion_project::Property, d: [f64; 2]) {
    let move_by = |v: &mut KV| match v {
        KV::Vec3(a) => {
            a[0] += d[0];
            a[1] += d[1];
        }
        KV::Vec2(a) => {
            a[0] += d[0];
            a[1] += d[1];
        }
        KV::Scalar(x) => *x += d[0],
        KV::Path(sp) => {
            for v in &mut sp.vertices {
                v[0] += d[0];
                v[1] += d[1];
            }
        }
        _ => {}
    };
    move_by(&mut pr.value);
    for k in &mut pr.keys {
        move_by(&mut k.value);
    }
}

/// Set a layer's Position at layer time `lt` to `f(current)`: X/Y/Z Position when its dimensions
/// are separated.
pub(crate) fn update_position(tr: &mut PropGroup, lt: Tick, f: impl Fn([f64; 3]) -> [f64; 3]) {
    const SEPARATE: [&str; 3] = ["positionX", "positionY", "positionZ"];
    if tr.get("positionX").is_some() {
        let v = f(SEPARATE.map(|m| tr.get(m).map(|p| p.value_at(lt).as_f64()).unwrap_or(0.0)));
        for (m, x) in SEPARATE.iter().zip(v) {
            if let Some(pr) = tr.get_mut(m) {
                pr.set_value_at(lt, KV::Scalar(x));
            }
        }
    } else if let Some(pr) = tr.get_mut("position") {
        let v = f(pr.value_at(lt).as_vec3());
        pr.set_value_at(lt, KV::Vec3(v));
    }
}

fn transform_op(s: &mut Session, p: &Value) -> Result<Value> {
    let (cid, ids) = layers_p(s, p)?;
    let ids = unlocked(s, cid, ids, "layer.transform")?;
    let op = str_p(p, "op").unwrap_or("reset").to_string();
    let comp = s.project.comp(cid).ok_or(EngineError::NoComp)?.clone();
    let t = s.time();
    let sizes: Vec<(LayerId, (u32, u32))> =
        comp.layers.iter().filter(|l| ids.contains(&l.id)).map(|l| (l.id, assembly_motion_render::source_size(&s.project, l))).collect();
    s.edit("Transform", None, |proj, _| {
        for (lid, (w, h)) in &sizes {
            let l = layer_mut(proj, cid, *lid)?;
            let lt = l.layer_time(t);
            let (cw, ch) = (comp.width as f64, comp.height as f64);
            let (w, h) = (*w as f64, *h as f64);
            let Some(tr) = l.transform_mut() else { continue };
            let set = |tr: &mut PropGroup, m: &str, v: KV| {
                if let Some(pr) = tr.get_mut(m) {
                    pr.set_value_at(lt, v);
                }
            };
            match op.as_str() {
                "reset" => {
                    set(tr, "anchor", KV::Vec3([w / 2.0, h / 2.0, 0.0]));
                    update_position(tr, lt, |_| [cw / 2.0, ch / 2.0, 0.0]);
                    set(tr, "scale", KV::Vec3([100.0; 3]));
                    set(tr, "rotation", KV::Scalar(0.0));
                    set(tr, "rotationX", KV::Scalar(0.0));
                    set(tr, "rotationY", KV::Scalar(0.0));
                    set(tr, "orientation", KV::Vec3([0.0; 3]));
                    set(tr, "opacity", KV::Scalar(100.0));
                }
                // Centred in the frame; a 3D layer keeps its depth.
                "center" => update_position(tr, lt, |p| [cw / 2.0, ch / 2.0, p[2]]),
                "fit" | "fitWidth" | "fitHeight" if w > 0.0 && h > 0.0 => {
                    let (sx, sy) = match op.as_str() {
                        "fitWidth" => (cw / w, cw / w),
                        "fitHeight" => (ch / h, ch / h),
                        _ => (cw / w, ch / h),
                    };
                    // The reference motion graphics app 22.6 (oracle canvas.jsx): the anchor point and depth stay, Rotation resets
                    // to 0 and the content is centred in the comp.
                    let sz = tr.get("scale").map(|p| p.value_at(lt).as_vec3()[2]).unwrap_or(100.0);
                    let a = tr.get("anchor").map(|p| p.value_at(lt).as_vec3()).unwrap_or([w / 2.0, h / 2.0, 0.0]);
                    set(tr, "scale", KV::Vec3([sx * 100.0, sy * 100.0, sz]));
                    set(tr, "rotation", KV::Scalar(0.0));
                    update_position(tr, lt, |p| [cw / 2.0 - (w / 2.0 - a[0]) * sx, ch / 2.0 - (h / 2.0 - a[1]) * sy, p[2]]);
                }
                "flipH" | "flipV" => {
                    let cur = tr.get("scale").map(|p| p.value_at(lt).as_vec3()).unwrap_or([100.0; 3]);
                    let v = if op == "flipH" { [-cur[0], cur[1], cur[2]] } else { [cur[0], -cur[1], cur[2]] };
                    set(tr, "scale", KV::Vec3(v));
                }
                _ => {}
            }
        }
        Ok(())
    })?;
    Ok(Value::Null)
}

/// Layer ▸ Layer Settings: cameras and lights open their own settings; solids (and adjustment
/// layers, which are solids) edit their Solid Settings. With `affectAll: false`, a solid other
/// layers also use is copied into a new solid for this layer instead of being changed for all of
/// them (the reference motion graphics app' "Affect all layers that use this solid"). `name` renames the layer and
/// its solid.
fn layer_settings(s: &mut Session, p: &Value) -> Result<Value> {
    let (cid, lid) = layer_p(s, p, "layer.settings")?;
    // Cameras and lights open their own settings (Camera Settings / Light Settings).
    match s.project.comp(cid).and_then(|c| c.layer(lid)).map(|l| l.source.clone()) {
        Some(LayerSource::Camera) => return s.execute("layer.cameraSettings", with_layer(p, lid)),
        Some(LayerSource::Light { .. }) => return s.execute("layer.lightSettings", with_layer(p, lid)),
        _ => {}
    }
    let color = color_p(p, "color");
    let w = p.get("width").and_then(Value::as_u64).map(|v| v.max(1) as u32);
    let h = p.get("height").and_then(Value::as_u64).map(|v| v.max(1) as u32);
    let pixel_aspect = pixel_aspect_p(p)?;
    let name = str_p(p, "name").map(str::trim).filter(|n| !n.is_empty()).map(str::to_string);
    let affect_all = p.get("affectAll").and_then(Value::as_bool).unwrap_or(true);
    let solid = s.edit("Layer Settings", None, |proj, _| {
        let src = layer_mut(proj, cid, lid)?.source.clone();
        if let Some(n) = &name {
            layer_mut(proj, cid, lid)?.name = n.clone();
        }
        let LayerSource::Solid { item } = src else { return Ok(None) };
        let shared = proj.comps().flat_map(|(_, c)| &c.layers).filter(|l| l.source == src).count() > 1;
        let target = if shared && !affect_all {
            // This layer gets its own copy of the solid.
            let it = proj.item(item).ok_or_else(|| bad("layer.settings", "the layer's solid is missing"))?.clone();
            let copy = proj.add_item(name.as_deref().unwrap_or(&it.name), it.label, it.parent, it.kind);
            layer_mut(proj, cid, lid)?.source = LayerSource::Solid { item: copy };
            copy
        } else {
            item
        };
        let it = proj.item_mut(target).ok_or_else(|| bad("layer.settings", "the layer's solid is missing"))?;
        if let Some(n) = &name {
            it.name = n.clone();
        }
        let mut resized = None;
        if let ItemKind::Solid(so) = &mut it.kind {
            let from = (so.width, so.height);
            so.color = color.unwrap_or(so.color);
            so.width = w.unwrap_or(so.width);
            so.height = h.unwrap_or(so.height);
            so.pixel_aspect = pixel_aspect.unwrap_or(so.pixel_aspect);
            resized = Some((from, (so.width, so.height)));
        }
        if let Some((from, to)) = resized {
            rescale_users(proj, target, from, to);
        }
        Ok(Some(target))
    })?;
    Ok(match solid {
        Some(item) => json!({"layer": lid.0, "solid": item.0}),
        None => json!({"layer": lid.0}),
    })
}

/// The reference motion graphics app scales a layer's anchor point with its source when the source's size changes
/// (Solid Settings, Replace Source): anchor (2, 3) on a 10x10 solid becomes (4, 1.8) at 20x6
/// (the reference motion graphics app oracle, tests_ae_complyr `settings2` / `replace2`).
// ponytail: spatial tangents of keyed anchors are left as they are.
fn scale_anchor(l: &mut Layer, from: (u32, u32), to: (u32, u32)) {
    if from.0 == 0 || from.1 == 0 || to.0 == 0 || to.1 == 0 || from == to {
        return;
    }
    let (sx, sy) = (to.0 as f64 / from.0 as f64, to.1 as f64 / from.1 as f64);
    let Some(a) = l.props.prop_mut("transform/anchor") else { return };
    let f = |v: &KV| {
        let mut c = v.components();
        if c.len() >= 2 {
            c[0] *= sx;
            c[1] *= sy;
        }
        v.with_components(&c)
    };
    a.value = f(&a.value);
    for k in &mut a.keys {
        k.value = f(&k.value);
    }
}

/// Every layer (all comps) whose source is `item`: rescale anchors after a size change.
fn rescale_users(proj: &mut Project, item: ItemId, from: (u32, u32), to: (u32, u32)) {
    let users: Vec<ItemId> = proj.comps().filter(|(_, c)| c.layers.iter().any(|l| l.source.item() == Some(item))).map(|(id, _)| *id).collect();
    for cid in users {
        if let Some(c) = proj.comp_mut(cid) {
            for l in c.layers.iter_mut().filter(|l| l.source.item() == Some(item)) {
                scale_anchor(l, from, to);
            }
        }
    }
}

/// Layer ▸ Replace Source (Alt-drag a project item onto a layer): the layers keep their
/// transform, effects, masks, timing and switches; the anchor scales with the source size and a
/// layer that was never renamed takes the new source's name (the reference motion graphics app oracle, `replace`, `replace2`).
fn replace_source(s: &mut Session, p: &Value) -> Result<Value> {
    let c = "layer.replaceSource";
    let (cid, ids) = layers_p(s, p)?;
    if ids.is_empty() {
        return Err(bad(c, "no layers"));
    }
    let item = match p.get("item") {
        Some(Value::Number(n)) => n.as_u64().map(ItemId).filter(|i| s.project.item(*i).is_some()),
        Some(Value::String(name)) => s.project.find_by_name(name).map(|i| i.id),
        _ => s.state.project_selection.first().copied(),
    }
    .ok_or_else(|| bad(c, "missing or unknown `item`"))?;
    let it = s.project.item(item).ok_or_else(|| bad(c, "no such item"))?.clone();
    let src = match &it.kind {
        ItemKind::Comp(_) if s.project.comp_contains(item, cid) => return Err(bad(c, "a composition can't contain itself")),
        ItemKind::Comp(_) => LayerSource::Comp { item },
        ItemKind::Solid(_) => LayerSource::Solid { item },
        ItemKind::Footage(f) if matches!(f.kind, assembly_motion_project::FootageKind::Data | assembly_motion_project::FootageKind::Model) => {
            return Err(bad(c, "data and 3D model files can't replace a layer source"));
        }
        ItemKind::Footage(_) => LayerSource::Footage { item },
        ItemKind::Folder => return Err(bad(c, "folders can't be layers")),
    };
    let to = it.dimensions().unwrap_or((0, 0));
    s.edit("Replace Source", None, |proj, _| {
        for lid in &ids {
            let old = proj.comp(cid).and_then(|c| c.layer(*lid)).ok_or(EngineError::NoComp)?.clone();
            let Some(old_item) = old.source.item() else { return Err(bad(c, "only footage, solid and precomp layers have a source")) };
            let from = assembly_motion_render::source_size(proj, &old);
            let old_name = proj.item(old_item).map(|i| i.name.clone());
            let l = layer_mut(proj, cid, *lid)?;
            if old_name.as_deref() == Some(l.name.as_str()) {
                l.name = it.name.clone();
            }
            l.source = src.clone();
            scale_anchor(l, from, to);
        }
        Ok(())
    })?;
    Ok(json!({"layers": ids.iter().map(|l| l.0).collect::<Vec<_>>(), "item": item.0}))
}

/// Layer Settings applies to solids (and adjustment layers), nulls, cameras and lights.
fn has_layer_settings(s: &Session) -> std::result::Result<(), String> {
    has_layers(s)?;
    let l = s.active_comp().zip(s.state.selected_layers.first()).and_then(|(c, l)| c.layer(*l)).ok_or("select a layer first")?;
    match l.source {
        LayerSource::Solid { .. } | LayerSource::Null | LayerSource::Camera | LayerSource::Light { .. } => Ok(()),
        _ => Err("this kind of layer has no settings".into()),
    }
}

fn with_layer(p: &Value, lid: LayerId) -> Value {
    let mut p = if p.is_object() { p.clone() } else { json!({}) };
    p["layer"] = json!(lid.0);
    p
}

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            "layer.newText",
            "Text",
            ["Layer", "New"],
            Some("Cmd+Alt+Shift+T"),
            "{text?, name? (layer name; default the text), position? [x,y], box? [x,y,w,h] (paragraph text, comp space), vertical?, edit? (start editing), font?, style?, size?, fill?, stroke?, applyFill?, applyStroke?, strokeWidth?, tracking?, leading?, baselineShift?, hScale?, vScale?, tsume?, fauxBold?, fauxItalic?, allCaps?, smallCaps?, baseline?, superscript?, subscript?, kerning?, ligatures?, justify?, indentLeft?, indentRight?, indentFirst?, spaceBefore?, spaceAfter?, direction?, composer?, hangingPunctuation?, strokeOverFill?, lineJoin?: miter|round|bevel} (attributes as layer.setText)",
            has_comp,
            new_text
        ),
        cmd!("layer.newSolid", "Solid...", ["Layer", "New"], Some("Cmd+Y"), "{name?, color? #hex|[r,g,b], width?, height?, pixelAspect?}", has_comp, new_solid),
        cmd!(
            "layer.replaceSource",
            "Replace Source",
            [],
            None,
            "{layer?|layers?, item: id|name (default: Project panel selection)} keeps the layer's attributes; anchor scales with the source size",
            has_layers,
            replace_source
        ),
        cmd!("layer.newNull", "Null Object", ["Layer", "New"], Some("Cmd+Alt+Shift+Y"), "{name?}", has_comp, new_null),
        cmd!(
            "layer.newShape",
            "Shape Layer",
            ["Layer", "New"],
            None,
            "{kind?: rect|rounded|ellipse|star|polygon|none, name?, size?, fill?: color|false (false = no Fill, outline only: needs stroke; strokeWidth default 2), stroke?, strokeWidth?, position?}",
            has_comp,
            new_shape
        ),
        cmd!(
            "layer.newGrid",
            "New Grid",
            [],
            None,
            "{rows: 1–64, cols: 1–64, name? (\"Grid\"), cell?: [w,h]|n (100), gap?: [x,y]|n (0), position?: grid centre (comp centre), kind?: rect|rounded|ellipse, fill?: color | [colors] (repeats in reading order) | [[colors], …] (rows, tiled as a pattern) | false, stroke?, strokeWidth?, per?: row|col|cell|grid (default row: one shape layer per row, `{name} row 1`; col `{name} col 1`; cell `{name} cell r1c1`; grid `{name}`), text?: [values] (reading order) | [[values], …] (rows), textSize? (cell height × 0.4), textFill? (#ffffff), font?, style?, textOffset?: [dx,dy]} → {shapes: [layer], texts: [layer]}; cell texts are text layers `{name} r1c1`; a list is cols: 1; one undo step",
            has_comp,
            new_grid
        ),
        cmd!("layer.newAdjustment", "Adjustment Layer", ["Layer", "New"], Some("Cmd+Alt+Y"), "{name?}", has_comp, new_adjustment),
        cmd!(
            "layer.settings",
            "Layer Settings...",
            ["Layer"],
            Some("Cmd+Shift+Y"),
            "{layer?, name?, color?, width?, height?, pixelAspect?, affectAll?: bool (default true; false gives this layer its own copy of a solid other layers use)} → {layer, solid?}",
            has_layer_settings,
            layer_settings
        ),
        cmd!("layer.addItem", "Add Footage to Comp", ["File"], Some("Cmd+/"), "{item: id|name, time?, duration? (s, for a still)}", has_comp, add_item),
        cmd!("layer.select", "Select Layers", [], None, "{layers: [id|name|#n], add?, toggle?}", has_comp, select),
        cmd!("layer.selectNext", "Select Next Layer", [], Some("Cmd+ArrowDown"), "{add?}", has_comp, select_next),
        cmd!("layer.selectPrevious", "Select Previous Layer", [], Some("Cmd+ArrowUp"), "{add?}", has_comp, select_prev),
        cmd!(
            "layer.setSwitch",
            "Layer Switch",
            [],
            None,
            "{layers?, switch: video|audio|solo|lock|shy|collapse|quality|fx|frameBlend|motionBlur|adjustment|threeD|guide|preserveTransparency, value?}",
            has_layers,
            set_switch
        ),
        cmd!("layer.rename", "Rename", [], Some("Enter"), "{layer?, name}", has_layers, rename),
        cmd!("layer.setComment", "Layer Comment", [], None, "{layers?, comment}", has_layers, set_comment),
        cmd!("layer.setBlendMode", "Blending Mode", [], None, "{layers?, mode?: Normal|Multiply|Screen|…, step?: ±1}", has_layers, blend),
        cmd!(
            "layer.setTrackMatte",
            "Track Matte",
            [],
            None,
            "{layer?, matte: layer|null, kind?: alpha|alphaInverted|luma|lumaInverted}",
            has_layers,
            track_matte
        ),
        cmd!("layer.setParent", "Parent", [], None, "{layers?, parent: layer|null, compensate?: boolean}", has_layers, set_parent),
        cmd!(
            "layer.timing",
            "Layer Timing",
            [],
            None,
            "{layers?, op?: moveInToTime|moveOutToTime|trimInToTime|trimOutToTime, delta?, start?, in?, out?, merge?}",
            has_layers,
            timing
        ),
        cmd!("layer.slip", "Slip Edit", [], None, "{layers?, delta? (seconds) | frames?, merge?}", has_layers, slip),
        cmd!("layer.slipBack", "Slip Edit 1 Frame Earlier", [], Some("Alt+PageUp"), "{layers?}", has_layers, |s, p| {
            let mut p = p.clone();
            p["frames"] = json!(-1);
            slip(s, &p)
        }),
        cmd!("layer.slipForward", "Slip Edit 1 Frame Later", [], Some("Alt+PageDown"), "{layers?}", has_layers, |s, p| {
            let mut p = p.clone();
            p["frames"] = json!(1);
            slip(s, &p)
        }),
        cmd!("layer.arrange", "Arrange", ["Layer", "Arrange"], None, "{layers?, to: front|forward|backward|back, index?, above?: layer}", has_layers, arrange),
        cmd!(
            "layer.precompose",
            "Pre-compose...",
            ["Layer"],
            Some("Cmd+Shift+C"),
            "{layers?, name?, mode?: move|leave, adjustDuration?, open?}",
            has_layers,
            precompose
        ),
        cmd!(
            "layer.addMask",
            "New Mask",
            ["Layer", "Mask"],
            Some("Cmd+Shift+N"),
            "{layer?, shape?: rect|ellipse, rect? [x,y,w,h], mode?}",
            has_layers,
            add_mask
        ),
        cmd!("layer.setMask", "Mask Mode", [], None, "{layer?, mask: index|uid|name, mode?, inverted?}", has_layers, mask_props),
        cmd!(
            "layer.addShapeItem",
            "Add (Shape)",
            [],
            None,
            "{layer?, kind: group|rect|ellipse|star|polygon|fill|stroke|gfill|trim|repeater|round|offset|pucker|twist|zigzag|wiggle|wiggleTransform|merge, group?: uid|path} → {uid, path}",
            has_layers,
            add_shape_item
        ),
        cmd!(
            "layer.setText",
            "Edit Text",
            [],
            None,
            "{layer?, range?: [start, end] (characters; default all), text?, font?, style?, size?, fill?, stroke?, applyFill?, applyStroke?, strokeWidth?, tracking?, leading?: px|\"auto\", baselineShift? px, hScale? %, vScale? %, tsume? %, fauxBold?, fauxItalic?, allCaps?, smallCaps?, baseline?: normal|superscript|subscript, superscript?, subscript?, kerning?: metrics|optical|number, ligatures?, OpenType: discretionaryLigatures?, contextualAlternates?, stylisticAlternates?, stylisticSets?: [1–20], ss01…ss20?, swash?, titling?, ordinals?, fractions?, allSmallCaps?, figureStyle?: default|lining|oldStyle, figureWidth?: default|proportional|tabular, figures?, variations?: {tag: value} (variable font axes; null resets), justify?: left|center|right|justifyLeft|justifyCenter|justifyRight|justifyAll, indentLeft?, indentRight?, indentFirst?, spaceBefore?, spaceAfter?, direction?: ltr|rtl, composer?: everyLine|singleLine, hangingPunctuation?, strokeOverFill?, lineJoin?: miter|round|bevel (stroke corners), box?: [x,y,w,h]|null (layer space), vertical?}",
            has_layers,
            set_text
        ),
        cmd!(
            "layer.convertText",
            "Convert Text",
            [],
            None,
            "{layer?, to?: point|paragraph (default: the other kind)} Convert to Point Text / Convert to Paragraph Text; characters stay in place (paragraph → point breaks wrapped lines and deletes overflowing text)",
            has_layers,
            convert_text
        ),
        cmd!(
            "layer.transform",
            "Transform",
            ["Layer", "Transform"],
            None,
            "{layers?, op: reset|center|fit|fitWidth|fitHeight|flipH|flipV}",
            has_layers,
            transform_op
        ),
    ]
}

#[allow(dead_code)]
fn unused(_: &Comp) {}
