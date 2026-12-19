//! Convert to Motion Graphic: The reference editor graphic clip (text / shape layers stored as effect
//! instances on the clip) rebuilt in place as a native composition, as one undo step. The clip
//! keeps its track, start, duration, source in point, Motion / Opacity and clip effects; only the
//! graphic layers move into the composition. Everything that has no native equivalent is listed
//! in the result (`unmapped`) and the status message, never dropped silently.
//!
//! Opening a project runs the same conversion on every the reference editor graphic ([`convert_project`]):
//! The reference editor graphic kind is gone (product decision, 2026-11-03), old titles become native graphics that
//! look the same (strokes, gradients, Pen paths, pins, roll / crawl, Responsive Design - Time,
//! footage and Mask with Text / Shape included; `converted_old_graphics_look_the_same` compares
//! the pictures).
use std::sync::Arc;

use assembly_media::{Generator, MediaSource};
use assembly_motion_engine as ec;
use assembly_project::graphic::{self, LayerContent, LayerSpec, eval_layer, layer_display_name, layer_indices};
use assembly_project::{
    ClipId, EffectInstance, Interpolation, ItemId, ItemKind, Label, MediaClip, MediaRef, Param, ParamValue, PodcastGraphic, Project, TrackItem,
};
use assembly_time::Tick;
use serde_json::{Value, json};

use crate::commands::bad;
use crate::{EngineError, Result, Session};

pub(crate) const ID: &str = "graphics.convertToMotionGraphic";

/// The reference editor graphic clip a conversion acts on: `clip`, else the selected / playhead graphic.
pub(crate) fn has_premiere_graphic(s: &Session) -> std::result::Result<(), String> {
    crate::commands::has_seq(s)?;
    crate::graphics::target_clip(s, &Value::Null).map(|_| ()).ok_or_else(|| "select an old-style graphic clip".into())
}

/// One the reference editor key mapped to a native value.
struct K {
    t: Tick,
    v: ec::keyframe::Value,
    interp: Interpolation,
    in_inf: f64,
    out_inf: f64,
}

/// The reference editor keys → native keys. The reference editor eases are flat (zero-speed) handles with an influence;
/// the nearest native form is a Bezier side with speed 0 and that influence. Spatial paths stay
/// straight, as the reference editor draws them. Auto / continuous Bezier become plain eased Bezier.
fn native_keys(ks: &[K], spatial: bool) -> Vec<ec::keyframe::Keyframe> {
    use ec::keyframe::{Ease, Interp};
    let mut out: Vec<ec::keyframe::Keyframe> = ks
        .iter()
        .map(|k| {
            let mut n = ec::keyframe::Keyframe::new(ec::time::Tick(k.t.0), k.v.clone());
            n.spatial_auto = false;
            n
        })
        .collect();
    for i in 0..ks.len().saturating_sub(1) {
        let (a, b) = (&ks[i], &ks[i + 1]);
        let n = if spatial { 1 } else { a.v.dims().max(1) };
        if a.interp == Interpolation::Hold {
            out[i].out_interp = Interp::Hold;
            continue;
        }
        let eased = |i: Interpolation| matches!(i, Interpolation::Bezier | Interpolation::AutoBezier | Interpolation::ContinuousBezier);
        if eased(a.interp) || a.interp == Interpolation::EaseOut {
            out[i].out_interp = Interp::Bezier;
            out[i].out_ease = vec![Ease { speed: 0.0, influence: a.out_inf.clamp(0.01, 1.0) }; n];
        }
        if eased(b.interp) || b.interp == Interpolation::EaseIn || matches!(a.interp, Interpolation::Bezier | Interpolation::ContinuousBezier) {
            out[i + 1].in_interp = Interp::Bezier;
            out[i + 1].in_ease = vec![Ease { speed: 0.0, influence: b.in_inf.clamp(0.01, 1.0) }; n];
        }
    }
    out
}

fn param(e: &EffectInstance, id: &str) -> Param {
    e.params.get(id).cloned().unwrap_or_else(|| {
        Param::new(assembly_project::find_effect(&e.effect).and_then(|d| d.param(id)).map(|d| d.default.clone()).unwrap_or(ParamValue::Float(0.0)))
    })
}

fn keys_of(p: &Param, map: &dyn Fn(&ParamValue) -> ec::keyframe::Value, rt: &dyn Fn(Tick) -> Tick) -> Vec<K> {
    p.keyframes.iter().map(|k| K { t: rt(k.time), v: map(&k.value), interp: k.interp, in_inf: k.in_influence, out_inf: k.out_influence }).collect()
}

/// Set a native property from its static value and keys.
fn put(prop: Option<&mut ec::project::Property>, value: ec::keyframe::Value, keys: Vec<K>) {
    let Some(prop) = prop else { return };
    prop.keys = native_keys(&keys, prop.spatial);
    prop.value = keys.first().map_or(value, |k| k.v.clone());
}

fn rgb(c: [f32; 4]) -> ec::keyframe::Value {
    ec::keyframe::Value::Color([c[0] as f64, c[1] as f64, c[2] as f64, 1.0])
}

/// The first property `prop` of the first group `group` below `g` (depth first).
fn find_prop<'a>(g: &'a mut ec::project::PropGroup, group: &str, prop: &str) -> Option<&'a mut ec::project::Property> {
    for c in &mut g.children {
        if let ec::project::Node::Group(sub) = c {
            if sub.match_id == group {
                return sub.get_mut(prop);
            }
            if let Some(p) = find_prop(sub, group, prop) {
                return Some(p);
            }
        }
    }
    None
}

