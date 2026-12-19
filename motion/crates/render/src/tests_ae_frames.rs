//! The reference motion graphics app frame oracle: pixels rendered by the reference motion graphics app 22.6 are the expected values.
//!
//! `tests/fixtures/ae-frames/spec.json` describes small 64x64 comps (solids, precomps, blend
//! modes, track mattes, switches). `apps/editor/scripts/ae-oracle/run-frames.sh` builds the same
//! comps inside the reference motion graphics app and writes one PNG per frame (8 bpc, Working Space None, no linear blending,
//! Classic 3D, Full resolution). This test builds each comp with `assembly-motion-project` and
//! renders it with the CPU compositor at the same settings.
//!
//! The reference motion graphics app's `saveFrameToPng` writes RGBA with a transparent background and premultiplied colour
//! (50 % grey 128 over nothing reads (64, 64, 64, 128)), so the PNG is compared directly against
//! our premultiplied output scaled to 0..255.
//!
//! Metric: per pixel and channel, |ours - the reference motion graphics app| in 8-bit levels; a frame passes when the max is
//! within `TOL` levels. Measured: 44 of 50 frames are within 1 level everywhere (rounding). The
//! 2-level allowance covers (a) the reference motion graphics app keeping 8-bit layer colour straight while we keep it
//! premultiplied: un-premultiplying a 50 %-alpha backdrop loses up to half a level, which steep
//! modes (Color Burn, Overlay, Vivid Light) amplify to 2; (b) the reference motion graphics app's rounding inside Hue / Color /
//! Vivid Light on a few opaque cells. Larger, explained differences are in `KNOWN`.

use assembly_motion_color::{BlendMode, Label};
use assembly_motion_keyframe::{Gradient, Keyframe, ShapePath, Value};
use assembly_motion_project::build::{self, Ids};
use assembly_motion_project::{Comp, ItemId, ItemKind, Layer, LayerSource, MatteKind, Node, Project, PropGroup, Property, Solid, TrackMatte};
use assembly_motion_time::{FrameRate, Tick};
use serde_json::Value as J;

use crate::render_frame;

const TOL: u8 = 2;

/// Known divergences: (frame, own tolerance, 4x4 stripe cells (column, row) skipped, why).
/// Cell (c, r) is bottom-layer column c (`cols` precomp) under top-layer row r (`rows` precomp).
const KNOWN: &[(&str, u8, &[(u32, u32)], &str)] = &[
    // The reference motion graphics app's own Luminosity clip-to-gamut rounds differently (out-of-gamut results only, <= 3).
    ("blend-luminosity", 3, &[], "AE clip_color rounding"),
    // Near-grey backdrops: red 50 % under cyan composites to almost exactly grey, and setting a
    // saturation on that grey amplifies sub-level noise. The reference motion graphics app's 8-bit backdrop is exactly grey.
    ("blend-hue", TOL, &[(14, 14)], "near-grey backdrop noise"),
    ("blend-saturation", TOL, &[(14, 7), (14, 14)], "near-grey backdrop noise"),
    // Luma tie: orange (250, 128, 10) and 50 % cyan (40, 200, 200) have the same 8-bit luma in the reference motion graphics app
    // (152); our float luma of the un-premultiplied cyan is 0.2 below, so Darker Color picks it.
    ("blend-darker-color", TOL, &[(12, 14)], "8-bit luma tie"),
];

