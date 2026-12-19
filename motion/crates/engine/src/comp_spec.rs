//! Comp specs: one compact JSON document for a composition and the compositions nested in it, so
//! an agent edits text instead of issuing dozens of commands (Assembly Pro Engine `docs/comp-spec.md`).
//!
//! A spec holds only what was authored: every layer, effect and shape item is written as its
//! difference from what a fresh one of the same kind holds, by readable names (layers by kind,
//! properties by match id or display name, keys as `[seconds, value, ease]`, effects by name,
//! precomps, parents and mattes by name, colors as hex). Whatever has no compact form travels
//! as `{"raw": …}` (the native property node without uids), so nothing is dropped.
//! `from_spec(&to_spec(p), Some(p))` rebuilds `p` exactly: ids and uids of layers and items
//! that keep their names are reused, so applying a spec changes only what differs.
use std::collections::HashMap;
use std::sync::Arc;

use assembly_motion_keyframe::{Keyframe, ShapePath, TextDoc, Value};
use assembly_motion_project::build::{self, Ids};
use assembly_motion_project::code::{CodeLayer, MIN_WHY_CHARS};
use assembly_motion_project::scene3d::Scene3dLayer;
use assembly_motion_project::styles::{self, GlobalLight};
use assembly_motion_project::{
    Comp, Footage, GroupKind, Item, ItemId, ItemKind, Layer, LayerId, LayerSource, Node, ParamUi, Project, ProjectSettings, PropGroup, Property, Solid,
};
use assembly_motion_time::{FrameRate, Tick};
use serde_json::{Value as J, json};

type Map = serde_json::Map<String, J>;

/// The spec's `format` tag.
pub const FORMAT: &str = "appa-comp-spec-1";
/// Ids of throwaway templates (never stored: built layers are renumbered).
const SCRATCH: u64 = 1 << 52;
type R<T> = Result<T, String>;
/// Deepest composition nesting a spec may build: the nested walks (`comp_contains`, rendering)
/// recurse once per level.
const MAX_NESTING: usize = 64;

/// `[width, height]` in the range `comp.new`/`comp.settings` allow (4–30000; 1 for solids and textures).
fn dims(j: &J, what: &str, min: u32) -> R<[u32; 2]> {
    let [w, h]: [u32; 2] = from_j(j.clone(), what)?;
    if [w, h].iter().any(|d| !(min..=30000).contains(d)) {
        return Err(format!("{what} {w}x{h}: each side {min}-30000 px"));
    }
    Ok([w, h])
}