/// The shape group's contents (fill / stroke items), for reordering.
fn shape_items(l: &mut ec::project::Layer) -> Option<&mut ec::project::PropGroup> {
    l.props.sub_mut("contents")?.children.iter_mut().find_map(|c| match c {
        ec::project::Node::Group(g) if g.match_id == "group" => g.sub_mut("contents"),
        _ => None,
    })
}

fn ec_run(s: &mut ec::Session, id: &str, p: Value) -> Result<u64> {
    s.state.selected_layers.clear();
    let r = s.execute(id, p).map_err(|e| bad(ID, format!("{id}: {e}")))?;
    r["layer"].as_u64().ok_or_else(|| bad(ID, format!("{id} made no layer")))
}

/// Character-style runs → native per-character attributes (`layer.setText` with a range).
fn style_runs(work: &mut ec::Session, layer: u64, e: &EffectInstance, notes: &mut Vec<String>, name: &str) -> Result<()> {
    for r in e.layer.as_ref().map_or(&[][..], |x| &x.runs[..]) {
        let st = &r.style;
        let mut q = json!({"layer": layer, "range": [r.start, r.end]});
        if let Some(v) = &st.font {
            q["font"] = json!(v);
        }
        if let Some(v) = &st.font_style {
            q["style"] = json!(v);
        }
        if let Some(v) = st.size {
            q["size"] = json!(v);
        }
        if let Some(c) = st.fill {
            q["fill"] = json!([c[0], c[1], c[2]]);
        }
        for (k, v) in [("fauxBold", st.faux_bold), ("fauxItalic", st.faux_italic)] {
            if let Some(v) = v {
                q[k] = json!(v);
            }
        }
        if let Some(v) = st.tracking {
            q["tracking"] = json!(v);
        }
        if let Some(v) = st.baseline_shift {
            q["baselineShift"] = json!(v);
        }
        match st.caps {
            Some(1) => q["allCaps"] = json!(true),
            Some(2) => q["smallCaps"] = json!(true),
            Some(_) => q["allCaps"] = json!(false),
            None => {}
        }
        if st.underline == Some(true) {
            notes.push(format!("{name}: underlined characters (no native underline)"));
        }
        if q.as_object().is_some_and(|o| o.len() > 2) {
            work.execute("layer.setText", q).map_err(|e| bad(ID, format!("character styles: {e}")))?;
        }
    }
    Ok(())
}

const JUSTIFY: [&str; 4] = ["left", "center", "right", "justifyLeft"];

/// What [`make_layer`] made: the layer, layers to parent to it (background box, extra stroke
/// copies) and the layer the drop shadow goes on (the box when there is one: The reference editor shadows
/// the whole layer, box included).
struct Made {
    id: u64,
    children: Vec<u64>,
    shadow_on: u64,
    /// Footage / solid layers: (source size, the reference editor layer box it was stretched over).
    fit: Option<([f64; 2], [f64; 2])>,
}

fn layer_mut(work: &mut ec::Session, id: u64) -> Option<&mut ec::project::Layer> {
    let comp = work.state.active_comp?;
    Arc::make_mut(&mut work.project).comp_mut(comp).and_then(|c| c.layer_mut(ec::project::LayerId(id)))
}

/// A native text layer for `t` with the look `fill` / `stroke` (colour, width, type).
fn text_layer(
    work: &mut ec::Session,
    e: &EffectInstance,
    t: &graphic::TextProps,
    name: &str,
    fill: Option<[f32; 4]>,
    stroke: Option<([f32; 4], f32, u32)>,
    notes: &mut Vec<String>,
) -> Result<u64> {
    let mut q = json!({
        "text": t.text, "name": name, "size": t.size, "tracking": t.tracking, "baselineShift": t.baseline_shift,
        "fauxBold": t.faux_bold, "fauxItalic": t.faux_italic, "ligatures": t.ligatures, "vertical": t.vertical,
        "justify": JUSTIFY.get(t.align as usize).copied().unwrap_or("left"),
        "font": if t.font.is_empty() { assembly_text::fonts::DEFAULT_FAMILY } else { t.font.as_str() },
        "style": if t.style.is_empty() { "Regular" } else { t.style.as_str() },
    });
    if !t.kerning {
        q["kerning"] = json!(0);
    }
    match t.caps {
        1 => q["allCaps"] = json!(true),
        2 => q["smallCaps"] = json!(true),
        _ => {}
    }
    if t.leading != 0.0 {
        // The reference editor leading is added to the auto line height (about 120% of the size).
        q["leading"] = json!((t.size * 1.2 + t.leading).max(0.0));
    }
    match fill {
        Some(c) => q["fill"] = json!([c[0], c[1], c[2]]),
        None => q["applyFill"] = json!(false),
    }
    if let Some((c, w, kind)) = stroke {
        // A native text stroke is centred on the outline: an outer stroke of w is a 2w
        // stroke behind the fill; a centre stroke sits over the fill.
        q["stroke"] = json!([c[0], c[1], c[2]]);
        q["strokeWidth"] = json!(if kind == 1 { w } else { 2.0 * w });
        q["strokeOverFill"] = json!(kind != 0);
    }
    let id = ec_run(work, "layer.newText", q)?;
    style_runs(work, id, e, notes, name)?;
    if t.box_width > 0.0 && !t.vertical {
        let b = assembly_render::graphic_clip::text_layout(t).bounds;
        let h = (b[3].max(t.size) + t.size * 0.5) as f64;
        if let Some(ec::keyframe::Value::Text(doc)) = layer_mut(work, id).and_then(|l| l.props.prop_mut("text/sourceText")).map(|p| &mut p.value) {
            doc.box_size = Some([t.box_width as f64, h]);
            doc.box_pos = [0.0, 0.0];
        }
    }
    Ok(id)
}