/// Sets the spec keys of one shape item (engine prop keys; nested objects are sub-groups),
/// converting each JSON value to the type the builder gave the property.
fn set_shape_props(ids: &mut Ids, g: &mut PropGroup, s: &J) {
    for (k, v) in s.as_object().unwrap() {
        if ["item", "items", "k", "vertices", "in", "out", "closed"].contains(&k.as_str()) {
            continue;
        }
        if v.is_object() {
            set_shape_props(ids, g.sub_mut(k).unwrap_or_else(|| panic!("no sub-group {k}")), v);
            continue;
        }
        if g.get(k).is_none() {
            // Optional props the reference motion graphics app adds on demand (Dash 2 / Gap 2 ...).
            g.children.push(ids.prop(k, k, Value::Scalar(0.0)).into());
        }
        let n = |i: usize| v[i].as_f64().unwrap();
        let prop = g.get_mut(k).unwrap();
        prop.value = match prop.value {
            Value::Scalar(_) => Value::Scalar(v.as_f64().unwrap()),
            Value::Enum(_) => Value::Enum(v.as_u64().unwrap() as u32),
            Value::Vec2(_) => Value::Vec2([n(0), n(1)]),
            Value::Color(_) => Value::Color([n(0) / 255.0, n(1) / 255.0, n(2) / 255.0, 1.0]),
            Value::Vec3(_) => Value::Vec3([n(0), n(1), n(2)]),
            Value::Bool(_) => Value::Bool(v.as_bool().unwrap()),
            ref other => panic!("set {k} on {other:?}"),
        };
    }
}

/// One shape item from the spec (`item` = engine match id; see scripts/ae-oracle/frame-shapes.jsx).
fn shape_item(ids: &mut Ids, s: &J) -> PropGroup {
    let pts = |k: &str| -> Vec<[f64; 2]> { s[k].as_array().unwrap().iter().map(|p| [p[0].as_f64().unwrap(), p[1].as_f64().unwrap()]).collect() };
    let mut g = match s["item"].as_str().unwrap() {
        "group" => {
            let items = s["items"].as_array().map_or(vec![], |a| a.iter().map(|i| shape_item(ids, i)).collect());
            build::shape_group(ids, "Group 1", items)
        }
        "rect" => build::shape_rect(ids, [100.0; 2], [0.0; 2], 0.0),
        "ellipse" => build::shape_ellipse(ids, [100.0; 2], [0.0; 2]),
        // Both radii and roundnesses, whatever the type (the reference motion graphics app keeps them all).
        "star" => {
            let mut g = build::shape_star(ids, true, 5.0, [0.0; 2], 100.0, 50.0);
            g.prop_mut("type").unwrap().value = Value::Enum(s["type"].as_u64().unwrap_or(0) as u32);
            g
        }
        "path" => build::shape_path(
            ids,
            ShapePath { vertices: pts("vertices"), in_tangents: pts("in"), out_tangents: pts("out"), closed: s["closed"].as_bool().unwrap(), feather: vec![] },
        ),
        "fill" => build::shape_fill(ids, [1.0, 0.0, 0.0, 1.0]),
        "stroke" => build::shape_stroke(ids, [1.0, 1.0, 1.0, 1.0], 2.0),
        "gfill" => build::shape_gradient_fill(ids, false, [0.0; 2], [100.0, 0.0], Gradient::default()),
        "gstroke" => build::shape_gradient_stroke(ids, false, [0.0; 2], [100.0, 0.0], Gradient::default(), 2.0),
        "trim" => build::shape_trim(ids, 0.0, 100.0, 0.0),
        "repeater" => build::shape_repeater(ids, 3.0, [0.0; 2]),
        other => build::shape_simple_op(ids, other).unwrap_or_else(|| panic!("map shape item {other}")),
    };
    set_shape_props(ids, &mut g, s);
    // Keyed path: "k": [[seconds, {vertices, in, out}], ...] (same `closed`).
    if let Some(keys) = s["k"].as_array() {
        let closed = s["closed"].as_bool().unwrap();
        g.prop_mut("path").unwrap().keys = keys
            .iter()
            .map(|k| {
                let pt = |n: &str| -> Vec<[f64; 2]> { k[1][n].as_array().unwrap().iter().map(|p| [p[0].as_f64().unwrap(), p[1].as_f64().unwrap()]).collect() };
                let path = ShapePath { vertices: pt("vertices"), in_tangents: pt("in"), out_tangents: pt("out"), closed, feather: vec![] };
                Keyframe::new(Tick::from_seconds_f64(k[0].as_f64().unwrap()), Value::Path(path))
            })
            .collect();
    }
    g
}