/// Every composition nests others without a cycle and at most [`MAX_NESTING`] deep, checked
/// without recursion (a cycle would make `comp_contains` recurse forever).
fn check_nesting(p: &Project) -> R<()> {
    // Longest chain of nested comps under each finished comp; a depth-first walk per comp.
    let mut depth: HashMap<ItemId, usize> = HashMap::new();
    for (start, _) in p.comps() {
        let mut stack = vec![(*start, 0usize)];
        while let Some((c, i)) = stack.pop() {
            let layers = p.comp(c).map_or(&[][..], |c| &c.layers[..]);
            let Some(l) = layers.get(i) else {
                let below = layers.iter().filter_map(|l| match l.source {
                    LayerSource::Comp { item } => depth.get(&item).map(|d| d + 1),
                    _ => None,
                });
                let d = below.max().unwrap_or(0);
                depth.insert(c, d);
                continue;
            };
            stack.push((c, i + 1));
            let LayerSource::Comp { item } = l.source else { continue };
            if p.comp(item).is_none() {
                continue;
            }
            if stack.iter().any(|(s, _)| *s == item) {
                return Err(format!("layer `{}` nests a composition inside itself", l.name));
            }
            if stack.len() + depth.get(&item).copied().unwrap_or(0) >= MAX_NESTING {
                return Err(format!("compositions nest more than {MAX_NESTING} deep"));
            }
            if !depth.contains_key(&item) {
                stack.push((item, 0));
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- JSON helpers

/// What `patch(t, d)` needs to turn `t` into `a` (`None`: equal). Objects recurse; anything
/// else is replaced whole.
fn diff(a: &J, t: &J) -> Option<J> {
    if a == t {
        return None;
    }
    let (J::Object(a), J::Object(t)) = (a, t) else { return Some(a.clone()) };
    let mut m = Map::new();
    for (k, v) in a {
        match t.get(k) {
            Some(tv) => {
                if let Some(d) = diff(v, tv) {
                    m.insert(k.clone(), d);
                }
            }
            None => {
                m.insert(k.clone(), v.clone());
            }
        }
    }
    for k in t.keys().filter(|k| !a.contains_key(*k)) {
        m.insert(k.clone(), J::Null);
    }
    Some(J::Object(m))
}

/// Apply a [`diff`]. A `#RRGGBB(AA)` string over a 3- or 4-number array is a color.
fn patch(t: &mut J, d: &J) {
    match (t, d) {
        (J::Object(t), J::Object(d)) => {
            for (k, v) in d {
                match t.get_mut(k) {
                    Some(tv) => patch(tv, v),
                    None => {
                        t.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        (t @ J::Array(_), J::String(s)) if t.as_array().is_some_and(|a| matches!(a.len(), 3 | 4)) && s.starts_with('#') => {
            let n = t.as_array().map_or(4, Vec::len);
            *t = unhex(s, n).unwrap_or_else(|| d.clone());
        }
        (t, d) => *t = d.clone(),
    }
}

/// RFC 7396 merge patch (`null` removes a key).
fn merge_patch(t: &mut J, p: &J) {
    let J::Object(p) = p else {
        *t = p.clone();
        return;
    };
    if !t.is_object() {
        *t = json!({});
    }
    if let J::Object(t) = t {
        for (k, v) in p {
            if v.is_null() {
                t.remove(k);
            } else {
                merge_patch(t.entry(k.clone()).or_insert(J::Null), v);
            }
        }
    }
}

/// `#RRGGBB` (or `#RRGGBBAA`) when every channel is exactly an 8-bit value (as f32, the
/// precision hex colors load with).
fn hexify(c: &J) -> Option<String> {
    let a = c.as_array()?;
    let n: Vec<u8> = a
        .iter()
        .map(|v| {
            let v = v.as_f64()? as f32;
            let n = (v * 255.0).round();
            ((0.0..=255.0).contains(&n) && n / 255.0 == v || (n as u8) as f32 / 255.0 == v).then_some(n as u8)
        })
        .collect::<Option<_>>()?;
    match n.as_slice() {
        [r, g, b] | [r, g, b, 255] => Some(format!("#{r:02x}{g:02x}{b:02x}")),
        [r, g, b, a] => Some(format!("#{r:02x}{g:02x}{b:02x}{a:02x}")),
        _ => None,
    }
}

fn unhex(s: &str, n: usize) -> Option<J> {
    let c = assembly_motion_color::Rgba::from_hex(s)?;
    let v = [c.r, c.g, c.b, c.a];
    Some(json!(v[..n].iter().map(|x| *x as f64).collect::<Vec<_>>()))
}

/// Seconds with the fewest decimals (up to 6) that load back as the same tick, else the exact
/// fraction: a key on frame 535 at 30 fps is `"107/6"`, not `17.833333333333332`.
fn secs(t: Tick) -> J {
    let s = t.seconds();
    if let Some(r) = (0..7).map(|d| 10f64.powi(d)).map(|p| (s * p).round() / p).find(|r| Tick::from_seconds_f64(*r) == t) {
        return json!(r);
    }
    let (mut a, mut b) = (t.0.abs(), assembly_motion_time::TICKS_PER_SECOND);
    while b != 0 {
        (a, b) = (b, a % b);
    }
    json!(format!("{}/{}", t.0 / a, assembly_motion_time::TICKS_PER_SECOND / a))
}

/// Seconds, or `"num/den"` seconds.
fn tick(j: &J) -> R<Tick> {
    let frac = j.as_str().and_then(|s| s.split_once('/')).and_then(|(n, d)| Some((n.trim().parse::<i64>().ok()?, d.trim().parse::<i64>().ok()?)));
    if let Some((n, d)) = frac.filter(|(_, d)| *d > 0) {
        return Ok(Tick::from_units(n, d));
    }
    j.as_f64().filter(|s| s.is_finite()).map(Tick::from_seconds_f64).ok_or_else(|| format!("expected seconds or \"num/den\", got {j}"))
}

fn to_j<T: serde::Serialize>(v: &T) -> J {
    serde_json::to_value(v).unwrap_or(J::Null)
}

fn from_j<T: serde::de::DeserializeOwned>(j: J, what: &str) -> R<T> {
    serde_json::from_value(j).map_err(|e| format!("{what}: {e}"))
}

fn strip_uids(j: &mut J) {
    match j {
        J::Object(m) => {
            if m.contains_key("node") {
                m.remove("uid");
            }
            m.values_mut().for_each(strip_uids);
        }
        J::Array(a) => a.iter_mut().for_each(strip_uids),
        _ => {}
    }
}

fn add_uids(j: &mut J) {
    match j {
        J::Object(m) => {
            if m.contains_key("node") {
                m.entry("uid").or_insert(json!(0));
            }
            m.values_mut().for_each(add_uids);
        }
        J::Array(a) => a.iter_mut().for_each(add_uids),
        _ => {}
    }
}

fn raw(n: &Node) -> J {
    let mut j = to_j(n);
    strip_uids(&mut j);
    json!({ "raw": j })
}

fn unraw(j: &J) -> R<Node> {
    let mut j = j.clone();
    add_uids(&mut j);
    from_j(j, "raw property")
}

/// Fresh uids for a built layer's properties (`next` is the next free id).
fn renumber(g: &mut PropGroup, next: &mut u64) {
    g.uid = *next;
    *next += 1;
    for c in &mut g.children {
        match c {
            Node::Prop(p) => {
                p.uid = *next;
                *next += 1;
            }
            Node::Group(g) => renumber(g, next),
        }
    }
}

/// Reuse `old`'s uids wherever a node sits at the same match path (same match id and
/// occurrence), so an unchanged layer comes back identical.
fn adopt(new: &mut PropGroup, old: &PropGroup) {
    new.uid = old.uid;
    for i in 0..new.children.len() {
        let (m, k) = occurrence(&new.children, i);
        let Some(o) = old.children.iter().filter(|c| c.match_id() == m).nth(k) else { continue };
        match (&mut new.children[i], o) {
            (Node::Prop(p), Node::Prop(o)) => p.uid = o.uid,
            (Node::Group(g), Node::Group(o)) => adopt(g, o),
            _ => {}
        }
    }
}

/// Match id of child `i` and how many earlier siblings share it.
fn occurrence(children: &[Node], i: usize) -> (String, usize) {
    let m = children[i].match_id();
    (m.to_string(), children[..i].iter().filter(|c| c.match_id() == m).count())
}

fn seg(children: &[Node], i: usize) -> String {
    match occurrence(children, i) {
        (m, 0) => m,
        (m, k) => format!("{m}#{}", k + 1),
    }
}

fn same(a: &PropGroup, b: &PropGroup) -> bool {
    let mut a = to_j(a);
    let mut b = to_j(b);
    strip_uids(&mut a);
    strip_uids(&mut b);
    a.as_object().map(|m| m.get("children")) == b.as_object().map(|m| m.get("children"))
        && [("match"), ("name"), ("kind"), ("enabled")].iter().all(|k| a.get(*k) == b.get(*k))
}

// ---------------------------------------------------------------- per-comp context

/// Layer names of one comp (references by name, `#n` when a name repeats) plus the scratch
/// ids templates are built with and the layer size effect defaults scale to.
struct Cx {
    layers: Vec<(LayerId, String)>,
    ids: u64,
    size: [f64; 2],
    light: GlobalLight,
}

impl Cx {
    fn new(layers: Vec<(LayerId, String)>, light: GlobalLight) -> Cx {
        Cx { layers, ids: SCRATCH, size: [0.0; 2], light }
    }
    fn name(&self, id: LayerId) -> J {
        match self.layers.iter().position(|(l, _)| *l == id) {
            Some(i) if self.layers.iter().filter(|(_, n)| *n == self.layers[i].1).count() == 1 => json!(self.layers[i].1),
            Some(i) => json!(format!("#{}", i + 1)),
            None => json!(id.0),
        }
    }
    fn id(&self, j: &J) -> R<LayerId> {
        let s = j.as_str().ok_or_else(|| format!("layer references are names, got {j}"))?;
        let found = match s.strip_prefix('#').and_then(|i| i.parse::<usize>().ok()) {
            Some(i) => i.checked_sub(1).and_then(|i| self.layers.get(i)),
            None => self.layers.iter().find(|(_, n)| n == s),
        };
        found.map(|(id, _)| *id).ok_or_else(|| format!("no layer `{s}` in this composition"))
    }
    fn ids(&mut self) -> Ids<'_> {
        Ids(&mut self.ids)
    }
}

// ---------------------------------------------------------------- values, keys, properties

fn popup(t: &Property) -> Option<&[String]> {
    match &t.ui {
        ParamUi::Popup { options } if options.iter().enumerate().all(|(i, o)| !options[..i].contains(o)) => Some(options),
        _ => None,
    }
}

fn val(v: &Value, t: &Property, cx: &Cx) -> J {
    match v {
        Value::Text(doc) => {
            let base = t.value.as_text().cloned().unwrap_or_default();
            let mut d = match diff(&to_j(doc), &to_j(&base)) {
                Some(J::Object(m)) => m,
                _ => Map::new(),
            };
            d.insert("text".into(), json!(doc.text));
            for k in ["fill", "stroke"] {
                if let Some(h) = d.get(k).and_then(hexify) {
                    d.insert(k.into(), json!(h));
                }
            }
            J::Object(d)
        }
        Value::Layer(id) => id.map_or(J::Null, |id| cx.name(LayerId(id))),
        Value::Enum(i) if popup(t).is_some_and(|o| (*i as usize) < o.len()) => json!(popup(t).map(|o| &o[*i as usize])),
        Value::Path(p) if p.feather.is_empty() && p.in_tangents.iter().chain(&p.out_tangents).all(|t| *t == [0.0; 2]) => {
            json!({"points": p.vertices, "closed": p.closed})
        }
        Value::Color(c) => hexify(&json!(c)).filter(|h| t.value.coerce_json(&json!(h)).as_ref() == Some(v)).map_or_else(|| v.to_json(), |h| json!(h)),
        Value::Vec3([x, y, z]) if *z == 0.0 => json!([x, y]),
        Value::Path(p) => to_j(p),
        Value::Gradient(g) => to_j(g),
        _ => v.to_json(),
    }
}

fn unval(j: &J, t: &Property, cx: &Cx) -> R<Value> {
    let v = match (&t.value, j) {
        (Value::Text(base), J::Object(_)) => {
            let mut b = to_j(base);
            patch(&mut b, j);
            // `"justify": "center"` (any case, CSS-style words) as well as the native `"Center"`.
            if let Some(js) = b.get("justify").and_then(J::as_str) {
                b["justify"] =
                    to_j(&assembly_motion_keyframe::Justify::parse(js).ok_or_else(|| format!("unknown justify `{js}` (left, center, right, justifyLeft..)"))?);
            }
            Some(Value::Text(Box::new(from_j::<TextDoc>(b, "text")?)))
        }
        (Value::Layer(_), J::Null) => Some(Value::Layer(None)),
        (Value::Layer(_), _) => Some(Value::Layer(Some(cx.id(j)?.0))),
        (Value::Enum(_), J::String(s)) => popup(t).and_then(|o| popup_index(o, s)).map(|i| Value::Enum(i as u32)),
        (Value::Path(_), J::String(d)) => Some(Value::Path(path_d(d)?)),
        (Value::Path(_), J::Object(o)) if o.get("d").is_some_and(J::is_string) => Some(Value::Path(path_d(o["d"].as_str().unwrap_or_default())?)),
        (Value::Path(_), J::Object(o)) if o.contains_key("points") => {
            let points: Vec<[f64; 2]> = from_j(o["points"].clone(), "points")?;
            Some(Value::Path(ShapePath::polygon(&points, o.get("closed").and_then(J::as_bool).unwrap_or(true))))
        }
        _ => t.value.coerce_json(j),
    };
    v.ok_or_else(|| format!("`{}` can't take {j}", t.name))
}

const EASES: [&str; 5] = ["", "ease", "easeIn", "easeOut", "hold"];

/// A key with ease `mode`. On a spatial property (position, anchor..) the compact key's motion
/// path is straight (no spatial auto-Bezier); a curved key says `"spatial_auto": true`.
fn eased(t: Tick, v: Value, mode: &str, spatial: bool) -> Option<Keyframe> {
    let mut k = Keyframe::new(t, v);
    if spatial {
        k.spatial_auto = false;
    }
    match mode {
        "" | "linear" => {}
        "ease" => assembly_motion_keyframe::easy_ease(&mut k, true, true),
        "easeIn" => assembly_motion_keyframe::easy_ease(&mut k, true, false),
        "easeOut" => assembly_motion_keyframe::easy_ease(&mut k, false, true),
        "hold" => k = k.hold(),
        _ => return None,
    }
    Some(k)
}

fn key(k: &Keyframe, t: &Property, cx: &Cx) -> J {
    let (time, v) = (secs(k.time), val(&k.value, t, cx));
    if let Some(mode) = EASES.iter().find(|m| eased(k.time, k.value.clone(), m, t.spatial).as_ref() == Some(k)) {
        return if mode.is_empty() { json!([time, v]) } else { json!([time, v, mode]) };
    }
    // Otherwise the difference from the closest ease.
    let kj = to_j(k);
    let (mode, mut o) = EASES
        .iter()
        .filter_map(|m| Some((*m, diff(&kj, &to_j(&eased(k.time, k.value.clone(), m, t.spatial)?)).and_then(|d| d.as_object().cloned()).unwrap_or_default())))
        .min_by_key(|(_, d)| J::Object(d.clone()).to_string().len())
        .unwrap_or_default();
    o.remove("time");
    o.remove("value");
    o.insert("t".into(), time);
    o.insert("v".into(), v);
    if !mode.is_empty() {
        o.insert("ease".into(), json!(mode));
    }
    J::Object(o)
}

/// A popup option by name, any case, or by the start of one name (`"round"` is Round Cap; CSS's
/// `square` cap is Projecting Cap).
fn popup_index(options: &[impl AsRef<str>], s: &str) -> Option<usize> {
    let s = if s.eq_ignore_ascii_case("square") { "projecting" } else { s };
    let low = s.to_ascii_lowercase();
    options.iter().position(|o| o.as_ref().eq_ignore_ascii_case(s)).or_else(|| {
        let mut hits = options.iter().enumerate().filter(|(_, o)| o.as_ref().to_ascii_lowercase().starts_with(&low));
        match (hits.next(), hits.next()) {
            (Some((i, _)), None) if !low.is_empty() => Some(i),
            _ => None,
        }
    })
}

/// SVG path data (`"M40 220 C80 40 ..."`, arcs and relative commands included) as one path.
fn path_d(d: &str) -> R<ShapePath> {
    let mut paths = assembly_motion_path::from_kurbo(&assembly_motion_svg::parse_path_data(d));
    match paths.len() {
        1 => Ok(paths.remove(0)),
        0 => Err(format!("no path in `d` {d:?}")),
        n => Err(format!("`d` has {n} subpaths and a path item holds one: give each M... its own path item")),
    }
}

const EASE_HELP: &str = "use ease, easeIn, easeOut, hold, linear, or a CSS curve: ease-in, ease-out, ease-in-out, cubic-bezier(x1,y1,x2,y2)";

/// A key, and the CSS curve (`cubic-bezier(..)`, `ease-in`..) it gives the segment it starts.
fn unkey(j: &J, t: &Property, cx: &Cx) -> R<(Keyframe, Option<[f64; 4]>)> {
    let ease = |time, v: Value, mode: &str| match eased(time, v.clone(), mode, t.spatial) {
        Some(k) => Ok((k, None)),
        None => {
            assembly_motion_keyframe::css_curve(mode).map(|c| (Keyframe::new(time, v), Some(c))).ok_or_else(|| format!("unknown ease `{mode}` ({EASE_HELP})"))
        }
    };
    if let Some(a) = j.as_array() {
        let (time, v) = (tick(a.first().unwrap_or(&J::Null))?, unval(a.get(1).unwrap_or(&J::Null), t, cx)?);
        let mode = a.get(2).and_then(J::as_str).unwrap_or("");
        return ease(time, v, mode);
    }
    let o = j.as_object().ok_or_else(|| format!("a key is [seconds, value, ease?], got {j}"))?;
    let (time, v) = (tick(o.get("t").unwrap_or(&J::Null))?, unval(o.get("v").unwrap_or(&J::Null), t, cx)?);
    let mode = o.get("ease").and_then(J::as_str).unwrap_or("");
    let (k0, c) = ease(time, v.clone(), mode)?;
    let mut b = to_j(&k0);
    let mut rest = j.clone();
    if let Some(m) = rest.as_object_mut() {
        for k in ["t", "v", "ease"] {
            m.remove(k);
        }
    }
    patch(&mut b, &rest);
    let mut k: Keyframe = from_j(b, "key")?;
    (k.time, k.value) = (time, v);
    Ok((k, c))
}

fn is_prop_object(j: &J) -> bool {
    j.as_object().is_some_and(|o| o.contains_key("keys") || o.contains_key("expr") || o.contains_key("value"))
}

/// `p` written against its template `t` (`None`: unchanged).
fn prop(p: &Property, t: &Property, cx: &Cx) -> Option<J> {
    let meta_same = Property { uid: t.uid, value: t.value.clone(), keys: t.keys.clone(), expr: t.expr.clone(), ..p.clone() } == *t;
    if meta_same && p.value == t.value && p.keys == t.keys && p.expr == t.expr {
        return None;
    }
    let whole = || raw(&Node::Prop(p.clone()));
    if !meta_same {
        return Some(whole());
    }
    let out = if p.keys.is_empty() && p.expr.is_none() {
        val(&p.value, t, cx)
    } else {
        let mut o = Map::new();
        if !p.keys.is_empty() {
            o.insert("keys".into(), json!(p.keys.iter().map(|k| key(k, t, cx)).collect::<Vec<_>>()));
        }
        if p.value != t.value {
            o.insert("value".into(), val(&p.value, t, cx));
        }
        match &p.expr {
            Some(e) if e.enabled => o.insert("expr".into(), json!(e.text)),
            Some(e) => o.insert("expr".into(), json!({"text": e.text, "enabled": false})),
            None => None,
        };
        J::Object(o)
    };
    // Anything without an exact compact form goes raw.
    let back = unprop(&out, t, cx).ok().map(|mut b| {
        b.uid = p.uid;
        b
    });
    Some(if back.as_ref() == Some(p) { out } else { whole() })
}

fn unprop(j: &J, t: &Property, cx: &Cx) -> R<Property> {
    if let Some(r) = j.get("raw") {
        return match unraw(r)? {
            Node::Prop(p) => Ok(p),
            Node::Group(_) => Err(format!("`{}` is a property, not a group", t.name)),
        };
    }
    let mut p = t.clone();
    if !is_prop_object(j) {
        p.value = unval(j, t, cx)?;
        return Ok(p);
    }
    if let Some(v) = j.get("value") {
        p.value = unval(v, t, cx)?;
    }
    if let Some(keys) = j.get("keys") {
        let keys = keys.as_array().ok_or("keys must be a list")?;
        let mut keys = keys.iter().map(|k| unkey(k, t, cx)).collect::<R<Vec<_>>>()?;
        keys.sort_by_key(|(k, _)| k.time);
        p.keys = keys.iter().map(|(k, _)| k.clone()).collect();
        for (i, c) in keys.iter().enumerate().filter_map(|(i, (_, c))| Some((i, (*c)?))) {
            assembly_motion_keyframe::css_ease(&mut p.keys, i, c, t.spatial);
        }
    }
    p.expr = match j.get("expr") {
        None | Some(J::Null) => None,
        Some(J::String(s)) => Some(assembly_motion_project::Expression { text: s.clone(), enabled: true }),
        Some(e) => Some(from_j(e.clone(), "expr")?),
    };
    Ok(p)
}

// ---------------------------------------------------------------- groups and list items

/// Lists hold instances (effects, masks, shape items, text animators): written as arrays.
fn is_list(t: &PropGroup) -> bool {
    t.children.iter().all(|c| matches!(c, Node::Group(g) if g.kind != GroupKind::Plain))
}

/// The fresh instance a list item is written against: `key` names its kind (an effect's display
/// name, `mask`, a shape item kind, `animator`, a selector or animator property), `index` is its
/// place in the list and `nth` how many earlier items share the key.
fn template(list: &str, key: &str, index: usize, nth: usize, cx: &mut Cx) -> Option<Node> {
    let size = cx.size;
    let ids = &mut cx.ids();
    let g = match list {
        "effects" => {
            let spec = assembly_motion_effects::lookup(key)?;
            let name = if nth == 0 { spec.name.to_string() } else { format!("{} {}", spec.name, nth + 1) };
            assembly_motion_effects::instantiate(spec, ids, &name, size)
        }
        "masks" if key == "mask" => {
            build::mask(ids, &format!("Mask {}", index + 1), ShapePath::default(), Default::default(), crate::prefs::mask_color(true, index))
        }
        "contents" => crate::commands::shape_item(ids, key)?,
        "animators" if key == "animator" => build::text_animator(ids, &format!("Animator {}", index + 1), vec![]),
        "selectors" => {
            let (kind, label) =
                [("range", "Range"), ("wiggly", "Wiggly"), ("expression", "Expression")].into_iter().find(|(k, _)| key.strip_suffix("Selector") == Some(*k))?;
            build::text_selector(ids, kind, &format!("{label} Selector {}", nth + 1))?
        }
        "properties" => {
            let p = [false, true]
                .iter()
                .flat_map(|d3| build::TEXT_ANIMATOR_KINDS.iter().flat_map(|(k, _)| build::text_anim_props(&mut Ids(&mut 0), k, *d3)).collect::<Vec<_>>())
                .find(|p| p.match_id == key)?;
            return Some(Node::Prop(Property { uid: ids.alloc(), ..p }));
        }
        _ => return None,
    };
    Some(Node::Group(g))
}

/// A group a command adds to a fixed group (written `{"_add": settings, "_at": index}`).
fn extra_template(parent: &str, key: &str, cx: &mut Cx) -> Option<PropGroup> {
    let light = cx.light.clone();
    let ids = &mut cx.ids();
    match parent {
        "layer" if key == styles::GROUP => Some(styles::layer_styles(ids, &light)),
        styles::GROUP => styles::style(ids, key),
        _ => None,
    }
}

/// Keys a list item could be written under (the first that fits wins).
fn item_keys(c: &Node) -> Vec<String> {
    match c {
        Node::Group(g) => match &g.kind {
            GroupKind::Effect { effect } => assembly_motion_effects::find(effect).map(|s| vec![s.name.to_string()]).unwrap_or_default(),
            GroupKind::Mask { .. } => vec!["mask".into()],
            _ if g.match_id == "star" && g.get("type").is_some_and(|p| p.value == Value::Enum(1)) => vec!["polygon".into(), "star".into()],
            _ => vec![g.match_id.clone()],
        },
        Node::Prop(p) => vec![p.match_id.clone()],
    }
}

fn group(a: &PropGroup, t: &PropGroup, cx: &mut Cx) -> Option<J> {
    if same(a, t) {
        return None;
    }
    let whole = || raw(&Node::Group(a.clone()));
    let headers = |g: &PropGroup| (g.match_id.clone(), g.name.clone(), g.enabled, g.kind.clone());
    if is_list(t) {
        if headers(a) != headers(t) {
            return Some(whole());
        }
        let mut items = Vec::new();
        for (i, c) in a.children.iter().enumerate() {
            let keys = item_keys(c);
            let nth = |k: &str| a.children[..i].iter().filter(|o| item_keys(o).first().map(String::as_str) == Some(k)).count();
            let written = keys.iter().find_map(|k| {
                let tmpl = template(&a.match_id, k, i, nth(k), cx)?;
                let body = match (c, &tmpl) {
                    (Node::Group(g), Node::Group(tg)) if g.match_id == tg.match_id => group(g, tg, cx).unwrap_or(json!({})),
                    (Node::Prop(p), Node::Prop(tp)) if p.match_id == tp.match_id => prop(p, tp, cx).unwrap_or_else(|| val(&p.value, tp, cx)),
                    _ => return None,
                };
                (body.get("raw").is_none()).then(|| json!({ k.clone(): body }))
            });
            items.push(written.unwrap_or_else(|| raw(c)));
        }
        return Some(J::Array(items));
    }
    let mut m = Map::new();
    if a.name != t.name {
        m.insert("_name".into(), json!(a.name));
    }
    if a.enabled != t.enabled {
        m.insert("_enabled".into(), json!(a.enabled));
    }
    if let Some(d) = diff(&to_j(&a.kind), &to_j(&t.kind)) {
        m.insert("_kind".into(), d);
    }
    if a.match_id != t.match_id {
        return Some(whole());
    }
    let tkeys: Vec<String> = (0..t.children.len()).map(|i| seg(&t.children, i)).collect();
    let mut last = None;
    let mut matched = vec![false; t.children.len()];
    for (i, c) in a.children.iter().enumerate() {
        let k = seg(&a.children, i);
        let j = tkeys.iter().position(|tk| *tk == k);
        let body = match (c, j.map(|j| &t.children[j])) {
            (Node::Prop(p), Some(Node::Prop(tp))) => prop(p, tp, cx),
            (Node::Group(g), Some(Node::Group(tg))) => group(g, tg, cx),
            (_, Some(_)) => return Some(whole()),
            (_, None) => {
                let added = match c {
                    Node::Group(g) => extra_template(&a.match_id, &g.match_id, cx).map(|tg| group(g, &tg, cx).unwrap_or(json!({}))),
                    Node::Prop(_) => None,
                };
                let mut r = match added.filter(|b| b.get("raw").is_none()) {
                    Some(b) => json!({ "_add": b }),
                    None => raw(c),
                };
                r["_at"] = json!(i);
                m.insert(k, r);
                continue;
            }
        };
        let j = j.unwrap_or(0);
        if last.is_some_and(|l| l > j) {
            return Some(whole());
        }
        (last, matched[j]) = (Some(j), true);
        if let Some(b) = body {
            m.insert(k, b);
        }
    }
    for (_, k) in tkeys.into_iter().enumerate().filter(|(j, _)| !matched[*j]) {
        m.insert(k, J::Null);
    }
    Some(J::Object(m))
}

fn ungroup(j: &J, t: &PropGroup, cx: &mut Cx) -> R<PropGroup> {
    if let Some(r) = j.get("raw") {
        return match unraw(r)? {
            Node::Group(g) => Ok(g),
            Node::Prop(_) => Err(format!("`{}` is a group, not a property", t.name)),
        };
    }
    let mut g = t.clone();
    if let Some(items) = j.as_array() {
        g.children.clear();
        for (i, it) in items.iter().enumerate() {
            let node = match it.get("raw") {
                Some(r) => unraw(r)?,
                None => {
                    let o = it.as_object().filter(|o| o.len() == 1).ok_or_else(|| format!("each `{}` item is {{kind: settings}}, got {it}", t.match_id))?;
                    let (k, body) = o.iter().next().ok_or("empty item")?;
                    let nth = items[..i].iter().filter(|o| o.as_object().and_then(|o| o.keys().next()) == Some(k)).count();
                    match template(&t.match_id, k, i, nth, cx).ok_or_else(|| format!("unknown `{}` item `{k}`", t.match_id))? {
                        Node::Group(tg) => Node::Group(ungroup(body, &tg, cx)?),
                        Node::Prop(tp) => Node::Prop(unprop(body, &tp, cx)?),
                    }
                }
            };
            g.children.push(node);
        }
        return Ok(g);
    }
    let o = j.as_object().ok_or_else(|| format!("`{}` takes an object of properties, got {j}", t.name))?;
    let mut kids: Vec<Option<Node>> = t.children.iter().cloned().map(Some).collect();
    let mut extra = Vec::new();
    for (k, v) in o {
        match k.as_str() {
            "_name" => g.name = v.as_str().ok_or("_name must be text")?.into(),
            "_enabled" => g.enabled = v.as_bool().ok_or("_enabled must be true or false")?,
            "_kind" => {
                let mut kind = to_j(&g.kind);
                patch(&mut kind, v);
                g.kind = from_j(kind, "_kind")?;
            }
            _ => {
                let i = t.node(k).and_then(|n| t.children.iter().position(|c| c.uid() == n.uid()));
                match i {
                    Some(i) if v.is_null() => kids[i] = None,
                    Some(i) => {
                        kids[i] = Some(match &t.children[i] {
                            Node::Prop(p) => Node::Prop(unprop(v, p, cx)?),
                            Node::Group(tg) => Node::Group(ungroup(v, tg, cx)?),
                        })
                    }
                    None => {
                        let at = v.get("_at").and_then(J::as_u64).map_or(usize::MAX, |a| a as usize);
                        let base = k.split('#').next().unwrap_or(k);
                        let node = match (v.get("raw"), v.get("_add")) {
                            (Some(r), _) => unraw(r)?,
                            (None, Some(b)) => {
                                let tg = extra_template(&t.match_id, base, cx).ok_or_else(|| format!("`{}` can't add `{k}`", t.name))?;
                                Node::Group(ungroup(b, &tg, cx)?)
                            }
                            _ => return Err(format!("`{}` has no property `{k}`", t.name)),
                        };
                        extra.push((at, node));
                    }
                }
            }
        }
    }
    g.children = kids.into_iter().flatten().collect();
    extra.sort_by_key(|(at, _)| *at);
    for (at, n) in extra {
        g.children.insert(at.min(g.children.len()), n);
    }
    Ok(g)
}

// ---------------------------------------------------------------- layers

/// A fresh layer of `source` (what the layer commands start from), built with scratch ids.
fn template_layer(p: &Project, comp: &Comp, source: LayerSource, name: &str) -> Layer {
    let mut scratch = Project { next_id: SCRATCH, ..Default::default() };
    if let Some(it) = source.item().and_then(|i| p.item(i)) {
        scratch.items.insert(it.id, it.clone());
    }
    let size = match &source {
        LayerSource::Scene3d(_) | LayerSource::Code(_) => (comp.width, comp.height),
        s => s.item().and_then(|i| p.item(i)).and_then(Item::dimensions).unwrap_or((0, 0)),
    };
    let mut l = build::layer(&mut scratch, comp, name, source, size, None);
    l.name = name.into();
    l
}

/// The layer size effect defaults scale to (as `effect.apply` measures it).
fn fx_size(p: &Project, comp: &Comp, l: &Layer) -> [f64; 2] {
    let (w, h) = match l.source {
        LayerSource::Scene3d(_) | LayerSource::Code(_) => (comp.width, comp.height),
        _ => assembly_motion_render::source_size(p, l),
    };
    if w == 0 { [comp.width as f64, comp.height as f64] } else { [w as f64, h as f64] }
}

const SOURCES: [&str; 12] = ["text", "shape", "solid", "comp", "footage", "null", "camera", "light", "primitive", "model", "scene3d", "code"];
const HOISTED: [&str; 3] = ["effects", "masks", "props"];
/// Layer fields a default layer doesn't write.
const UNWRITTEN: [&str; 3] = ["markers_locked", "environment", "environment_background"];
const TIMES: [(&str, &str); 3] = [("in", "in_point"), ("out", "out_point"), ("start", "start_time")];

fn item_fields(it: &Item, default_label: assembly_motion_color::Label, keys: &Keys, m: &mut Map) {
    let tmpl = Item { label: default_label, comment: String::new(), proxy: None, ..it.clone() };
    if let Some(J::Object(d)) = diff(&to_j(it), &to_j(&tmpl)) {
        m.extend(d);
    }
    m.remove("parent");
    if let Some(f) = it.parent {
        m.insert("folder".into(), json!(keys.folders.get(&f)));
    }
}

/// Item ids to spec keys (names, `name (2)` when a name repeats).
#[derive(Default)]
struct Keys {
    items: HashMap<ItemId, String>,
    folders: HashMap<ItemId, String>,
}

fn layer_spec(p: &Project, cid: ItemId, c: &Comp, l: &Layer, keys: &Keys, cx: &mut Cx, scene_ref: &dyn Fn(&str, &Layer) -> J) -> J {
    let t = template_layer(p, c, l.source.clone(), &l.name);
    let mut m = Map::new();
    m.insert("name".into(), json!(l.name));
    let key = |id: &ItemId| json!(keys.items.get(id));
    let source = match &l.source {
        LayerSource::Text => None,
        LayerSource::Shape => Some(("shape", json!([]))),
        LayerSource::Solid { item } => {
            let mut s = Map::new();
            if let Some(it) = p.item(*item)
                && let ItemKind::Solid(sol) = &it.kind
            {
                s.insert("color".into(), hexify(&json!(sol.color)).map_or(json!(sol.color), |h| json!(h)));
                s.insert("size".into(), json!([sol.width, sol.height]));
                if sol.pixel_aspect != 1.0 {
                    s.insert("pixelAspect".into(), json!(sol.pixel_aspect));
                }
                if it.name != l.name {
                    s.insert("name".into(), json!(it.name));
                }
                item_fields(it, assembly_motion_color::Label::Red, keys, &mut s);
                if s.get("folder") == Some(&json!("Solids")) {
                    s.remove("folder");
                } else {
                    s.entry("folder").or_insert(J::Null);
                }
            }
            Some(("solid", J::Object(s)))
        }
        LayerSource::Comp { item } => Some(("comp", key(item))),
        LayerSource::Footage { item } => Some(("footage", key(item))),
        LayerSource::Model { item } => Some(("model", key(item))),
        LayerSource::Null => Some(("null", json!(true))),
        LayerSource::Camera => Some(("camera", json!(true))),
        LayerSource::Light { kind } => Some(("light", to_j(kind))),
        LayerSource::Primitive { kind } => Some(("primitive", to_j(kind))),
        LayerSource::Scene3d(s) => {
            let mut o = Map::new();
            o.insert("scene".into(), scene_ref(keys.items.get(&cid).map_or("", String::as_str), l));
            if s.use_comp_camera {
                o.insert("useCompCamera".into(), json!(true));
            }
            Some(("scene3d", J::Object(o)))
        }
        // A 2D code layer: its script and controls, as stored.
        LayerSource::Code(code) => Some(("code", to_j(code))),
    };
    if let Some((k, v)) = source {
        m.insert(k.into(), v);
    }
    // Layer fields (timing, switches, blend mode, parent…): serde names, times in seconds,
    // layer references by name.
    let mut a = to_j(l);
    let mut b = to_j(&t);
    for j in [&mut a, &mut b] {
        if let Some(o) = j.as_object_mut() {
            for k in ["id", "name", "source", "props"] {
                o.remove(k);
            }
        }
    }
    for (short, long) in TIMES {
        if a[long] != b[long] {
            m.insert(short.into(), secs(Tick(a[long].as_i64().unwrap_or(0))));
        }
        a.as_object_mut().map(|o| o.remove(long));
        b.as_object_mut().map(|o| o.remove(long));
    }
    if let Some(id) = l.parent {
        a["parent"] = cx.name(id);
    }
    if let Some(mt) = &l.track_matte {
        a["track_matte"]["layer"] = cx.name(mt.layer);
    }
    if let Some(J::Object(d)) = diff(&a, &b) {
        m.extend(d);
    }
    // Properties: transform props at the top, then text, shape contents, effects and masks.
    cx.size = fx_size(p, c, l);
    let d = group(&l.props, &t.props, cx);
    let mut d = match d {
        Some(J::Object(d)) => d,
        Some(other) => {
            m.insert("props".into(), other);
            return J::Object(m);
        }
        None => Map::new(),
    };
    if let Some(J::Object(tr)) = d.get("transform")
        && tr.iter().all(|(k, v)| !k.starts_with('_') && !v.is_null() && v.get("_at").is_none())
    {
        m.extend(tr.clone());
        d.remove("transform");
    }
    for k in ["effects", "masks"] {
        if let Some(v) = d.remove(k).filter(J::is_array) {
            m.insert(k.into(), v);
        }
    }
    if matches!(l.source, LayerSource::Shape)
        && let Some(v) = d.remove("contents").filter(J::is_array)
    {
        m.insert("shape".into(), v);
    }
    if matches!(l.source, LayerSource::Text) {
        let base = t.props.prop("text/sourceText");
        let st = d.get_mut("text").and_then(J::as_object_mut).and_then(|tm| tm.remove("sourceText"));
        let st = st.or_else(|| base.map(|b| val(&b.value, b, cx))).unwrap_or(json!({"text": ""}));
        m.insert("text".into(), st);
        if d.get("text").is_some_and(|tm| tm.as_object().is_some_and(Map::is_empty)) {
            d.remove("text");
        }
    }
    if !d.is_empty() {
        m.insert("props".into(), J::Object(d));
    }
    J::Object(m)
}

/// Comps reachable from `root` (root first): precomp layers.
fn nested(c: &Comp) -> Vec<ItemId> {
    c.layers
        .iter()
        .filter_map(|l| match &l.source {
            LayerSource::Comp { item } => Some(*item),
            _ => None,
        })
        .collect()
}

/// The spec of composition `root` and every composition nested in it. `scene_ref` writes the
/// reference a 3D Scene layer's scene document is fetched back by (comp key, layer).
pub fn to_spec(p: &Project, root: ItemId, scene_ref: &dyn Fn(&str, &Layer) -> J) -> R<J> {
    let mut order = vec![root];
    let mut i = 0;
    while i < order.len() {
        let c = p.comp(order[i]).ok_or_else(|| format!("missing composition {}", order[i].0))?;
        for id in nested(c) {
            if !order.contains(&id) && p.comp(id).is_some() {
                order.push(id);
            }
        }
        i += 1;
    }
    let footage: Vec<ItemId> = order
        .iter()
        .filter_map(|id| p.comp(*id))
        .flat_map(|c| {
            c.layers.iter().filter_map(|l| matches!(l.source, LayerSource::Footage { .. } | LayerSource::Model { .. }).then(|| l.source.item()).flatten())
        })
        .fold(vec![], |mut v, id| {
            if !v.contains(&id) {
                v.push(id);
            }
            v
        });
    let mut keys = Keys::default();
    let mut taken: Vec<String> = vec![];
    for id in order.iter().chain(&footage) {
        let name = p.item(*id).map_or(String::new(), |i| i.name.clone());
        let mut k = name.clone();
        let mut n = 1;
        while taken.contains(&k) {
            n += 1;
            k = format!("{name} ({n})");
        }
        taken.push(k.clone());
        keys.items.insert(*id, k);
    }
    for it in p.items.values().filter(|i| i.is_folder()) {
        keys.folders.insert(it.id, it.name.clone());
    }
    let mut comps = Map::new();
    for id in &order {
        let (Some(it), Some(c)) = (p.item(*id), p.comp(*id)) else { continue };
        let key = keys.items.get(id).cloned().unwrap_or_default();
        let mut m = Map::new();
        if key != it.name {
            m.insert("name".into(), json!(it.name));
        }
        m.insert("size".into(), json!([c.width, c.height]));
        m.insert("fps".into(), if c.frame_rate.den == 1 { json!(c.frame_rate.num) } else { json!([c.frame_rate.num, c.frame_rate.den]) });
        m.insert("duration".into(), secs(c.duration));
        let strip = |c: &Comp| {
            let mut j = to_j(c);
            if let Some(o) = j.as_object_mut() {
                for k in ["layers", "width", "height", "frame_rate", "duration"] {
                    o.remove(k);
                }
            }
            j
        };
        if let Some(J::Object(d)) = diff(&strip(c), &strip(&Comp::new(c.width, c.height, c.frame_rate, c.duration))) {
            m.extend(d);
        }
        if let Some(h) = m.get("background").and_then(hexify) {
            m.insert("background".into(), json!(h));
        }
        item_fields(it, assembly_motion_color::Label::Sandstone, &keys, &mut m);
        let mut cx = Cx::new(c.layers.iter().map(|l| (l.id, l.name.clone())).collect(), c.global_light.clone());
        let layers: Vec<J> = c.layers.iter().map(|l| layer_spec(p, *id, c, l, &keys, &mut cx, scene_ref)).collect();
        m.insert("layers".into(), J::Array(layers));
        comps.insert(key, J::Object(m));
    }
    let mut out = json!({"format": FORMAT, "root": keys.items.get(&root), "comps": comps});
    if !footage.is_empty() {
        let mut f = Map::new();
        for id in &footage {
            let Some(it) = p.item(*id) else { continue };
            let ItemKind::Footage(ft) = &it.kind else { continue };
            let mut m = match diff(&to_j(ft), &to_j(&Footage::default())) {
                Some(J::Object(m)) => m,
                _ => Map::new(),
            };
            let key = keys.items.get(id).cloned().unwrap_or_default();
            if key != it.name {
                m.insert("name".into(), json!(it.name));
            }
            item_fields(it, assembly_motion_color::Label::None, &keys, &mut m);
            f.insert(key, J::Object(m));
        }
        out["footage"] = J::Object(f);
    }
    if let Some(d) = diff(&to_j(&p.settings), &to_j(&ProjectSettings::default())) {
        out["settings"] = d;
    }
    Ok(out)
}

// ---------------------------------------------------------------- building

struct Builder<'a> {
    p: Project,
    old: Option<&'a Project>,
    /// Old items already reused.
    used: Vec<ItemId>,
    comps: HashMap<String, ItemId>,
    footage: HashMap<String, ItemId>,
}

impl Builder<'_> {
    /// An id for a new item named `name` of `kind`: the old project's (same name and kind,
    /// not yet reused) or a fresh one.
    fn item_id(&mut self, name: &str, kind: &str) -> ItemId {
        let old = self.old.and_then(|o| o.items.values().find(|i| i.name == name && i.type_name() == kind && !self.used.contains(&i.id)).map(|i| i.id));
        match old {
            Some(id) => {
                self.used.push(id);
                id
            }
            None => ItemId(self.p.alloc()),
        }
    }
    fn folder(&mut self, j: Option<&J>, default: Option<&str>) -> R<Option<ItemId>> {
        let name = match j {
            Some(J::Null) => return Ok(None),
            Some(v) => v.as_str().ok_or("folder must be a name")?,
            None => match default {
                Some(d) => d,
                None => return Ok(None),
            },
        };
        if let Some(f) = self.p.folder_named(name) {
            return Ok(Some(f));
        }
        let mut item = self.old.and_then(|o| o.items.values().find(|i| i.is_folder() && i.name == name).cloned());
        if let Some(i) = &mut item {
            i.parent = None;
        }
        let item = item.unwrap_or_else(|| Item {
            id: ItemId(self.p.alloc()),
            name: name.into(),
            label: if name == "Solids" { assembly_motion_color::Label::Yellow } else { assembly_motion_color::Label::None },
            comment: String::new(),
            parent: None,
            kind: ItemKind::Folder,
            proxy: None,
        });
        let id = item.id;
        self.p.items.insert(id, item);
        Ok(Some(id))
    }
    /// Item `id` with the item fields of `o` (label, comment, folder).
    fn insert(&mut self, id: ItemId, name: &str, label: assembly_motion_color::Label, kind: ItemKind, o: &Map, folder: Option<&str>) -> R<()> {
        let parent = self.folder(o.get("folder"), folder)?;
        let mut j = to_j(&Item { id, name: name.into(), label, comment: String::new(), parent, kind: ItemKind::Folder, proxy: None });
        for k in ["label", "comment", "proxy"] {
            if let Some(v) = o.get(k) {
                j[k] = v.clone();
            }
        }
        let mut item: Item = from_j(j, name)?;
        item.kind = kind;
        self.p.items.insert(id, item);
        Ok(())
    }
}

fn obj<'a>(j: &'a J, what: &str) -> R<&'a Map> {
    j.as_object().ok_or_else(|| format!("{what} must be an object"))
}

fn frame_rate(j: &J) -> R<FrameRate> {
    match j {
        J::Array(a) if a.len() == 2 => Ok(FrameRate::new(a[0].as_i64().unwrap_or(0), a[1].as_i64().unwrap_or(0))),
        _ => {
            let f = j.as_f64().filter(|f| *f > 0.0 && *f <= 1000.0).ok_or_else(|| format!("fps must be a number or [num, den], got {j}"))?;
            Ok(if f.fract() == 0.0 { FrameRate::new(f as i64, 1) } else { FrameRate::new((f * 1001.0).round() as i64, 1001) })
        }
    }
}

fn snake(k: &str) -> String {
    k.chars().flat_map(|c| if c.is_ascii_uppercase() { vec!['_', c.to_ascii_lowercase()] } else { vec![c] }).collect()
}

impl Builder<'_> {
    fn source(&mut self, m: &Map, name: &str, scene: &dyn Fn(&J) -> Option<Arc<J>>) -> R<LayerSource> {
        let found: Vec<&str> = SOURCES.iter().copied().filter(|k| m.contains_key(*k)).collect();
        let [k] = found[..] else { return Err(format!("layer `{name}` needs exactly one of {}", SOURCES.join(", "))) };
        let v = m.get(k).unwrap_or(&J::Null);
        let item =
            |map: &HashMap<String, ItemId>| v.as_str().and_then(|n| map.get(n).copied()).ok_or_else(|| format!("layer `{name}`: no {k} `{v}` in the spec"));
        Ok(match k {
            "text" => LayerSource::Text,
            "shape" => LayerSource::Shape,
            "null" => LayerSource::Null,
            "camera" => LayerSource::Camera,
            "light" => LayerSource::Light { kind: from_j(v.clone(), "light")? },
            "primitive" => LayerSource::Primitive { kind: from_j(v.clone(), "primitive")? },
            "comp" => LayerSource::Comp { item: item(&self.comps)? },
            "footage" => LayerSource::Footage { item: item(&self.footage)? },
            "model" => LayerSource::Model { item: item(&self.footage)? },
            "code" => {
                let mut c: CodeLayer = from_j(v.clone(), "code")?;
                // layer.newCode's engine-first rule: a new code layer says why. A spec without one
                // keeps the reason of the old project's layer running the same script (none for a
                // layer from before the rule), so writing a spec back never erases it.
                if c.why.trim().chars().count() < MIN_WHY_CHARS {
                    let old = self.old.into_iter().flat_map(|o| o.comps()).flat_map(|(_, k)| &k.layers);
                    c.why = old
                        .filter_map(|l| match &l.source {
                            LayerSource::Code(x) if x.code == c.code => Some(x.why.clone()),
                            _ => None,
                        })
                        .max_by_key(String::len)
                        .ok_or_else(|| {
                            format!("code layer `{name}`: `why` must say what the layers, text/shape animators and effects can't do here (code layers are for what they can't express)")
                        })?;
                }
                LayerSource::Code(Box::new(c))
            }
            "solid" => {
                let o = obj(v, "solid")?;
                let mut color = json!([0.0, 0.0, 0.0]);
                patch(&mut color, o.get("color").unwrap_or(&json!("#000000")));
                let size = dims(o.get("size").ok_or_else(|| format!("solid `{name}` needs a size"))?, "solid size", 1)?;
                let solid = Solid {
                    color: from_j(color, "solid color")?,
                    width: size[0],
                    height: size[1],
                    pixel_aspect: o.get("pixelAspect").and_then(J::as_f64).unwrap_or(1.0),
                };
                let item_name = o.get("name").and_then(J::as_str).unwrap_or(name).to_string();
                let id = self.item_id(&item_name, "Solid");
                self.insert(id, &item_name, assembly_motion_color::Label::Red, ItemKind::Solid(solid), o, Some("Solids"))?;
                LayerSource::Solid { item: id }
            }
            _ => {
                let o = obj(v, "scene3d")?;
                let doc = o
                    .get("scene")
                    .and_then(scene)
                    .ok_or_else(|| format!("3D Scene layer `{name}`: its scene reference doesn't resolve (add scenes with compose3d.addSceneLayer)"))?;
                LayerSource::Scene3d(Box::new(Scene3dLayer {
                    scene: doc,
                    use_comp_camera: o.get("useCompCamera").and_then(J::as_bool).unwrap_or(false),
                    textures: None,
                }))
            }
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn layer(&mut self, comp: &Comp, m: &Map, id: LayerId, cx: &mut Cx, scene: &dyn Fn(&J) -> Option<Arc<J>>, old: Option<&Layer>) -> R<Layer> {
        let name = match m.get("name") {
            Some(n) => n.as_str().ok_or("layer names are text")?.to_string(),
            None => {
                m.get("text").and_then(|t| t.as_str().or_else(|| t["text"].as_str())).map(|t| t.chars().take(40).collect()).unwrap_or_else(|| "Layer".into())
            }
        };
        let source = self.source(m, &name, scene)?;
        let t = template_layer(&self.p, comp, source, &name);
        let mut fields = to_j(&t);
        let mut tr = Map::new();
        let mut props = m.get("props").cloned().unwrap_or(json!({}));
        if !props.is_object() {
            props = json!({"_whole": props});
        }
        for (k, v) in m {
            let k = k.as_str();
            if k == "name" || HOISTED.contains(&k) || SOURCES.contains(&k) {
                continue;
            }
            if let Some((_, long)) = TIMES.iter().find(|(s, _)| *s == k) {
                fields[long] = json!(tick(v)?.0);
                continue;
            }
            let field = [k.to_string(), snake(k)].into_iter().find(|f| {
                (fields.get(f).is_some() || UNWRITTEN.contains(&f.as_str()))
                    && !["id", "source", "props", "in_point", "out_point", "start_time"].contains(&f.as_str())
            });
            if let Some(f) = field {
                let mut v = v.clone();
                match f.as_str() {
                    "parent" if !v.is_null() => v = json!(cx.id(&v)?.0),
                    "track_matte" if !v["layer"].is_null() => v["layer"] = json!(cx.id(&v["layer"])?.0),
                    _ => {}
                }
                patch(&mut fields[&f], &v);
            } else if t.props.group("transform").and_then(|g| g.node(k)).is_some() {
                tr.insert(k.into(), v.clone());
            } else {
                return Err(format!("layer `{name}` has no setting `{k}`"));
            }
        }
        // Rebuild the property difference the spec spread over the layer.
        if let Some(w) = props.get("_whole").cloned() {
            props = w;
        } else {
            if !tr.is_empty() {
                merge_into(&mut props, "transform", J::Object(tr));
            }
            for k in ["effects", "masks"] {
                if let Some(v) = m.get(k) {
                    props[k] = v.clone();
                }
            }
            if let Some(v) = m.get("shape") {
                props["contents"] = v.clone();
            }
            if let Some(v) = m.get("text") {
                merge_into(&mut props, "text", json!({ "sourceText": v }));
            }
        }
        let mut l: Layer = from_j(fields, &name)?;
        cx.size = fx_size(&self.p, comp, &l);
        l.props = ungroup(&props, &t.props, cx).map_err(|e| format!("layer `{name}`: {e}"))?;
        renumber(&mut l.props, &mut self.p.next_id);
        if let Some(o) = old {
            adopt(&mut l.props, &o.props);
        }
        l.id = id;
        Ok(l)
    }
}

fn merge_into(j: &mut J, k: &str, v: J) {
    let J::Object(v) = v else { return };
    let slot = j.as_object_mut().map(|o| o.entry(k.to_string()).or_insert(json!({})));
    if let Some(J::Object(s)) = slot {
        s.extend(v);
    }
}

/// Build the project a spec describes. With `old` (the graphic being replaced and its root
/// comp), items and layers that keep their names keep their ids and property uids, and the
/// root keeps its id, so an unchanged spec rebuilds `old` exactly. `scene` fetches a 3D Scene
/// layer's scene document by the reference [`to_spec`] wrote. Returns the project and its root.
pub fn from_spec(spec: &J, old: Option<(&Project, ItemId)>, scene: &dyn Fn(&J) -> Option<Arc<J>>) -> R<(Project, ItemId)> {
    let s = obj(spec, "the spec")?;
    if let Some(f) = s.get("format").and_then(J::as_str).filter(|f| *f != FORMAT) {
        return Err(format!("unknown spec format `{f}` (this editor reads {FORMAT})"));
    }
    let comps = obj(s.get("comps").ok_or("the spec needs comps")?, "comps")?;
    let root_key = match s.get("root") {
        Some(r) => r.as_str().ok_or("root must be a composition name")?.to_string(),
        None if comps.len() == 1 => comps.keys().next().cloned().unwrap_or_default(),
        None => return Err("name the root composition (root)".into()),
    };
    if !comps.contains_key(&root_key) {
        return Err(format!("root `{root_key}` is not in comps"));
    }
    let mut settings = to_j(&ProjectSettings::default());
    if let Some(d) = s.get("settings") {
        patch(&mut settings, d);
    }
    let base = old.map(|(o, _)| Project { items: Default::default(), ..o.clone() }).unwrap_or_default();
    let mut b = Builder {
        p: Project { settings: from_j(settings, "settings")?, ..base },
        old: old.map(|(o, _)| o),
        used: vec![],
        comps: HashMap::new(),
        footage: HashMap::new(),
    };
    if let Some((o, root)) = old {
        b.p.next_id = o.next_id;
        b.used.push(root);
        b.comps.insert(root_key.clone(), root);
    }
    // Items first (comps empty), so layers can name any of them.
    for (k, f) in s.get("footage").and_then(J::as_object).into_iter().flatten() {
        let o = obj(f, "footage")?;
        let name = o.get("name").and_then(J::as_str).unwrap_or(k).to_string();
        let mut j = to_j(&Footage::default());
        let mut d = f.clone();
        if let Some(d) = d.as_object_mut() {
            for x in ["name", "label", "comment", "proxy", "folder"] {
                d.remove(x);
            }
        }
        patch(&mut j, &d);
        let id = b.item_id(&name, "Footage");
        let footage = ItemKind::Footage(from_j(j, &name)?);
        let id = old.and_then(|(o, _)| o.item(id)).filter(|i| matches!(i.kind, ItemKind::Footage(_))).map_or(id, |i| i.id);
        b.insert(id, &name, assembly_motion_color::Label::None, footage, o, None)?;
        b.footage.insert(k.clone(), id);
    }
    let mut built: Vec<(String, ItemId, Comp)> = vec![];
    for (k, c) in comps {
        let o = obj(c, "a composition")?;
        let name = o.get("name").and_then(J::as_str).unwrap_or(k).to_string();
        let id = match b.comps.get(k) {
            Some(id) => *id,
            None => b.item_id(&name, "Composition"),
        };
        b.comps.insert(k.clone(), id);
        let size: [u32; 2] = from_j(o.get("size").cloned().ok_or_else(|| format!("composition `{k}` needs a size"))?, "size")?;
        let fps = frame_rate(o.get("fps").unwrap_or(&json!(30)))?;
        let duration = tick(o.get("duration").ok_or_else(|| format!("composition `{k}` needs a duration"))?)?;
        let mut j = to_j(&Comp::new(size[0], size[1], fps, duration));
        let mut d = c.clone();
        if let Some(d) = d.as_object_mut() {
            for x in ["name", "size", "fps", "duration", "layers", "label", "comment", "proxy", "folder"] {
                d.remove(x);
            }
        }
        patch(&mut j, &d);
        let comp: Comp = from_j(j, k)?;
        dims(&json!([comp.width, comp.height]), &format!("composition `{k}` size"), 4)?;
        if !(0.001..=1000.0).contains(&comp.frame_rate.as_f64()) || comp.duration <= Tick::ZERO {
            return Err(format!("composition `{k}`: fps 0.001-1000 and a duration above 0"));
        }
        b.insert(id, &name, assembly_motion_color::Label::Sandstone, ItemKind::Comp(Arc::new(comp.clone())), o, None)?;
        built.push((k.clone(), id, comp));
    }
    for (k, id, mut comp) in built {
        let layers = comps.get(&k).and_then(|c| c["layers"].as_array()).cloned().unwrap_or_default();
        let old_comp = b.old.and_then(|o| o.comp(id));
        // Ids first so parents, mattes and effect layer controls can name any layer.
        let mut taken = vec![];
        let mut ids = vec![];
        for l in &layers {
            let name = l.get("name").and_then(J::as_str);
            let reuse = old_comp.and_then(|c| c.layers.iter().find(|o| Some(o.name.as_str()) == name && !taken.contains(&o.id)));
            let id = reuse.map(|o| o.id).unwrap_or_else(|| LayerId(b.p.alloc()));
            taken.push(id);
            ids.push((id, reuse.map(|o| o.name.clone()).or(name.map(String::from)).unwrap_or_default()));
        }
        let mut cx = Cx::new(ids.clone(), comp.global_light.clone());
        let mut boxed = vec![];
        for (l, (lid, _)) in layers.iter().zip(&ids) {
            let mut m = obj(l, "a layer")?.clone();
            // `"anchor": "center"` (top, bottom, left, right, top-left..): the anchor goes to that
            // point of the layer's content box (line boxes for text), so `position` places the box,
            // not a baseline.
            for key in ["anchor", "Anchor Point"] {
                if let Some(J::String(at)) = m.get(key) {
                    boxed.push((
                        *lid,
                        box_point(at).ok_or_else(|| {
                            format!("`{key}`: `{at}` is not center, top, bottom, left, right, top-left, top-right, bottom-left or bottom-right")
                        })?,
                    ));
                    m.remove(key);
                }
            }
            let old_layer = old_comp.and_then(|c| c.layer(*lid));
            let layer = b.layer(&comp, &m, *lid, &mut cx, scene, old_layer)?;
            if let Some((_, n)) = cx.layers.iter_mut().find(|(i, _)| i == lid) {
                n.clone_from(&layer.name);
            }
            comp.layers.push(layer);
        }
        if let Some(ItemKind::Comp(c)) = b.p.item_mut(id).map(|i| &mut i.kind) {
            *c = Arc::new(comp);
        }
        for (lid, [fx, fy]) in boxed {
            let Some(comp) = b.p.comp(id) else { continue };
            let Some(l) = comp.layer(lid) else { continue };
            // Text: the line boxes (advance widths, font ascent to descent), as CSS lays a text box
            // out, not the ink, so descenders and caps don't move a centred title.
            let text_box = match l.props.prop("text/sourceText").map(|p| &p.value) {
                Some(Value::Text(doc)) => Some(line_boxes(doc)).filter(|b| b.iter().all(|v| v.is_finite()) && b[2] > b[0]),
                _ => None,
            };
            let ctx = assembly_motion_render::EvalCtx::new(&b.p, id, comp, l.in_point.max(Tick::ZERO));
            let Some([x0, y0, x1, y1]) = text_box.or_else(|| assembly_motion_render::content_bounds(&ctx, l)) else { continue };
            let at = Value::Vec3([x0 + (x1 - x0) * fx, y0 + (y1 - y0) * fy, 0.0]);
            if let Some(ItemKind::Comp(c)) = b.p.item_mut(id).map(|i| &mut i.kind)
                && let Some(a) = Arc::make_mut(c).layers.iter_mut().find(|l| l.id == lid).and_then(|l| l.props.prop_mut("transform/anchor"))
            {
                a.value = at;
            }
        }
    }
    let root = b.comps.get(&root_key).copied().ok_or("missing root")?;
    check_nesting(&b.p)?;
    let mut p = b.p;
    if let Some((o, _)) = old
        && (Project { next_id: o.next_id, ..p.clone() }) == *o
    {
        p.next_id = o.next_id;
    }
    Ok((p, root))
}

/// Layer-space bounds of a text's line boxes (font ascent to descent, advance widths).
fn line_boxes(doc: &TextDoc) -> [f64; 4] {
    let t = assembly_motion_text::layout_doc(doc);
    let [x0, y0, x1, y1] = t.layout.bounds.map(f64::from);
    let pts = [(x0, y0), (x1, y0), (x0, y1), (x1, y1)].map(|(x, y)| t.to_layer * kurbo::Point::new(x, y));
    let f = |g: fn(f64, f64) -> f64, k: fn(&kurbo::Point) -> f64| pts.iter().map(k).reduce(g).unwrap_or(0.0);
    [f(f64::min, |p| p.x), f(f64::min, |p| p.y), f(f64::max, |p| p.x), f(f64::max, |p| p.y)]
}

/// Fractions of the content box a named anchor (`"center"`, `"top-left"`..) sits at.
fn box_point(at: &str) -> Option<[f64; 2]> {
    let at = at.trim().to_ascii_lowercase().replace([' ', '_'], "-");
    Some(match at.as_str() {
        "center" | "middle" => [0.5, 0.5],
        "top" => [0.5, 0.0],
        "bottom" => [0.5, 1.0],
        "left" => [0.0, 0.5],
        "right" => [1.0, 0.5],
        "top-left" => [0.0, 0.0],
        "top-right" => [1.0, 0.0],
        "bottom-left" => [0.0, 1.0],
        "bottom-right" => [1.0, 1.0],
        _ => return None,
    })
}

/// Apply `patch` (a partial spec) to `base` (a whole one): compositions merge by name (a
/// composition set to `null` is removed); in a composition's `layers`, a layer whose name
/// exists merges into it (`"delete": true` removes it) and the others go on top; everything
/// else is a JSON merge patch (`null` clears a setting). A layer or composition that matches no
/// name and can't be a new one (no kind key, no size) is an error, so a misspelled name says so.
pub fn merge(base: &mut J, patch: &J) -> R<()> {
    let Some(p) = patch.as_object() else { return Err("a merge patch must be an object".into()) };
    if !base.is_object() {
        *base = json!({});
    }
    if !base["comps"].is_object() {
        base["comps"] = json!({});
    }
    for (k, v) in p {
        if k != "comps" {
            merge_patch(&mut base[k.as_str()], v);
            continue;
        }
        for (ck, cv) in v.as_object().into_iter().flatten() {
            let comps = &mut base["comps"];
            if cv.is_null() {
                comps.as_object_mut().map(|o| o.remove(ck));
                continue;
            }
            let Some(target) = comps.get_mut(ck.as_str()).filter(|t| t.is_object()) else {
                if cv.get("size").is_none() {
                    return Err(format!("no composition `{ck}` to merge into (a new one needs a size)"));
                }
                comps[ck.as_str()] = cv.clone();
                continue;
            };
            for (fk, fv) in cv.as_object().into_iter().flatten() {
                if fk != "layers" {
                    merge_patch(&mut target[fk.as_str()], fv);
                    continue;
                }
                let mut layers = target["layers"].as_array().cloned().unwrap_or_default();
                let mut new = vec![];
                for pl in fv.as_array().into_iter().flatten() {
                    let at = layers.iter().position(|l| l.get("name").is_some() && l.get("name") == pl.get("name"));
                    match (at, pl.get("delete") == Some(&json!(true))) {
                        (Some(i), true) => {
                            layers.remove(i);
                        }
                        (Some(i), false) => merge_patch(&mut layers[i], pl),
                        (None, false) if SOURCES.iter().any(|k| pl.get(*k).is_some()) => new.push(pl.clone()),
                        (None, _) => return Err(format!("no layer {} in `{ck}` to merge into (a new layer needs one of {})", pl["name"], SOURCES.join(", "))),
                    }
                }
                new.append(&mut layers);
                target["layers"] = J::Array(new);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "tests_comp_spec.rs"]
mod tests;