/// The reference editor gradient (two stops across the layer box `lb`, see the renderer's
/// `over_mask_gradient`) as a native Gradient Fill. Elliptical radial gradients become circular.
fn gradient_fill(work: &mut ec::Session, c0: [f32; 4], g: &graphic::Gradient, lb: [f32; 4]) -> ec::project::PropGroup {
    let (cx, cy) = (((lb[0] + lb[2]) / 2.0) as f64, ((lb[1] + lb[3]) / 2.0) as f64);
    let (hw, hh) = ((((lb[2] - lb[0]) / 2.0) as f64).max(1e-3), (((lb[3] - lb[1]) / 2.0) as f64).max(1e-3));
    let (start, end) = if g.radial {
        ([cx, cy], [cx + hw.max(hh), cy])
    } else {
        let (ca, sa) = ((g.angle as f64).to_radians().cos(), (g.angle as f64).to_radians().sin());
        let reach = (hw * ca.abs() + hh * sa.abs()).max(1e-3);
        ([cx - ca * reach, cy - sa * reach], [cx + ca * reach, cy + sa * reach])
    };
    // The reference editor blends premultiplied linear light; native stops blend sRGB values, so nine stops
    // carry the linear-light curve.
    let lin = |c: f32| if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
    let srgb = |c: f32| if c <= 0.0031308 { c * 12.92 } else { 1.055 * c.max(0.0).powf(1.0 / 2.4) - 0.055 };
    let stop = |k: f32| {
        let a = c0[3] + (g.end[3] - c0[3]) * k;
        let ch = |n: usize| srgb(((lin(c0[n]) * c0[3]) * (1.0 - k) + lin(g.end[n]) * g.end[3] * k) / a.max(1e-6));
        ((k as f64, [ch(0), ch(1), ch(2), 1.0]), (k as f64, a))
    };
    let (colors, opacities) = (0..=8).map(|k| stop(k as f32 / 8.0)).unzip();
    let stops = ec::keyframe::Gradient { colors, opacities };
    let proj = Arc::make_mut(&mut work.project);
    let mut next = proj.next_id;
    let node = ec::project::build::shape_gradient_fill(&mut ec::project::build::Ids(&mut next), g.radial, start, end, stops);
    proj.next_id = next;
    node
}

/// The reference editor media layer as a native footage layer (a file) or solid (a Color Matte), starting
/// with the composition: the picture plays at the same time as it did in the old graphic. Other
/// generators (bars, leaders…) have no native footage; the graphic stays as it was.
fn media_layer(work: &mut ec::Session, pr: &Project, mp: &graphic::MediaProps, name: &str) -> Result<Made> {
    let clip = match pr.item(mp.item).map(|i| &i.kind) {
        Some(ItemKind::Media(m)) => m,
        _ => return Err(bad(ID, format!("{name}: the layer's media is not in the project"))),
    };
    let (id, src) = match (&clip.media, clip.info.video.as_ref().filter(|v| v.width > 0 && v.height > 0)) {
        (MediaRef::Generator(Generator::ColorMatte { color }), _) => {
            let (w, h) = (mp.size.0.round().max(1.0) as u32, mp.size.1.round().max(1.0) as u32);
            (ec_run(work, "layer.newSolid", json!({"name": name, "color": [color[0], color[1], color[2]], "width": w, "height": h}))?, [w as f64, h as f64])
        }
        (MediaRef::File { path }, Some(v)) => {
            let footage = ec::project::Footage {
                path: path.clone(),
                kind: if clip.info.kind == assembly_media::MediaKind::Still { ec::project::FootageKind::Still } else { ec::project::FootageKind::Video },
                width: v.width,
                height: v.height,
                has_video: true,
                frame_rate: ec::time::FrameRate::new(v.frame_rate.num, v.frame_rate.den),
                duration: ec::time::Tick(clip.info.duration.0),
                ..Default::default()
            };
            let item = Arc::make_mut(&mut work.project).add_item(name, ec::color::Label::None, None, ec::project::ItemKind::Footage(footage));
            (ec_run(work, "layer.addItem", json!({"item": item.0, "time": 0}))?, [v.width as f64, v.height as f64])
        }
        _ => return Err(bad(ID, format!("{name}: this kind of media has no motion graphic footage"))),
    };
    Ok(Made { id, children: Vec::new(), shadow_on: id, fit: Some((src, [mp.size.0 as f64, mp.size.1 as f64])) })
}

/// A footage / solid layer's anchor is in source pixels from its top-left corner, the reference editor
/// media layer's from the centre of its box `size` (the picture stretched over it): move the
/// anchor and fold the stretch into Scale, keys included.
fn fit_source(l: &mut ec::project::Layer, src: [f64; 2], size: [f64; 2]) {
    let k = [size[0] / src[0].max(1.0), size[1] / src[1].max(1.0)];
    let map = |p: Option<&mut ec::project::Property>, f: &dyn Fn([f64; 3]) -> [f64; 3]| {
        let Some(p) = p else { return };
        for v in std::iter::once(&mut p.value).chain(p.keys.iter_mut().map(|k| &mut k.value)) {
            if let ec::keyframe::Value::Vec3(a) = v {
                *a = f(*a);
            }
        }
    };
    map(l.props.prop_mut("transform/anchor"), &|a| [a[0] / k[0].max(1e-9) + src[0] / 2.0, a[1] / k[1].max(1e-9) + src[1] / 2.0, a[2]]);
    map(l.props.prop_mut("transform/scale"), &|s| [s[0] * k[0], s[1] * k[1], s[2]]);
}