/// Engine animator kind that adds a property key (companions come with their main property).
fn anim_kind(key: &str) -> &str {
    match key {
        "skewAxis" => "skew",
        "trackingType" => "tracking",
        "characterRange" | "characterAlignment" => "characterOffset",
        "rotationX" | "rotationY" => "rotation",
        k => k,
    }
}

/// Text layer from a spec `{"text": TextDoc JSON, "animators": [...], "more": {...}}` (see
/// scripts/ae-oracle/frame-text.jsx, which builds the same layer in the reference motion graphics app).
fn text_layer(p: &mut Project, comp: &Comp, s: &J) -> Layer {
    let doc: assembly_motion_keyframe::TextDoc = serde_json::from_value(s["text"].clone()).unwrap();
    let mut l = build::layer(p, comp, "Text", LayerSource::Text, (comp.width, comp.height), None);
    let three = s["perChar3d"].as_bool().unwrap_or(false);
    l.switches.three_d = three || s["three"].as_bool().unwrap_or(false);
    let mut next = p.next_id;
    let ids = &mut Ids(&mut next);
    let text = l.props.sub_mut("text").unwrap();
    text.prop_mut("sourceText").unwrap().value = Value::Text(Box::new(doc));
    text.prop_mut("perChar3d").unwrap().value = Value::Bool(three);
    if s["more"].is_object() {
        set_shape_props(ids, text.sub_mut("moreOptions").unwrap(), &s["more"]);
    }
    for a in s["animators"].as_array().into_iter().flatten() {
        let mut kinds: Vec<&str> = vec![];
        for k in a["props"].as_object().unwrap().keys() {
            if !kinds.contains(&anim_kind(k)) {
                kinds.push(anim_kind(k));
            }
        }
        let props = kinds.iter().flat_map(|k| build::text_anim_props(ids, k, three)).collect();
        let mut g = build::text_animator(ids, "Animator", props);
        set_shape_props(ids, g.sub_mut("properties").unwrap(), &a["props"]);
        let sels = g.sub_mut("selectors").unwrap();
        sels.children.clear();
        for sel in a["selectors"].as_array().into_iter().flatten() {
            let kind = sel["kind"].as_str().unwrap();
            let mut sg = build::text_selector(ids, kind, "Selector").unwrap();
            if kind == "expression" {
                sg.get_mut("basedOn").unwrap().value = Value::Enum(sel["basedOn"].as_u64().unwrap_or(0) as u32);
                if let Some(e) = sel["expr"].as_str() {
                    sg.get_mut("amount").unwrap().expr = Some(assembly_motion_project::Expression { text: e.into(), enabled: true });
                }
                sels.children.push(sg.into());
                continue;
            }
            let mut top = serde_json::Map::new();
            let mut adv = serde_json::Map::new();
            for (k, v) in sel.as_object().unwrap() {
                if k == "kind" {
                    continue;
                }
                if kind == "range" && !["start", "end", "offset"].contains(&k.as_str()) {
                    adv.insert(k.clone(), v.clone())
                } else {
                    top.insert(k.clone(), v.clone())
                };
            }
            // Index units: End defaults to the unit count in the reference motion graphics app's UI; specs always set it.
            set_shape_props(ids, &mut sg, &J::Object(top));
            if !adv.is_empty() {
                set_shape_props(ids, sg.sub_mut("advanced").unwrap(), &J::Object(adv));
            }
            sels.children.push(sg.into());
        }
        text.sub_mut("animators").unwrap().children.push(g.into());
    }
    // Text on a path: the spec's mask (Mode None) is Mask 1, chosen in Path Options.
    if let Some(o) = s["path"].as_object() {
        let pts = |k: &str| -> Vec<[f64; 2]> { o["mask"][k].as_array().unwrap().iter().map(|p| [p[0].as_f64().unwrap(), p[1].as_f64().unwrap()]).collect() };
        let path =
            ShapePath { vertices: pts("v"), in_tangents: pts("i"), out_tangents: pts("o"), closed: o["mask"]["closed"].as_bool().unwrap(), feather: vec![] };
        let m = build::mask(ids, "Mask 1", path, assembly_motion_project::MaskMode::None, build::MASK_COLORS[0]);
        l.props.sub_mut("masks").unwrap().children.push(m.into());
        let po = l.props.sub_mut("text").unwrap().sub_mut("pathOptions").unwrap();
        po.get_mut("path").unwrap().value = Value::Enum(1);
        let rest: serde_json::Map<String, J> = o.iter().filter(|(k, _)| *k != "mask").map(|(k, v)| (k.clone(), v.clone())).collect();
        set_shape_props(ids, po, &J::Object(rest));
    }
    p.next_id = next;
    l
}