/// Create the native layer(s) for the reference editor layer `e` (its content and look; transform comes later).
fn make_layer(work: &mut ec::Session, pr: &Project, e: &EffectInstance, spec: &LayerSpec, name: &str, notes: &mut Vec<String>) -> Result<Made> {
    let ap = &spec.appearance;
    if let Some(sh) = &ap.shadow
        && sh.size > 0.0
    {
        notes.push(format!("{name}: shadow size (spread)"));
    }
    if ap.strokes.iter().any(|s| s.2 == 2) {
        notes.push(format!("{name}: inner stroke (drawn as a centred stroke)"));
    }
    let stroke = ap.strokes.first().copied();
    match &spec.content {
        LayerContent::Media(mp) => media_layer(work, pr, mp, name),
        LayerContent::Text(t) => {
            let mut children = Vec::new();
            // The background box: a rounded rectangle behind the text, parented to it.
            if let Some((c, pad, radius)) = ap.background {
                let b = assembly_render::graphic_clip::layer_local_bounds(spec);
                let size = [(b[2] - b[0]) as f64 + 2.0 * pad as f64, (b[3] - b[1]) as f64 + 2.0 * pad as f64];
                let id = ec_run(work, "layer.newShape", json!({"kind":"rect","size":size,"name":format!("{name} Box")}))?;
                let centre = [((b[0] + b[2]) / 2.0) as f64, ((b[1] + b[3]) / 2.0) as f64];
                if let Some(l) = layer_mut(work, id) {
                    if let Some(p) = find_prop(&mut l.props, "rect", "roundness") {
                        p.value = ec::keyframe::Value::Scalar(radius as f64);
                    }
                    if let Some(p) = find_prop(&mut l.props, "fill", "color") {
                        p.value = rgb(c);
                    }
                    if let Some(p) = find_prop(&mut l.props, "fill", "opacity") {
                        p.value = ec::keyframe::Value::Scalar(c[3] as f64 * 100.0);
                    }
                    if let Some(p) = l.props.prop_mut("transform/position") {
                        p.value = ec::keyframe::Value::Vec3([centre[0], centre[1], 0.0]);
                    }
                }
                if param(e, "opacity").is_animated() {
                    notes.push(format!("{name}: the background box does not follow the text's opacity keys"));
                }
                children.push(id);
            }
            // Strokes after the first: unfilled copies of the text behind it (outermost lowest).
            for (k, s) in ap.strokes.iter().enumerate().skip(1).rev() {
                let id = text_layer(work, e, t, &format!("{name} Stroke {}", k + 1), None, Some(*s), &mut Vec::new())?;
                if let Some(p) = layer_mut(work, id).and_then(|l| l.props.prop_mut("transform/position")) {
                    p.value = ec::keyframe::Value::Vec3([0.0, 0.0, 0.0]);
                }
                children.push(id);
            }
            if ap.gradient.is_some() {
                notes.push(format!("{name}: gradient text fill (drawn in the start colour)"));
            }
            if t.underline {
                notes.push(format!("{name}: underline (no native underline)"));
            }
            if t.script != 0 {
                notes.push(format!("{name}: superscript / subscript"));
            }
            let id = text_layer(work, e, t, name, ap.fill, stroke, notes)?;
            let shadow_on = children.first().copied().unwrap_or(id);
            Ok(Made { id, children, shadow_on, fit: None })
        }
        LayerContent::Shape(sh) => {
            let (w, h) = (sh.size.0 as f64, sh.size.1 as f64);
            // Closed outlines: an outer stroke of w is a 2w centred stroke under the fill. An
            // open Pen path's strokes are centred on its line.
            let closed = sh.shape != 3 || sh.closed;
            let width = |(_, w, kind): ([f32; 4], f32, u32)| if kind == 1 || !closed { w as f64 } else { 2.0 * w as f64 };
            let first_width = stroke.map_or(0.0, width);
            let id = match sh.shape {
                0 | 1 => ec_run(
                    work,
                    "layer.newShape",
                    json!({"kind": if sh.shape == 0 { "rect" } else { "ellipse" }, "size": [w, h], "name": name, "strokeWidth": first_width}),
                )?,
                _ => {
                    // Polygons and paths become a bezier path with the same corners (and the Pen's handles).
                    let (pts, handles): (Vec<[f64; 2]>, &[[f32; 2]]) = if sh.shape == 2 {
                        let n = sh.sides.max(3);
                        let pts = (0..n)
                            .map(|i| {
                                let a = std::f64::consts::TAU * i as f64 / n as f64 - std::f64::consts::FRAC_PI_2;
                                [a.cos() * w / 2.0, a.sin() * h / 2.0]
                            })
                            .collect();
                        (pts, &[])
                    } else {
                        (sh.points.iter().map(|p| [p[0] as f64, p[1] as f64]).collect(), &sh.handles)
                    };
                    if pts.len() < if closed { 3 } else { 2 } {
                        return Err(bad(ID, format!("{name}: the path has too few points")));
                    }
                    let tangent = |k: usize| handles.get(k).map_or([0.0, 0.0], |h| [h[0] as f64, h[1] as f64]);
                    let ins: Vec<[f64; 2]> = (0..pts.len()).map(|i| tangent(2 * i)).collect();
                    let outs: Vec<[f64; 2]> = (0..pts.len()).map(|i| tangent(2 * i + 1)).collect();
                    ec_run(
                        work,
                        "shape.newPath",
                        json!({"space":"layer","closed":closed,"vertices":pts,"inTangents":ins,"outTangents":outs,"name":name,"strokeWidth":first_width}),
                    )?
                }
            };
            let gfill = match (&ap.gradient, ap.fill) {
                (Some(g), Some(c)) => Some(gradient_fill(work, c, g, assembly_render::graphic_clip::layer_local_bounds(spec))),
                _ => None,
            };
            let extra: Vec<ec::project::PropGroup> = {
                let proj = Arc::make_mut(&mut work.project);
                let mut next = proj.next_id;
                let v =
                    ap.strokes.iter().skip(1).map(|s| ec::project::build::shape_stroke(&mut ec::project::build::Ids(&mut next), [0.0; 4], width(*s))).collect();
                proj.next_id = next;
                v
            };
            if let Some(l) = layer_mut(work, id) {
                if sh.shape == 0
                    && let Some(p) = find_prop(&mut l.props, "rect", "roundness")
                {
                    p.value = ec::keyframe::Value::Scalar(sh.corner_radius as f64);
                }
                if let Some(c) = ap.fill {
                    if let Some(p) = find_prop(&mut l.props, "fill", "color") {
                        p.value = rgb(c);
                    }
                    if let Some(p) = find_prop(&mut l.props, "fill", "opacity") {
                        p.value = ec::keyframe::Value::Scalar(c[3] as f64 * 100.0);
                    }
                }
                if let Some(items) = shape_items(l) {
                    // Paint order (first on top): centre / inner strokes, the fill, outer strokes
                    // (outermost lowest); the path stays first.
                    let mut strokes: Vec<ec::project::Node> = Vec::new();
                    let mut fill = None;
                    let mut rest = Vec::new();
                    for c in std::mem::take(&mut items.children) {
                        match c.match_id() {
                            "stroke" => strokes.push(c),
                            "fill" => fill = Some(c),
                            _ => rest.push(c),
                        }
                    }
                    strokes.extend(extra.into_iter().map(Into::into));
                    let fill = match (gfill, ap.fill) {
                        (Some(g), _) => Some(g.into()),
                        (None, Some(_)) => fill,
                        (None, None) => None,
                    };
                    let mut over = Vec::new();
                    let mut under = Vec::new();
                    for (node, s) in strokes.into_iter().zip(&ap.strokes) {
                        if s.2 == 0 && closed { under.push((node, s)) } else { over.push((node, s)) }
                    }
                    let paint = |mut node: ec::project::Node, s: &([f32; 4], f32, u32)| {
                        if let ec::project::Node::Group(g) = &mut node {
                            for (k, v) in [
                                ("color", rgb(s.0)),
                                ("opacity", ec::keyframe::Value::Scalar(s.0[3] as f64 * 100.0)),
                                ("join", ec::keyframe::Value::Enum(ap.join)),
                                ("cap", ec::keyframe::Value::Enum(ap.cap)),
                                ("miter", ec::keyframe::Value::Scalar(ap.miter_limit as f64)),
                            ] {
                                if let Some(p) = g.get_mut(k) {
                                    p.value = v;
                                }
                            }
                        }
                        node
                    };
                    items.children = rest;
                    items.children.extend(over.into_iter().map(|(n, s)| paint(n, s)));
                    items.children.extend(fill);
                    items.children.extend(under.into_iter().map(|(n, s)| paint(n, s)));
                }
            }
            Ok(Made { id, children: Vec::new(), shadow_on: id, fit: None })
        }
    }
}

/// Drop Shadow effect for the reference editor shadow (same angle convention: 135 casts down-right).
fn shadow(work: &mut ec::Session, layer: u64, sh: &graphic::Shadow) -> Result<()> {
    work.execute("effect.apply", json!({"effect":"ec.perspective.dropshadow","layers":[layer]})).map_err(|e| bad(ID, format!("shadow: {e}")))?;
    let (dx, dy) = (sh.offset.0 as f64, sh.offset.1 as f64);
    let direction = dx.atan2(-dy).to_degrees().rem_euclid(360.0);
    let c = sh.color;
    for (k, v) in [
        ("color", json!([c[0], c[1], c[2], 1.0])),
        ("opacity", json!(c[3] as f64 * 100.0)),
        ("direction", json!(direction)),
        ("distance", json!(dx.hypot(dy))),
        ("softness", json!(sh.blur)),
    ] {
        work.execute("prop.set", json!({"layer":layer,"path":format!("effects/#1/{k}"),"value":v})).map_err(|e| bad(ID, format!("shadow {k}: {e}")))?;
    }
    Ok(())
}

/// Layer transform (position / anchor / scale / rotation / opacity, keys included); `rt` maps a
/// The reference editor key time to the composition time.
fn transform(l: &mut ec::project::Layer, e: &EffectInstance, frame: (u32, u32), rt: &dyn Fn(Tick) -> Tick) {
    use ec::keyframe::Value as V;
    let point = |v: &ParamValue, centre: bool| {
        let p = v.as_vec2().unwrap_or_default();
        let (cx, cy) = if centre { (frame.0 as f64 / 2.0, frame.1 as f64 / 2.0) } else { (0.0, 0.0) };
        V::Vec3([if p.x.is_nan() { cx } else { p.x }, if p.y.is_nan() { cy } else { p.y }, 0.0])
    };
    let scalar = |v: &ParamValue| V::Scalar(v.as_f64().unwrap_or(0.0));
    for (id, path, centre) in [("position", "transform/position", true), ("anchor", "transform/anchor", false)] {
        let p = param(e, id);
        put(l.props.prop_mut(path), point(&p.value, centre), keys_of(&p, &|v| point(v, centre), rt));
    }
    for (id, path) in [("rotation", "transform/rotation"), ("opacity", "transform/opacity")] {
        let p = param(e, id);
        put(l.props.prop_mut(path), scalar(&p.value), keys_of(&p, &scalar, rt));
    }
    let (s, sw) = (param(e, "scale"), param(e, "scale_width"));
    let uniform = param(e, "uniform_scale").value.as_bool().unwrap_or(true);
    let f = |p: &Param, t: Tick| p.value_at(t).as_f64().unwrap_or(100.0);
    let at = |t: Tick| V::Vec3([if uniform { f(&s, t) } else { f(&sw, t) }, f(&s, t), 100.0]);
    let mut times: Vec<Tick> = s.keyframes.iter().map(|k| k.time).collect();
    if !uniform {
        times.extend(sw.keyframes.iter().map(|k| k.time));
    }
    times.sort();
    times.dedup();
    let keys = times
        .iter()
        .map(|&t| {
            let k = s.keyframes.iter().chain(if uniform { &[][..] } else { &sw.keyframes[..] }).find(|k| k.time == t);
            K {
                t: rt(t),
                v: at(t),
                interp: k.map_or(Interpolation::Linear, |k| k.interp),
                in_inf: k.map_or(1.0 / 3.0, |k| k.in_influence),
                out_inf: k.map_or(1.0 / 3.0, |k| k.out_influence),
            }
        })
        .collect();
    put(l.props.prop_mut("transform/scale"), at(Tick::ZERO), keys);
}