fn add_layer(p: &mut Project, comp: &Comp, pre: &[(String, ItemId)], s: &J) -> Layer {
    let mut l = if s["text"].is_object() {
        let mut l = text_layer(p, comp, s);
        let pos = &s["pos"];
        l.props.prop_mut("transform/position").unwrap().value = Value::Vec3([pos[0].as_f64().unwrap(), pos[1].as_f64().unwrap(), 0.0]);
        l
    } else if let Some(items) = s["shape"].as_array() {
        let mut l = build::layer(p, comp, "Shape", LayerSource::Shape, (comp.width, comp.height), None);
        let mut next = p.next_id;
        let gs: Vec<PropGroup> = items.iter().map(|i| shape_item(&mut Ids(&mut next), i)).collect();
        p.next_id = next;
        l.props.sub_mut("contents").unwrap().children.extend(gs.into_iter().map(Into::into));
        if let Some(pos) = s["pos"].as_array() {
            l.props.prop_mut("transform/position").unwrap().value = Value::Vec3([pos[0].as_f64().unwrap(), pos[1].as_f64().unwrap(), 0.0]);
        }
        l.switches.three_d = s["three"].as_bool().unwrap_or(false);
        l
    } else if let Some(name) = s["comp"].as_str() {
        let id = pre.iter().find(|(n, _)| n == name).unwrap().1;
        build::layer(p, comp, name, LayerSource::Comp { item: id }, (comp.width, comp.height), None)
    } else {
        let c: Vec<f32> = s["solid"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap() as f32 / 255.0).collect();
        let (w, h) = (s["size"][0].as_u64().unwrap() as u32, s["size"][1].as_u64().unwrap() as u32);
        let sid = p.add_item("Solid", Label::Red, None, ItemKind::Solid(Solid { color: [c[0], c[1], c[2]], width: w, height: h, pixel_aspect: 1.0 }));
        let mut l = build::layer(p, comp, "Solid", LayerSource::Solid { item: sid }, (w, h), None);
        let pr = l.props.prop_mut("transform/position").unwrap();
        let v3 = |v: &J| Value::Vec3([v[0].as_f64().unwrap(), v[1].as_f64().unwrap(), 0.0]);
        match s["pos"]["k"].as_array() {
            Some(keys) => pr.keys = keys.iter().map(|k| Keyframe::new(Tick::from_seconds_f64(k[0].as_f64().unwrap()), v3(&k[1]))).collect(),
            None => pr.value = v3(&s["pos"]),
        }
        l
    };
    if let Some(o) = s["opacity"].as_f64() {
        l.props.prop_mut("transform/opacity").unwrap().value = Value::Scalar(o);
    }
    if let Some(m) = s["mode"].as_str() {
        l.blend_mode = BlendMode::from_name(m).unwrap();
    }
    if let Some(fx) = s["effect"].as_str() {
        let id = match fx {
            "ADBE Invert" => "ec.channel.invert",
            other => panic!("map AE effect {other}"),
        };
        let spec = assembly_motion_effects::find(id).unwrap();
        let mut next = p.next_id;
        let g = assembly_motion_effects::instantiate(spec, &mut Ids(&mut next), spec.name, [comp.width as f64, comp.height as f64]);
        p.next_id = next;
        l.props.sub_mut("effects").unwrap().children.push(g.into());
    }
    for fx in s["fx"].as_array().into_iter().flatten() {
        add_effect(p, comp, &mut l, fx);
    }
    l.switches.effects = s["effects"].as_bool().unwrap_or(true);
    l.switches.adjustment = s["adjustment"].as_bool().unwrap_or(false);
    l.switches.video = s["video"].as_bool().unwrap_or(true);
    l.switches.solo = s["solo"].as_bool().unwrap_or(false);
    l.switches.motion_blur = s["mb"].as_bool().unwrap_or(false);
    l.preserve_transparency = s["preserve"].as_bool().unwrap_or(false);
    l
}