/// Responsive Design – Time undone: the composition time at which the reference editor graphic time `tg` plays
/// in clip `it` (the inverse of `assembly_project::graphic_design::remap_time`).
fn retime(it: &TrackItem) -> impl Fn(Tick) -> Tick + use<> {
    let meta = it.graphic.as_deref().filter(|m| m.has_responsive_time()).cloned();
    let (u0, d) = (it.source_in, (it.duration.0 as f64 * it.speed.abs().max(1e-9)).round() as i64);
    move |tg| match &meta {
        None => tg,
        Some(m) => {
            let (intro, outro, dd) = (m.intro.0.max(0), m.outro.0.max(0), m.design_duration.0);
            let l = (tg - m.design_in).0;
            let u = if l < intro {
                l
            } else if l >= dd - outro {
                d - (dd - l)
            } else {
                let (a, b, aa, bb) = (intro as i128, (d - outro) as i128, intro as i128, (dd - outro) as i128);
                if bb <= aa { a as i64 } else { (a + (l as i128 - aa) * (b - a) / (bb - aa)) as i64 }
            };
            u0 + Tick(u)
        }
    }
}

/// Params whose keys are converted (the transform); other animated params keep their value at the
/// clip start and are reported.
const KEYED: &[&str] = &["position", "anchor", "scale", "scale_width", "rotation", "opacity"];

/// The clip's layers at media time `mt` as the reference editor shows them, before the roll / crawl offset
/// (Responsive Design – Time and pins applied).
fn shown(it: &TrackItem, idx: &[usize], mt: Tick, frame: (u32, u32)) -> (Vec<LayerSpec>, Tick, Tick) {
    let (tg, u, d) = assembly_render::graphic_clip::graphic_time(it, mt);
    let mut v: Vec<LayerSpec> = idx.iter().filter_map(|&ei| eval_layer(&it.effects[ei], tg, frame)).collect();
    assembly_render::graphic_clip::apply_pins(&mut v, frame);
    (v, u, d)
}

/// Build the native composition for graphic clip `it` (canvas `frame`, sequence `rate`).
fn build(
    pr: &Project,
    it: &TrackItem,
    frame: (u32, u32),
    rate: assembly_time::FrameRate,
    name: &str,
    notes: &mut Vec<String>,
) -> Result<(PodcastGraphic, Tick, usize)> {
    use ec::keyframe::Value as V;
    let t0 = it.source_time_at(it.start);
    let t1 = it.source_time_at(it.end() - Tick(1));
    let duration = rate.snap(t0.max(t1)) + Tick(rate.frame_duration().0.saturating_mul(2));
    let mut work = ec::Session::new();
    let fps = rate.num as f64 / rate.den.max(1) as f64;
    let made = work
        .execute("comp.new", json!({"name":name,"width":frame.0,"height":frame.1,"frameRate":fps,"duration":duration.seconds()}))
        .map_err(|e| bad(ID, e.to_string()))?;
    let comp = made["comp"].as_u64().or_else(|| work.state.active_comp.map(|c| c.0)).ok_or_else(|| bad(ID, "composition creation failed"))?;
    let at = t0.min(t1);
    let rt = retime(it);
    // only layers that evaluate (as the reference editor draws them); pinned ones take their pinned place
    let idx: Vec<usize> = layer_indices(&it.effects).into_iter().filter(|&ei| eval_layer(&it.effects[ei], at, frame).is_some()).collect();
    let (specs, ..) = shown(it, &idx, at, frame);
    // per the reference editor layer, bottom first: its native layers and its Mask with Text / Shape
    let mut stack: Vec<(Vec<u64>, Option<bool>)> = Vec::new();
    for (i, (&ei, spec)) in idx.iter().zip(&specs).enumerate() {
        let e = &it.effects[ei];
        let name = layer_display_name(e, i);
        let m = make_layer(&mut work, pr, e, spec, &name, notes)?;
        if let Some(sh) = &spec.appearance.shadow {
            shadow(&mut work, m.shadow_on, sh)?;
        }
        let def = assembly_project::find_effect(&e.effect);
        for (k, p) in &e.params {
            if p.is_animated() && !KEYED.contains(&k.as_str()) {
                let label = def.and_then(|d| d.param(k)).map_or(k.as_str(), |d| d.label);
                notes.push(format!("{name}: {label} keyframes (kept at the clip start value)"));
            }
        }
        let project = Arc::make_mut(&mut work.project);
        let c = project.comp_mut(ec::project::ItemId(comp)).ok_or_else(|| bad(ID, "missing composition"))?;
        if let Some(l) = c.layer_mut(ec::project::LayerId(m.id)) {
            transform(l, e, frame, &rt);
            if let Some((src, size)) = m.fit {
                fit_source(l, src, size);
            }
            if spec.pin.is_some()
                && let Some(p) = l.props.prop_mut("transform/position")
            {
                // a pinned layer sits where its pin puts it
                p.keys.clear();
                p.value = V::Vec3([spec.transform.position.x, spec.transform.position.y, 0.0]);
            }
            l.switches.video = e.enabled;
        }
        for b in &m.children {
            if let Some(b) = c.layer_mut(ec::project::LayerId(*b)) {
                b.parent = Some(ec::project::LayerId(m.id));
                b.switches.video = e.enabled;
            }
        }
        stack.push((std::iter::once(m.id).chain(m.children).collect(), spec.appearance.mask.filter(|_| spec.enabled)));
    }
    // Mask with Text / Shape cuts out everything below it: The reference motion graphics app's way is a track matte on each
    // layer below, the mask layer no longer drawing itself. A layer keeps its nearest mask.
    let project = Arc::make_mut(&mut work.project);
    let c = project.comp_mut(ec::project::ItemId(comp)).ok_or_else(|| bad(ID, "missing composition"))?;
    for (i, (ids, mask)) in stack.iter().enumerate() {
        let (Some(invert), Some(&matte)) = (mask, ids.first()) else { continue };
        if let Some(l) = c.layer_mut(ec::project::LayerId(matte)) {
            l.switches.video = false;
        }
        let kind = if *invert { ec::project::MatteKind::AlphaInverted } else { ec::project::MatteKind::Alpha };
        for (below, _) in stack[..i].iter().filter(|(_, m)| m.is_none()) {
            for id in below {
                let Some(l) = c.layer_mut(ec::project::LayerId(*id)) else { continue };
                if l.track_matte.is_some() {
                    notes.push(format!("{}: only the nearest of two masks above it", l.name));
                    continue;
                }
                l.track_matte = Some(ec::project::TrackMatte { layer: ec::project::LayerId(matte), kind });
            }
        }
    }
    // Roll / crawl: every layer hangs from a null that moves as the roll did, frame by frame.
    if let Some(meta) = it.graphic.as_deref().filter(|m| m.roll.mode != assembly_project::RollMode::Off) {
        let mut keys = Vec::new();
        let (mut mt, end) = (t0.min(t1), t0.max(t1));
        loop {
            let (mut sp, u, d) = shown(it, &idx, mt, frame);
            let before = sp.first().map(|s| s.transform.position);
            assembly_render::graphic_clip::apply_roll(meta, &mut sp, u, d, frame);
            if let (Some(b), Some(a)) = (before, sp.first()) {
                keys.push(K {
                    t: mt,
                    v: V::Vec3([a.transform.position.x - b.x, a.transform.position.y - b.y, 0.0]),
                    interp: Interpolation::Linear,
                    in_inf: 1.0 / 3.0,
                    out_inf: 1.0 / 3.0,
                });
            }
            if mt >= end {
                break;
            }
            mt = (mt + rate.frame_duration()).min(end);
        }
        let null = ec_run(&mut work, "layer.newNull", json!({"name": "Roll"}))?;
        let project = Arc::make_mut(&mut work.project);
        let c = project.comp_mut(ec::project::ItemId(comp)).ok_or_else(|| bad(ID, "missing composition"))?;
        for l in c.layers.iter_mut().filter(|l| l.id.0 != null && l.parent.is_none()) {
            l.parent = Some(ec::project::LayerId(null));
        }
        if let Some(l) = c.layer_mut(ec::project::LayerId(null)) {
            if let Some(p) = l.props.prop_mut("transform/anchor") {
                p.value = V::Vec3([0.0, 0.0, 0.0]);
            }
            put(l.props.prop_mut("transform/position"), V::Vec3([0.0, 0.0, 0.0]), keys);
        }
    }
    let mut graphic = PodcastGraphic { project: "".into(), comp, title: 0, subtitle: 0 };
    crate::podcast_graphics::save(&mut graphic, &work)?;
    Ok((graphic, duration, idx.len()))
}

/// The native graphic's item kind: a transparent generator as long as the composition.
pub(crate) fn native_kind(frame: (u32, u32), rate: assembly_time::FrameRate, duration: Tick) -> ItemKind {
    let info = assembly_media::generators::GeneratorSource::new(Generator::TransparentVideo, frame.0, frame.1, rate, duration).info().clone();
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
    })
}

/// The canvas of graphic item `item` (else the sequence frame).
fn canvas(pr: &Project, item: ItemId, seq_frame: (u32, u32)) -> (u32, u32) {
    match pr.item(item).map(|p| &p.kind) {
        Some(ItemKind::Graphic { width, height, .. }) => (*width, *height),
        _ => seq_frame,
    }
}