/// Spec value -> engine value of the same kind as the parameter's default. Spec values are the reference motion graphics app's:
/// popups 1-based, checkboxes 0/1, colours 0..1 RGB; `{"ae": v, "ec": v}` overrides per side.
pub(crate) fn spec_value(default: &Value, v: &J) -> Value {
    let v = if v["ec"].is_null() { v } else { &v["ec"] };
    let f = |i: usize| v[i].as_f64().unwrap();
    match default {
        Value::Enum(_) => Value::Enum(v.as_u64().unwrap() as u32 - 1),
        Value::Bool(_) => Value::Bool(v.as_f64().unwrap() != 0.0),
        Value::Vec2(_) => Value::Vec2([f(0), f(1)]),
        Value::Color(_) => Value::Color([f(0), f(1), f(2), v[3].as_f64().unwrap_or(1.0)]),
        _ => Value::Scalar(v.as_f64().unwrap()),
    }
}

/// First property named `name`, depth first (twirl-down groups included).
fn find_param<'a>(g: &'a mut PropGroup, name: &str) -> Option<&'a mut Property> {
    g.children.iter_mut().find_map(|c| match c {
        // The reference motion graphics app spells a few names differently ("Tint:", "Match colors").
        Node::Prop(pr) => pr.name.eq_ignore_ascii_case(name.trim_end_matches(':')).then_some(pr),
        Node::Group(sub) => find_param(sub, name),
    })
}

/// Adds effect `{"ec": id, "p": {display name: value or {"k": [[seconds, value], ...]}}}`.
/// Parameters are found by display name (the first one when names repeat, as in the reference motion graphics app).
fn add_effect(p: &mut Project, comp: &Comp, l: &mut Layer, fx: &J) {
    let id = fx["ec"].as_str().unwrap();
    let spec = assembly_motion_effects::find(id).unwrap_or_else(|| panic!("no effect {id}"));
    let mut next = p.next_id;
    let mut g = assembly_motion_effects::instantiate(spec, &mut Ids(&mut next), spec.name, [comp.width as f64, comp.height as f64]);
    p.next_id = next;
    for (name, v) in fx["p"].as_object().unwrap() {
        // "the reference motion graphics app name|engine name" when the two sides label the parameter differently.
        let name = name.rsplit('|').next().unwrap_or(name);
        let pr = find_param(&mut g, name).unwrap_or_else(|| panic!("{id} has no parameter {name}"));
        match v["k"].as_array() {
            Some(keys) => pr.keys = keys.iter().map(|k| Keyframe::new(Tick::from_seconds_f64(k[0].as_f64().unwrap()), spec_value(&pr.value, &k[1]))).collect(),
            None => pr.value = spec_value(&pr.value, v),
        }
    }
    l.props.sub_mut("effects").unwrap().children.push(g.into());
}

/// Builds a comp from spec layers (listed top first). The reference motion graphics app track mattes in 22.6 use the layer
/// directly above, and setting one switches that layer's video off (ae-meta.json records it).
pub(crate) fn add_comp(p: &mut Project, spec: &J, pre: &[(String, ItemId)], layers: &J) -> ItemId {
    let (w, h) = (spec["width"].as_u64().unwrap() as u32, spec["height"].as_u64().unwrap() as u32);
    let comp = Comp::new(w, h, FrameRate::FPS_30, Tick::from_seconds_f64(1.0));
    let mut out: Vec<Layer> = vec![];
    for s in layers.as_array().unwrap() {
        let mut l = add_layer(p, &comp, pre, s);
        if let Some(k) = s["matte"].as_str() {
            let kind = match k {
                "alpha" => MatteKind::Alpha,
                "alpha-inverted" => MatteKind::AlphaInverted,
                "luma" => MatteKind::Luma,
                _ => MatteKind::LumaInverted,
            };
            let above = out.last_mut().unwrap();
            above.switches.video = false;
            l.track_matte = Some(TrackMatte { layer: above.id, kind });
        }
        out.push(l);
    }
    let mut c = comp;
    c.layers = out;
    p.add_item("Comp", Label::Sandstone, None, ItemKind::Comp(c.into()))
}