/// Point clip `clip` of sequence `seq_id` at a new native item holding `graphic`; its graphic
/// layers and the reference editor graphic settings go.
fn replace(pr: &mut Project, seq_id: ItemId, clip: ClipId, name: &str, graphic: PodcastGraphic, kind: ItemKind) -> Result<ItemId> {
    let item = pr.add_item(name, Label::Rose, kind, None);
    pr.podcast_graphics.insert(item, graphic);
    let q = pr.sequence_mut(seq_id).ok_or(EngineError::NoSequence)?;
    let (_, ti) = q.find_item_mut(clip).ok_or_else(|| bad(ID, "no such clip"))?;
    ti.item = item;
    ti.effects.retain(|e| !graphic::is_layer(e));
    ti.graphic = None;
    Ok(item)
}

/// Replace the reference editor graphic clip `clip` with a native composition, in place, without an undo step
/// of its own (callers fold it). Returns the new item and what could not be converted.
pub(crate) fn convert_clip(s: &mut Session, clip: ClipId) -> Result<(ItemId, usize, Vec<String>)> {
    let seq_id = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let seq = s.active_sequence().ok_or(EngineError::NoSequence)?;
    if !crate::graphics::is_graphic(s, seq, clip) {
        return Err(bad(ID, "the clip is not an old-style graphic"));
    }
    let (_, it) = seq.find_item(clip).ok_or_else(|| bad(ID, "no such clip"))?;
    let it = it.clone();
    let rate = seq.settings.frame_rate;
    let frame = canvas(&s.project, it.item, (seq.settings.width, seq.settings.height));
    let mut notes = Vec::new();
    if s.project.source_graphics.contains_key(&it.item) {
        notes.push("Source Graphic link (the converted clip no longer follows it)".into());
    }
    let (graphic, duration, n) = build(&s.project, &it, frame, rate, &it.name, &mut notes)?;
    let kind = native_kind(frame, rate, duration);
    let name = it.name.clone();
    let item = s.edit("Convert to Motion Graphic", move |pr, st| {
        let item = replace(pr, seq_id, clip, &name, graphic, kind)?;
        st.selection = vec![clip];
        Ok(item)
    })?;
    Ok((item, n, notes))
}

/// Mesh decision 2 (2026-11-03): an opened project's the reference editor graphics become native graphics,
/// once, with no prompt: every the reference editor graphic clip in every sequence (each its own composition)
/// and every source graphic in the bin (converted in place, keeping its item). Footage inside a
/// graphic becomes a footage layer (a Color Matte a solid). Graphics that cannot convert (other
/// generators inside, a broken path) stay as they are and are named in the returned list.
/// Returns (converted, kept).
pub(crate) fn convert_project(pr: &mut Project) -> (usize, Vec<String>) {
    let (mut n, mut kept) = (0, Vec::new());
    let seqs: Vec<ItemId> = pr.sequences().map(|q| q.id).collect();
    for seq_id in seqs {
        let Some(q) = pr.sequence(seq_id) else { continue };
        let (rate, seq_frame) = (q.settings.frame_rate, (q.settings.width, q.settings.height));
        let clips: Vec<TrackItem> = q
            .video_tracks
            .iter()
            .flat_map(|t| &t.items)
            .filter(|it| matches!(pr.item(it.item).map(|i| &i.kind), Some(ItemKind::Graphic { .. })))
            .cloned()
            .collect();
        for it in clips {
            let frame = canvas(pr, it.item, seq_frame);
            let made = build(pr, &it, frame, rate, &it.name, &mut Vec::new())
                .and_then(|(g, duration, _)| replace(pr, seq_id, it.id, &it.name, g, native_kind(frame, rate, duration)));
            match made {
                Ok(_) => n += 1,
                Err(e) => kept.push(format!("{} ({e})", it.name)),
            }
        }
    }
    let sources: Vec<ItemId> = pr.source_graphics.keys().copied().collect();
    for item in sources {
        let Some((name, ItemKind::Graphic { width, height, rate })) = pr.item(item).map(|i| (i.name.clone(), i.kind.clone())) else { continue };
        let five = rate.snap_nearest(Tick::from_seconds_f64(5.0));
        let made = pr
            .make_track_item(item, assembly_project::TrackKind::Video, Tick::ZERO, assembly_time::TimeRange::new(Tick::ZERO, five), rate)
            .ok_or_else(|| bad(ID, "no such item"))
            .and_then(|it| build(pr, &it, (width, height), rate, &name, &mut Vec::new()));
        match made {
            Ok((g, duration, _)) => {
                pr.source_graphics.remove(&item);
                pr.podcast_graphics.insert(item, g);
                if let Some(i) = pr.items.get_mut(&item) {
                    i.kind = native_kind((width, height), rate, duration);
                }
                n += 1;
            }
            Err(e) => kept.push(format!("{name} ({e})")),
        }
    }
    (n, kept)
}

/// The status line for a conversion.
pub(crate) fn message(n: usize, notes: &[String]) -> String {
    let head = format!("Converted to Motion Graphic ({n} layer{}).", if n == 1 { "" } else { "s" });
    if notes.is_empty() { head } else { format!("{head} Not converted: {}.", notes.join("; ")) }
}

pub(crate) fn run(s: &mut Session, p: &Value) -> Result<Value> {
    let clip = crate::graphics::target_clip(s, p).ok_or_else(|| bad(ID, "select an old-style graphic clip"))?;
    let (item, n, notes) = convert_clip(s, clip)?;
    Ok(json!({"clip": clip.0, "item": item.0, "layers": n, "unmapped": notes, "message": message(n, &notes)}))
}