/// Per-frame comparison: (max abs error, mean abs error, worst pixel description).
pub(crate) fn compare(dir: &str, name: &str, p: &Project, cid: ItemId, rows: std::ops::Range<u32>, skip: &[(u32, u32)]) -> (u8, f64, String) {
    compare_at(dir, name, p, cid, Tick::ZERO, rows, skip)
}

/// [`compare`] against `{dir}/{name}.png` at comp time `t`.
pub(crate) fn compare_at(dir: &str, name: &str, p: &Project, cid: ItemId, t: Tick, rows: std::ops::Range<u32>, skip: &[(u32, u32)]) -> (u8, f64, String) {
    let ours = render_frame(p, cid, t, 1.0);
    // AE_FRAMES_DUMP=<dir> writes our frames as PNGs for side-by-side inspection.
    if let Ok(dir) = std::env::var("AE_FRAMES_DUMP") {
        let px: Vec<u8> = ours.data.iter().flat_map(|p| p.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)).collect();
        image::RgbaImage::from_raw(ours.width, ours.height, px).unwrap().save(format!("{dir}/{name}.png")).unwrap();
    }
    let ae = image::open(format!("{dir}/{name}.png")).unwrap().to_rgba8();
    assert_eq!((ae.width(), ae.height()), (ours.width, ours.height), "{name}");
    let (mut max, mut sum, mut n, mut worst) = (0u8, 0u64, 0u64, String::new());
    for y in rows {
        for x in 0..ae.width() {
            if skip.contains(&(x / 4, y / 4)) {
                continue;
            }
            let a = ae.get_pixel(x, y).0;
            let o = ours.get(x as i64, y as i64).map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8);
            for c in 0..4 {
                let d = a[c].abs_diff(o[c]);
                sum += d as u64;
                n += 1;
                if d > max {
                    max = d;
                    worst = format!("({x},{y}) AE {a:?} ours {o:?}");
                }
            }
        }
    }
    (max, sum as f64 / n.max(1) as f64, worst)
}

#[test]
fn ae_frames() {
    let Some(dir) = crate::ae_oracle::dir("ae-frames") else { return };
    let spec: J = serde_json::from_str(&std::fs::read_to_string(format!("{dir}/spec.json")).unwrap()).unwrap();
    let mut p = Project::default();
    assert_eq!(p.settings.bit_depth, assembly_motion_project::BitDepth::Bpc8);
    let mut pre: Vec<(String, ItemId)> = vec![];
    for (name, layers) in spec["precomps"].as_object().unwrap() {
        let id = add_comp(&mut p, &spec, &pre, layers);
        pre.push((name.clone(), id));
    }
    let mut bad = vec![];
    for f in spec["frames"].as_array().unwrap() {
        let name = f["name"].as_str().unwrap();
        let cid = add_comp(&mut p, &spec, &pre, &f["layers"]);
        // Known divergence: Dissolve / Dancing Dissolve pick pixels with the reference motion graphics app's proprietary noise,
        // so only the fully opaque top rows (0..13 of 16 stripes) are compared.
        let rows = if name.contains("dissolve") { 0..52 } else { 0..64 };
        let (tol, skip) = KNOWN.iter().find(|k| k.0 == name).map_or((TOL, &[][..]), |k| (k.1, k.2));
        let (max, mean, worst) = compare(&dir, name, &p, cid, rows, skip);
        eprintln!("{name:28} max {max:3} mean {mean:6.3} {worst}");
        if max > tol {
            bad.push(format!("{name}: max {max} mean {mean:.3} worst {worst}"));
        }
    }
    assert!(bad.is_empty(), "{} frames differ from AE:\n{}", bad.len(), bad.join("\n"));
}
