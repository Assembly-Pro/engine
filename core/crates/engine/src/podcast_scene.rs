//! Original painter scene descriptions become native, independently editable layers.
//! The recipe and stable semantic keys travel with the composition through save/undo.
use crate::{
    Result, Session,
    commands::{CommandSpec, bad, has_seq},
};
use assembly_motion_engine as ec;
use assembly_project::PodcastGraphic;
use assembly_time::Tick;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
const CMD: &str = "podcast.graphic.importScene";
const META: &str = "_assemblyScene";

include!("podcast_scene_fonts.rs");
include!("podcast_scene_typography.rs");
include!("podcast_scene_v2.rs");
/// Older graphics name the family "DM Sans"; the bundled files call it "DM Sans 9pt" (product decision, 2026-11-28:
/// map it, so those graphics stop falling back to Inter and the missing-font prompt skips them).
const DM_SANS: &str = "DM Sans";
const DM_SANS_FILE: &str = "DM Sans 9pt";
/// Match browser CSS aliases to the exact original OpenType face, without renaming fonts.
pub(crate) fn register_fonts() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        for (_, _, _, bytes) in SCENE_FONTS {
            ec::text::fonts::add_font_data(bytes.to_vec());
        }
        ec::text::fonts::add_family_alias(DM_SANS, DM_SANS_FILE);
    });
}
/// The same bundled faces for captions, which draw with the editor's own font database: a caption font the assistant
/// offers (assistant.captionFonts) renders the same in every session and on export, not only after a graphic loads.
pub(crate) fn register_caption_fonts() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        for (_, _, _, bytes) in SCENE_FONTS {
            assembly_text::fonts::add_font_data(bytes.to_vec());
        }
        assembly_text::fonts::add_family_alias(DM_SANS, DM_SANS_FILE);
    });
}
/// The family of a bundled face name ("PlayfairDisplay-Bold" -> "Playfair Display"); other names come back as they are.
pub(crate) fn font_family(face: &str) -> &str {
    SCENE_FONTS.iter().find(|(_, _, name, _)| *name == face).map_or(face, |(family, _, _, _)| *family)
}
fn font_face<'a>(family: &'a str, style: &str) -> &'a str {
    SCENE_FONTS.iter().find(|(f, s, _, _)| *f == family && *s == style).map(|(_, _, name, _)| *name).unwrap_or(family)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Scene {
    version: u32,
    width: u32,
    height: u32,
    fps: f64,
    duration: f64,
    source: Value,
    layers: Vec<Layer>,
    #[serde(default)]
    warnings: Vec<String>,
    /// In / hold / out: the hold span in seconds. The intro before it and the outro after it become
    /// protected regions (comp markers "In", "Hold", "Out"), so a longer or shorter clip only stretches the hold.
    #[serde(default)]
    hold: Option<[f64; 2]>,
    /// Values a placed design filled: each becomes an essential property named after the slot.
    #[serde(default)]
    slots: Vec<SceneSlot>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SceneSlot {
    name: String,
    layer: String,
    #[serde(rename = "type")]
    kind: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Layer {
    key: String,
    name: String,
    kind: String,
    #[serde(default)]
    parent: Option<String>,
    #[serde(default)]
    asset: Option<String>,
    #[serde(default)]
    text: String,
    #[serde(default)]
    font: String,
    #[serde(default)]
    style: String,
    #[serde(default)]
    size: f64,
    #[serde(default)]
    position: [f64; 2],
    #[serde(default)]
    dimensions: Option<[f64; 2]>,
    #[serde(default)]
    fill: Option<[f64; 4]>,
    #[serde(default)]
    stroke: Option<[f64; 4]>,
    #[serde(default)]
    stroke_width: f64,
    #[serde(default)]
    path: Option<ec::keyframe::ShapePath>,
    #[serde(default)]
    rect: Option<[f64; 2]>,
    #[serde(default)]
    radius: f64,
    #[serde(default)]
    shadow: Option<Shadow>,
    #[serde(default)]
    keys: Vec<Key>,
    #[serde(default)]
    three_d: Option<bool>,
    #[serde(default)]
    transform: Option<Transform>,
    #[serde(default)]
    matte: Option<Matte>,
    #[serde(default)]
    tracking: Option<f64>,
    #[serde(default)]
    kerning: Option<Value>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Shadow {
    color: [f64; 4],
    blur: f64,
    offset: [f64; 2],
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Key {
    path: String,
    #[serde(default)]
    time: Option<f64>,
    #[serde(default)]
    frame: Option<u64>,
    value: Value,
    #[serde(default)]
    hold: bool,
    #[serde(default)]
    easing: Option<Easing>,
}
fn run(s: &mut ec::Session, id: &str, p: Value) -> Result<Value> {
    s.execute_checked(id, p).map_err(|e| bad(CMD, e.to_string()))
}
fn finite(values: impl IntoIterator<Item = f64>, limit: f64) -> bool {
    values.into_iter().all(|x| x.is_finite() && x.abs() <= limit)
}
fn rgba(c: [f64; 4]) -> bool {
    c.into_iter().all(|x| x.is_finite() && (0.0..=1.0).contains(&x))
}
pub(crate) fn metadata(g: &PodcastGraphic) -> Value {
    serde_json::from_str::<Value>(&g.project).ok().and_then(|v| v.get(META).cloned()).unwrap_or(Value::Null)
}
pub(crate) fn has_manual_edits(g: &PodcastGraphic) -> bool {
    metadata(g)["manualEdited"] == true
}
pub(crate) fn check_revision(g: &PodcastGraphic, p: &Value) -> Result<()> {
    if let Some(expected) = p.get("expectedRevision") {
        let expected = expected.as_u64().ok_or_else(|| {
            bad(CMD, format!("expectedRevision must be an integer: the `revision` toSpec / inspect returned (got {expected}), or leave it out"))
        })?;
        if metadata(g)["revision"].as_u64().unwrap_or(0) != expected {
            return Err(bad(CMD, "The graphic changed. Inspect it again before editing."));
        }
    }
    Ok(())
}

// A baseline is the last generated state, not the user's current composition. Keeping
// it in the saved graphic makes later imports a three-way merge across save/reopen.
fn layer_values(graphic: &PodcastGraphic, layers: &Value) -> Result<BTreeMap<String, Value>> {
    let project = crate::podcast_graphics::load(graphic)?;
    let comp = project.project.comp(ec::project::ItemId(graphic.comp)).ok_or_else(|| bad(CMD, "Missing composition"))?;
    let mut result = BTreeMap::new();
    let ids = layers.as_object().ok_or_else(|| bad(CMD, "Invalid scene layer mapping"))?;
    for (key, id) in ids {
        let id = id.as_u64().ok_or_else(|| bad(CMD, "Invalid scene layer id"))?;
        if let Some(layer) = comp.layer(ec::project::LayerId(id)) {
            result.insert(key.clone(), serde_json::to_value(layer).map_err(|e| bad(CMD, e.to_string()))?);
        }
    }
    Ok(result)
}

fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Object(a), Value::Object(b)) => a.len() == b.len() && a.iter().all(|(k, v)| b.get(k).is_some_and(|w| identity_field(a, k) || same(v, w))),
        (Value::Array(a), Value::Array(b)) => a.len() == b.len() && a.iter().zip(b).all(|(v, w)| same(v, w)),
        _ => a == b,
    }
}

fn identity_field(map: &serde_json::Map<String, Value>, key: &str) -> bool {
    (key == "id" && map.contains_key("props") && map.contains_key("source")) || (key == "uid" && map.contains_key("match"))
}

fn same_structure(a: &Value, b: &Value) -> bool {
    for key in ["node", "match"] {
        if a.get(key) != b.get(key) {
            return false;
        }
    }
    true
}

fn remap_ids(value: &mut Value, next: &mut u64) -> Result<()> {
    match value {
        Value::Object(map) => {
            let layer = map.contains_key("props") && map.contains_key("source");
            let node = map.contains_key("match");
            for (key, child) in map {
                if (key == "id" && layer) || (key == "uid" && node) {
                    if child.is_u64() {
                        *child = json!(*next);
                        *next = next.checked_add(1).ok_or_else(|| bad(CMD, "Too many graphic nodes"))?;
                    }
                } else {
                    remap_ids(child, next)?;
                }
            }
        }
        Value::Array(items) => {
            for child in items {
                remap_ids(child, next)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn merge_value(
    base: Option<&Value>,
    current: Option<&Value>,
    incoming: Option<&Value>,
    path: &str,
    next: &mut u64,
    preserved: &mut Vec<String>,
    conflicts: &mut Vec<String>,
) -> Result<Option<Value>> {
    if let (Some(base), Some(current)) = (base, current)
        && same(base, current)
    {
        return match incoming {
            Some(incoming) => {
                // Existing nodes retain their native identity even when their values change.
                if let (Some(a), Some(b), Some(c)) = (base.as_object(), current.as_object(), incoming.as_object()) {
                    let mut out = serde_json::Map::new();
                    for key in a.keys().chain(b.keys()).chain(c.keys()).collect::<BTreeSet<_>>() {
                        if identity_field(b, key) {
                            if let Some(id) = b.get(key).or_else(|| c.get(key)) {
                                out.insert(key.clone(), id.clone());
                            }
                        } else if let Some(v) = merge_value(a.get(key), b.get(key), c.get(key), &format!("{path}/{key}"), next, preserved, conflicts)? {
                            out.insert(key.clone(), v);
                        }
                    }
                    Ok(Some(Value::Object(out)))
                } else if let (Some(a), Some(b), Some(c)) = (base.as_array(), current.as_array(), incoming.as_array()) {
                    if a.len() == b.len() && b.len() == c.len() && a.iter().zip(b).zip(c).all(|((a, b), c)| same_structure(a, b) && same_structure(b, c)) {
                        let mut out = Vec::with_capacity(c.len());
                        for (i, ((a, b), c)) in a.iter().zip(b).zip(c).enumerate() {
                            if let Some(v) = merge_value(Some(a), Some(b), Some(c), &format!("{path}/{i}"), next, preserved, conflicts)? {
                                out.push(v);
                            }
                        }
                        Ok(Some(Value::Array(out)))
                    } else {
                        let mut value = incoming.clone();
                        // A replacement array may introduce native property ids.
                        remap_ids(&mut value, next)?;
                        Ok(Some(value))
                    }
                } else {
                    Ok(Some(incoming.clone()))
                }
            }
            None => Ok(None),
        };
    }
    if base.is_none() {
        return match (current, incoming) {
            (Some(current), Some(incoming)) => {
                preserved.push(path.to_owned());
                if !same(current, incoming) {
                    conflicts.push(path.to_owned());
                }
                Ok(Some(current.clone()))
            }
            (Some(current), None) => Ok(Some(current.clone())),
            (None, Some(incoming)) => {
                let mut v = incoming.clone();
                remap_ids(&mut v, next)?;
                Ok(Some(v))
            }
            (None, None) => Ok(None),
        };
    }
    if current.is_none() {
        preserved.push(path.to_owned());
        if incoming.is_some() {
            conflicts.push(path.to_owned());
        }
        return Ok(None);
    }
    let (Some(base), Some(current)) = (base, current) else { return Ok(None) };
    if incoming.is_some_and(|v| same(v, base)) {
        preserved.push(path.to_owned());
        return Ok(Some(current.clone()));
    }
    if incoming.is_some_and(|v| same(v, current)) {
        return Ok(Some(current.clone()));
    }
    if let (Some(a), Some(b), Some(c)) = (base.as_object(), current.as_object(), incoming.and_then(Value::as_object)) {
        let mut out = serde_json::Map::new();
        for key in a.keys().chain(b.keys()).chain(c.keys()).collect::<BTreeSet<_>>() {
            if identity_field(b, key) {
                if let Some(id) = b.get(key) {
                    out.insert(key.clone(), id.clone());
                }
            } else if let Some(v) = merge_value(a.get(key), b.get(key), c.get(key), &format!("{path}/{key}"), next, preserved, conflicts)? {
                out.insert(key.clone(), v);
            }
        }
        return Ok(Some(Value::Object(out)));
    }
    // Keyframes are matched by their exact saved time. A manually changed key
    // remains, while unrelated generated keys may still change.
    if let (Some(a), Some(b), Some(c)) = (base.as_array(), current.as_array(), incoming.and_then(Value::as_array)) {
        let keyed = |v: &[Value]| v.iter().all(|x| x.get("time").is_some());
        if keyed(a) && keyed(b) && keyed(c) {
            let key = |v: &Value| v.get("time").map(Value::to_string).unwrap_or_default();
            let am = a.iter().map(|x| (key(x), x)).collect::<BTreeMap<_, _>>();
            let bm = b.iter().map(|x| (key(x), x)).collect::<BTreeMap<_, _>>();
            let cm = c.iter().map(|x| (key(x), x)).collect::<BTreeMap<_, _>>();
            if am.len() == a.len() && bm.len() == b.len() && cm.len() == c.len() {
                let mut out = Vec::new();
                for k in am.keys().chain(bm.keys()).chain(cm.keys()).collect::<BTreeSet<_>>() {
                    if let Some(v) =
                        merge_value(am.get(k).copied(), bm.get(k).copied(), cm.get(k).copied(), &format!("{path}@{k}"), next, preserved, conflicts)?
                    {
                        out.push(v);
                    }
                }
                out.sort_by(|a, b| {
                    let t = |v: &Value| v.get("time").and_then(Value::as_f64).unwrap_or(f64::INFINITY);
                    t(a).total_cmp(&t(b))
                });
                return Ok(Some(Value::Array(out)));
            }
        }
        if a.len() == b.len() && b.len() == c.len() && a.iter().zip(b).zip(c).all(|((a, b), c)| same_structure(a, b) && same_structure(b, c)) {
            let mut out = Vec::with_capacity(c.len());
            for (i, ((a, b), c)) in a.iter().zip(b).zip(c).enumerate() {
                if let Some(v) = merge_value(Some(a), Some(b), Some(c), &format!("{path}/{i}"), next, preserved, conflicts)? {
                    out.push(v);
                }
            }
            return Ok(Some(Value::Array(out)));
        }
    }
    preserved.push(path.to_owned());
    if incoming.is_some() {
        conflicts.push(path.to_owned());
    }
    Ok(Some(current.clone()))
}
/// Preserve provenance on native mutations; count actual changes, not empty Apply clicks.
pub(crate) fn preserve_metadata(old: &PodcastGraphic, raw: &str) -> Result<String> {
    if old.project.is_empty() {
        return Ok(raw.to_owned());
    }
    let before: Value = serde_json::from_str(&old.project).map_err(|e| bad(CMD, e.to_string()))?;
    let mut after: Value = serde_json::from_str(raw).map_err(|e| bad(CMD, e.to_string()))?;
    if let Some(meta) = before.get(META) {
        if !meta.is_object() {
            return Err(bad(CMD, "Invalid graphic generation metadata"));
        }
        let mut meta = meta.clone();
        let mut bare = before.clone();
        if let Some(obj) = bare.as_object_mut() {
            obj.remove(META);
        }
        if bare != after {
            meta["manualEdited"] = json!(true);
            meta["revision"] = json!(meta["revision"].as_u64().unwrap_or(0).saturating_add(1));
            let old_project: ec::project::Project = serde_json::from_value(bare).map_err(|e| bad(CMD, e.to_string()))?;
            let new_project: ec::project::Project = serde_json::from_value(after.clone()).map_err(|e| bad(CMD, e.to_string()))?;
            // Recorded native property edits are separate from nonzero defaults and
            // imported values. Existing projects begin tracking on their next edit.
            let mut modified = meta["modifiedProperties"].as_object().cloned().unwrap_or_default();
            for (cid, comp) in new_project.comps() {
                for layer in &comp.layers {
                    let old_layer = old_project.comp(*cid).and_then(|c| c.layer(layer.id));
                    layer.props.walk("", &mut |_, prop| {
                        if old_layer.and_then(|l| l.props.find(prop.uid)).is_some_and(|old| old.value != prop.value || old.keys != prop.keys) {
                            modified.insert(format!("{}/{}/{}", cid.0, layer.id.0, prop.uid), json!(true));
                        }
                    });
                }
            }
            meta["modifiedProperties"] = json!(modified);
            let mut changed: BTreeSet<String> = meta["overrides"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_owned)).collect();
            if let Some(map) = meta["layers"].as_object() {
                for (key, id) in map {
                    if let Some(id) = id.as_u64() {
                        let find = |p: &ec::project::Project| p.comps().find_map(|(_, c)| c.layer(ec::project::LayerId(id)).cloned());
                        if find(&old_project) != find(&new_project) {
                            changed.insert(key.clone());
                        }
                    }
                }
            }
            for (_, comp) in new_project.comps() {
                for layer in &comp.layers {
                    if !old_project.comps().any(|(_, c)| c.layer(layer.id).is_some()) {
                        changed.insert(format!("manual/{}", layer.id.0));
                    }
                }
            }
            meta["overrides"] = json!(changed);
        }
        after[META] = meta;
    }
    serde_json::to_string(&after).map_err(|e| bad(CMD, e.to_string()))
}
/// Shared by the atomic panel-placement path and the explicit UI/MCP command.
/// `name` names the composition (the design or step it came from).
pub(crate) fn convert(s: &Session, value: &Value, name: &str) -> Result<PodcastGraphic> {
    register_fonts();
    if value.to_string().len() > 2_000_000 {
        return Err(bad(CMD, "Scene exceeds 2 MB"));
    }
    if let Some(layers) = value.get("layers").and_then(Value::as_array) {
        for layer in layers {
            if layer.get("position").is_some() && layer.pointer("/transform/position").is_some() {
                return Err(bad(CMD, "Use either position or transform.position"));
            }
            if let Some(path) = layer.get("path").and_then(Value::as_object)
                && path.keys().any(|key| !matches!(key.as_str(), "vertices" | "in_tangents" | "out_tangents" | "closed"))
            {
                return Err(bad(CMD, "Unknown scene path field"));
            }
        }
    }
    let scene: Scene = serde_json::from_value(value.clone()).map_err(|e| bad(CMD, e.to_string()))?;
    if !matches!(scene.version, 1 | 2)
        || scene.width == 0
        || scene.height == 0
        || scene.width > 3840
        || scene.height > 3840
        || u64::from(scene.width) * u64::from(scene.height) > 8_294_400
        || !scene.duration.is_finite()
        || !(0.01..=43200.0).contains(&scene.duration)
        || !scene.fps.is_finite()
        || !(1.0..=120.0).contains(&scene.fps)
        || scene.layers.is_empty()
        || scene.layers.len() > 256
        || scene.warnings.len() > 64
    {
        return Err(bad(CMD, "Unsupported scene version, canvas, duration, frame rate or layer count"));
    }
    validate_v2(&scene)?;
    let mut ec = ec::Session::new();
    run(&mut ec, "comp.new", json!({"name":name,"width":scene.width,"height":scene.height,"duration":scene.duration,"frameRate":scene.fps}))?;
    let comp = ec.state.active_comp.ok_or_else(|| bad(CMD, "Missing composition"))?;
    let mut ids = BTreeMap::new();
    let mut parents = Vec::new();
    let mut mattes = Vec::new();
    let mut fills = BTreeMap::new();
    for layer in scene.layers {
        if layer.key.is_empty()
            || layer.key.len() > 200
            || ids.contains_key(&layer.key)
            || layer.name.len() > 240
            || layer.text.len() > 8000
            || layer.font.len() > 240
            || layer.style.len() > 100
            || !finite(layer.position, 100_000.0)
            || layer.parent.as_ref().is_some_and(|key| key.is_empty() || key.len() > 200 || key == &layer.key)
            || layer.keys.len() > 2400
            || layer.fill.is_some_and(|c| !rgba(c))
            || layer.stroke.is_some_and(|c| !rgba(c))
            || !layer.stroke_width.is_finite()
            || !(0.0..=1000.0).contains(&layer.stroke_width)
        {
            return Err(bad(CMD, "Invalid or repeated scene layer"));
        }
        let mut image_scale = None;
        let result = match layer.kind.as_str() {
            "text" => {
                if !layer.size.is_finite() || !(1.0..=2000.0).contains(&layer.size) || layer.font.is_empty() {
                    return Err(bad(CMD, "Text needs a font and valid size"));
                }
                run(
                    &mut ec,
                    "layer.newText",
                    json!({"name":layer.name,"text":layer.text,"font":font_face(&layer.font,&layer.style),"style":layer.style,"size":layer.size,"fill":layer.fill.unwrap_or([1.0;4]),"position":layer.position,"justify":"left","applyStroke":false}),
                )?
            }
            "path" | "rect" => run(&mut ec, "layer.newShape", json!({"name":layer.name,"kind":"none","position":layer.position}))?,
            "group" => {
                let result = run(&mut ec, "layer.newNull", json!({"name":layer.name}))?;
                let id = result["layer"].as_u64().ok_or_else(|| bad(CMD, "Missing group layer"))?;
                run(&mut ec, "prop.set", json!({"layer":id,"path":"transform/position","value":[layer.position[0],layer.position[1],0]}))?;
                result
            }
            "image" | "image-sequence" => {
                let path = layer
                    .asset
                    .as_deref()
                    .filter(|path| std::path::Path::new(path).is_absolute())
                    .ok_or_else(|| bad(CMD, "Image needs an absolute asset path"))?;
                let size = layer
                    .dimensions
                    .filter(|size| finite(*size, 100_000.0) && size.iter().all(|v| *v > 0.0))
                    .ok_or_else(|| bad(CMD, "Image needs a positive displayed size"))?;
                let sequence = if layer.kind == "image-sequence" {
                    let frames = crate::media_pool::image_sequence_frames(path, s.services.as_ref()).map_err(|e| bad(CMD, e.to_string()))?;
                    if frames.is_empty() || frames.len() > 108_000 || frames.iter().any(Option::is_none) {
                        return Err(bad(CMD, "Image sequence must contain 1–108000 consecutive frames"));
                    }
                    frames.into_iter().flatten().collect::<Vec<_>>()
                } else {
                    Vec::new()
                };
                let rate = assembly_time::FrameRate::new((scene.fps * 1000.0).round() as i64, 1000);
                let source = if sequence.is_empty() {
                    s.media.open_file(path, s.services.as_ref())
                } else {
                    crate::media_pool::open_image_sequence(path, s.services.as_ref(), rate, path)
                }
                .map_err(|e| bad(CMD, format!("Image {path}: {e}")))?;
                if sequence.is_empty() && source.info().kind != assembly_media::MediaKind::Still {
                    return Err(bad(CMD, "Image asset must be a still picture"));
                }
                let video =
                    source.info().video.as_ref().filter(|video| video.width > 0 && video.height > 0).ok_or_else(|| bad(CMD, "Image asset has no pictures"))?;
                let footage = ec::project::Footage {
                    path: path.into(),
                    kind: if sequence.is_empty() { ec::project::FootageKind::Still } else { ec::project::FootageKind::Sequence },
                    width: video.width,
                    height: video.height,
                    has_video: true,
                    frame_rate: ec::time::FrameRate::new(rate.num, rate.den),
                    sequence,
                    duration: ec::time::Tick::from_seconds_f64(scene.duration),
                    ..Default::default()
                };
                let item = Arc::make_mut(&mut ec.project).add_item(&layer.name, ec::color::Label::None, None, ec::project::ItemKind::Footage(footage));
                let result = run(&mut ec, "layer.addItem", json!({"item":item.0,"time":0,"duration":scene.duration}))?;
                let id = result["layer"].as_u64().ok_or_else(|| bad(CMD, "Missing image layer"))?;
                let fit = [size[0] / video.width as f64 * 100.0, size[1] / video.height as f64 * 100.0];
                run(&mut ec, "prop.set", json!({"layer":id,"path":"transform/scale","value":[fit[0],fit[1],100]}))?;
                run(&mut ec, "prop.set", json!({"layer":id,"path":"transform/position","value":[layer.position[0],layer.position[1],0]}))?;
                image_scale = Some(fit);
                result
            }
            _ => return Err(bad(CMD, format!("Unsupported editable primitive {}", layer.kind))),
        };
        let id = result["layer"].as_u64().ok_or_else(|| bad(CMD, "Missing generated layer"))?;
        if let Some(enabled) = layer.three_d {
            run(&mut ec, "layer.setSwitch", json!({"layers":[id],"switch":"threeD","value":enabled}))?;
        }
        if let Some(transform) = &layer.transform {
            for (path, mut value) in transform.values() {
                if path == "scale"
                    && let Some(fit) = image_scale
                {
                    let scale = value.as_array().ok_or_else(|| bad(CMD, "Invalid image scale"))?;
                    let x = scale.first().and_then(Value::as_f64).ok_or_else(|| bad(CMD, "Invalid image scale"))?;
                    let y = scale.get(1).and_then(Value::as_f64).ok_or_else(|| bad(CMD, "Invalid image scale"))?;
                    let z = scale.get(2).and_then(Value::as_f64).ok_or_else(|| bad(CMD, "Invalid image scale"))?;
                    value = json!([x * fit[0] / 100.0, y * fit[1] / 100.0, z]);
                }
                run(&mut ec, "prop.set", json!({"layer":id,"path":format!("transform/{path}"),"value":value}))?;
            }
        }
        if layer.tracking.is_some() || layer.kerning.is_some() {
            let mut params = json!({"layer":id});
            if let Some(tracking) = layer.tracking {
                params["tracking"] = json!(tracking);
            }
            if let Some(kerning) = &layer.kerning {
                params["kerning"] = kerning.clone();
            }
            run(&mut ec, "layer.setText", params)?;
        }
        if let Some(matte) = layer.matte {
            mattes.push((id, matte));
        }
        let mut paint_fill = None;
        let mut paint_trim = None;
        if matches!(layer.kind.as_str(), "path" | "rect") {
            let project = Arc::make_mut(&mut ec.project);
            let mut next = project.next_id;
            let mut alloc = ec::project::build::Ids(&mut next);
            let shape = if layer.kind == "rect" {
                let size = layer.rect.ok_or_else(|| bad(CMD, "Rectangle size missing"))?;
                if !finite(size, 100_000.0) || size.iter().any(|x| *x <= 0.0) || !layer.radius.is_finite() || !(0.0..=10000.0).contains(&layer.radius) {
                    return Err(bad(CMD, "Invalid rectangle"));
                }
                ec::project::build::shape_rect(&mut alloc, size, [0.0, 0.0], layer.radius)
            } else {
                let path = layer.path.ok_or_else(|| bad(CMD, "Path missing"))?;
                let n = path.vertices.len();
                if !(2..=2048).contains(&n)
                    || path.in_tangents.len() != n
                    || path.out_tangents.len() != n
                    || !path.feather.is_empty()
                    || !finite(path.vertices.iter().chain(&path.in_tangents).chain(&path.out_tangents).flatten().copied(), 100_000.0)
                {
                    return Err(bad(CMD, "Invalid bounded Bezier path"));
                }
                ec::project::build::shape_path(&mut alloc, path)
            };
            let mut contents = vec![shape];
            // Draw-on: a Trim Paths operator whose End the `paint/trimEnd` keys animate.
            let trim = layer.keys.iter().any(|k| k.path == "paint/trimEnd").then(|| ec::project::build::shape_trim(&mut alloc, 0.0, 100.0, 0.0));
            if let Some(trim) = &trim {
                paint_trim = Some(trim.uid.to_string());
                contents.push(trim.clone());
            }
            if let Some(c) = layer.stroke {
                let mut stroke = ec::project::build::shape_stroke(&mut alloc, [c[0], c[1], c[2], 1.0], layer.stroke_width);
                if let Some(opacity) = stroke.prop_mut("opacity") {
                    opacity.value = ec::keyframe::Value::Scalar(c[3] * 100.0);
                }
                contents.push(stroke);
            }
            if let Some(c) = layer.fill {
                let mut fill = ec::project::build::shape_fill(&mut alloc, [c[0], c[1], c[2], 1.0]);
                if let Some(opacity) = fill.prop_mut("opacity") {
                    opacity.value = ec::keyframe::Value::Scalar(c[3] * 100.0);
                }
                paint_fill = Some(fill.uid.to_string());
                contents.push(fill);
            }
            let group = ec::project::build::shape_group(&mut alloc, "Original shape", contents);
            paint_fill = paint_fill.map(|fill| format!("contents/@{}/contents/@{fill}", group.uid));
            paint_trim = paint_trim.map(|trim| format!("contents/@{}/contents/@{trim}", group.uid));
            project.next_id = next;
            let l = project.comp_mut(comp).and_then(|c| c.layer_mut(ec::project::LayerId(id))).ok_or_else(|| bad(CMD, "Missing shape"))?;
            l.props.sub_mut("contents").ok_or_else(|| bad(CMD, "Missing shape properties"))?.children.push(group.into());
        }
        if let Some(fill) = &paint_fill {
            fills.insert(layer.key.clone(), fill.clone());
        }
        if let Some(shadow) = layer.shadow {
            if !rgba(shadow.color) || !finite(shadow.offset, 10000.0) || !shadow.blur.is_finite() || !(0.0..=1000.0).contains(&shadow.blur) {
                return Err(bad(CMD, "Invalid shadow"));
            }
            run(&mut ec, "effect.apply", json!({"layers":[id],"effect":"ec.perspective.dropshadow"}))?;
            let l = Arc::make_mut(&mut ec.project)
                .comp_mut(comp)
                .and_then(|c| c.layer_mut(ec::project::LayerId(id)))
                .ok_or_else(|| bad(CMD, "Missing shadow layer"))?;
            // The effect group has a stable match id; normal layer transforms are outside it.
            let effect = l.props.sub("effects").and_then(|g| g.groups().next()).map(|g| g.uid).ok_or_else(|| bad(CMD, "Missing drop shadow"))?;
            for (key, v) in [
                ("color", json!(shadow.color)),
                ("opacity", json!(shadow.color[3] * 100.0)),
                ("direction", json!(shadow.offset[0].atan2(-shadow.offset[1]).to_degrees())),
                ("distance", json!(shadow.offset[0].hypot(shadow.offset[1]))),
                ("softness", json!(shadow.blur)),
            ] {
                run(&mut ec, "prop.set", json!({"layer":id,"path":format!("effects/@{effect}/{key}"),"value":v}))?;
            }
        }
        for key in layer.keys {
            let key_time = key.seconds(scene.fps, scene.duration, scene.version)?;
            if !key_path(&key.path, scene.version) {
                return Err(bad(CMD, "Invalid scene keyframe path"));
            }
            let nums: Vec<f64> = if let Some(a) = key.value.as_array() {
                a.iter().map(|x| x.as_f64().unwrap_or(f64::NAN)).collect()
            } else {
                vec![key.value.as_f64().unwrap_or(f64::NAN)]
            };
            let color_key = key.path == "paint/fillColor";
            if nums.is_empty()
                || nums.len() > if color_key { 4 } else { 3 }
                || !finite(nums.iter().copied(), 100_000.0)
                || color_key && (nums.len() != 4 || nums.iter().any(|v| !(0.0..=1.0).contains(v)))
                || key.path == "paint/trimEnd" && nums.iter().any(|v| !(0.0..=100.0).contains(v))
            {
                return Err(bad(CMD, "Invalid keyframe value"));
            }
            if color_key && layer.kind == "text" {
                // Text color lives in the Source Text document, which only holds: key a copy with the new fill.
                if !key.hold || key.easing.is_some() {
                    return Err(bad(CMD, "Text color keys hold"));
                }
                let l = Arc::make_mut(&mut ec.project)
                    .comp_mut(comp)
                    .and_then(|c| c.layer_mut(ec::project::LayerId(id)))
                    .ok_or_else(|| bad(CMD, "Missing layer"))?;
                let p = l.props.prop_mut("text/sourceText").ok_or_else(|| bad(CMD, "Missing source text"))?;
                let ec::keyframe::Value::Text(doc) = &p.value else { return Err(bad(CMD, "Missing source text")) };
                let mut doc = doc.clone();
                doc.fill = [nums[0] as f32, nums[1] as f32, nums[2] as f32, nums[3] as f32];
                let frame = (key_time * scene.fps).round() / scene.fps;
                ec::keyframe::set_key(&mut p.keys, ec::keyframe::Keyframe::new(ec::time::Tick::from_seconds_f64(frame), ec::keyframe::Value::Text(doc)).hold());
                continue;
            }
            let path = match key.path.as_str() {
                "paint/fillColor" => format!("{}/color", paint_fill.as_deref().ok_or_else(|| bad(CMD, "Fill color key requires a filled shape"))?),
                "paint/fillOpacity" => format!("{}/opacity", paint_fill.as_deref().ok_or_else(|| bad(CMD, "Fill opacity key requires a filled shape"))?),
                "paint/trimEnd" => format!("{}/end", paint_trim.as_deref().ok_or_else(|| bad(CMD, "Trim end keys require a path or rectangle layer"))?),
                _ => key.path.clone(),
            };
            let mut value = key.value;
            if key.path == "transform/scale"
                && let Some(fit) = image_scale
            {
                let scale = value.as_array().filter(|scale| scale.len() == 3).ok_or_else(|| bad(CMD, "Image scale key needs three percent values"))?;
                let x = scale[0].as_f64().ok_or_else(|| bad(CMD, "Invalid image X scale"))?;
                let y = scale[1].as_f64().ok_or_else(|| bad(CMD, "Invalid image Y scale"))?;
                let z = scale[2].as_f64().ok_or_else(|| bad(CMD, "Invalid image Z scale"))?;
                value = json!([x * fit[0] / 100.0, y * fit[1] / 100.0, z]);
            }
            run(&mut ec, "prop.addKey", json!({"layer":id,"path":path,"time":key_time,"value":value}))?;
            if key.hold {
                let l = Arc::make_mut(&mut ec.project)
                    .comp_mut(comp)
                    .and_then(|c| c.layer_mut(ec::project::LayerId(id)))
                    .ok_or_else(|| bad(CMD, "Missing layer"))?;
                let p = l.props.prop_mut(&path).ok_or_else(|| bad(CMD, "Missing animated property"))?;
                // The command snaps to the composition frame; choose the same nearest key.
                if let Some(k) = p.keys.iter_mut().min_by_key(|k| (k.time.0 - ec::time::Tick::from_seconds_f64(key_time).0).unsigned_abs()) {
                    if scene.version == 1 {
                        k.in_interp = ec::keyframe::Interp::Hold;
                    }
                    k.out_interp = ec::keyframe::Interp::Hold;
                }
            }
            if let Some(easing) = key.easing {
                for (side, ease) in [("in", easing.r#in), ("out", easing.out)] {
                    if let Some(ease) = ease {
                        run(
                            &mut ec,
                            "keys.setEase",
                            json!({"layer":id,"path":path,"time":key_time,"side":side,"speed":ease.speed,"influence":ease.influence}),
                        )?;
                    }
                }
            }
        }
        if let Some(parent) = layer.parent {
            parents.push((id, parent));
        }
        ids.insert(layer.key, id);
    }
    for (child, key) in parents {
        let parent = *ids.get(&key).ok_or_else(|| bad(CMD, format!("Missing parent group {key}")))?;
        let layer = ec.project.comp(comp).and_then(|comp| comp.layer(ec::project::LayerId(parent))).ok_or_else(|| bad(CMD, "Missing parent layer"))?;
        if !matches!(layer.source, ec::project::LayerSource::Null) {
            return Err(bad(CMD, format!("Parent {key} is not a group")));
        }
        run(&mut ec, "layer.setParent", json!({"layers":[child],"parent":parent,"compensate":scene.version == 1}))?;
    }
    for (child, matte) in mattes {
        let target = ids.get(&matte.layer).ok_or_else(|| bad(CMD, "Missing matte layer"))?;
        run(&mut ec, "layer.setTrackMatte", json!({"layer":child,"matte":target,"kind":matte.kind}))?;
    }
    if let Some([a, b]) = scene.hold {
        if !(a.is_finite() && b.is_finite() && 0.0 <= a && a <= b && b <= scene.duration) {
            return Err(bad(CMD, "The hold must lie inside the graphic and start before it ends"));
        }
        let at = ec::time::Tick::from_seconds_f64;
        let c = Arc::make_mut(&mut ec.project).comp_mut(comp).ok_or_else(|| bad(CMD, "Missing composition"))?;
        for (start, end, name, protected) in [(0.0, a, "In", true), (a, b, "Hold", false), (b, scene.duration, "Out", true)] {
            if end > start {
                c.markers.push(ec::project::Marker { time: at(start), duration: at(end) - at(start), comment: name.into(), protected, ..Default::default() });
            }
        }
    }
    if scene.slots.len() > 256 {
        return Err(bad(CMD, "Too many slots"));
    }
    for slot in &scene.slots {
        let Some(id) = ids.get(&slot.layer) else { return Err(bad(CMD, format!("Slot {} names a missing layer", slot.name))) };
        let (id, name) = (*id, slot.name.chars().take(240).collect::<String>());
        // ponytail: a color slot is exposed only on shapes; a text layer's color lives inside its Source Text.
        // Exposing is a convenience: a slot whose layer does not hold that kind of value stays unexposed.
        let _ = match slot.kind.as_str() {
            "text" => run(&mut ec, "essential.addProperty", json!({"layer":id,"path":"text/sourceText","name":name})),
            "color" => match fills.get(&slot.layer) {
                Some(fill) => run(&mut ec, "essential.addProperty", json!({"layer":id,"path":format!("{fill}/color"),"name":name})),
                None => continue,
            },
            "image" => run(&mut ec, "essential.addMedia", json!({"layer":id,"name":name})),
            _ => return Err(bad(CMD, format!("Slot {} has an unknown type", slot.name))),
        };
    }
    let raw = ec.project.to_file_json().map_err(|e| bad(CMD, e.to_string()))?;
    crate::podcast_composition::decode(&raw, comp.0)?;
    let mut project: Value = serde_json::from_str(&raw).map_err(|e| bad(CMD, e.to_string()))?;
    let mut graphic =
        PodcastGraphic { project: serde_json::to_string(&project).map_err(|e| bad(CMD, e.to_string()))?.into(), comp: comp.0, title: 0, subtitle: 0 };
    let baseline = layer_values(&graphic, &json!(ids))?;
    project[META] = json!({"version":2,"source":scene.source,"recipe":value,"layers":ids,"baseline":baseline,"revision":1,"manualEdited":false,"overrides":[],"warnings":scene.warnings});
    graphic.project = serde_json::to_string(&project).map_err(|e| bad(CMD, e.to_string()))?.into();
    if graphic.project.len() > 16_000_000 {
        return Err(bad(CMD, "Generated graphic with its editable baseline exceeds 16 MB"));
    }
    Ok(graphic)
}
fn import(s: &mut Session, p: &Value) -> Result<Value> {
    let name = p["name"].as_str().unwrap_or("Editable generated graphic");
    if name.len() > 240 {
        return Err(bad(CMD, "Name is too long"));
    }
    let mut graphic = convert(s, &p["scene"], name)?;
    if p.get("item").is_some() {
        let item = crate::podcast_graphics::target(s, p)?;
        let old = s.project.podcast_graphics.get(&item).ok_or_else(|| bad(CMD, "Missing graphic"))?;
        check_revision(old, p)?;
        if p.get("expectedRevision").is_none() {
            return Err(bad(CMD, "Regeneration requires expectedRevision from graphic.inspect"));
        }
        let before = crate::podcast_graphics::load(old)?;
        let after = crate::podcast_graphics::load(&graphic)?;
        let a = before.project.comp(ec::project::ItemId(old.comp)).ok_or_else(|| bad(CMD, "Missing old composition"))?;
        let b = after.project.comp(ec::project::ItemId(graphic.comp)).ok_or_else(|| bad(CMD, "Missing composition"))?;
        if (a.width, a.height, a.duration, a.frame_rate) != (b.width, b.height, b.duration, b.frame_rate) {
            return Err(bad(CMD, "Regeneration must retain timeline canvas and duration"));
        }
        let old_meta = metadata(old);
        let new_meta = metadata(&graphic);
        let mut preserved = Vec::new();
        let mut conflicts = Vec::new();
        if p["discardManualEdits"] != true {
            let baseline = old_meta["baseline"].as_object();
            if baseline.is_none() && has_manual_edits(old) {
                return Err(bad(CMD, "This older graphic has no generated baseline. Pass discardManualEdits to replace its manual work."));
            }
            if let Some(baseline) = baseline {
                let current = layer_values(old, &old_meta["layers"])?;
                let mut incoming = layer_values(&graphic, &new_meta["layers"])?;
                let old_ids = old_meta["layers"].as_object().ok_or_else(|| bad(CMD, "Invalid existing scene mapping"))?;
                let new_ids = new_meta["layers"].as_object().ok_or_else(|| bad(CMD, "Invalid incoming scene mapping"))?;
                let shared: BTreeSet<_> = current.keys().filter(|key| incoming.contains_key(*key)).collect();
                let order = |layers: &[ec::project::Layer], ids: &serde_json::Map<String, Value>| {
                    layers
                        .iter()
                        .filter_map(|layer| ids.iter().find(|(key, id)| shared.contains(key) && id.as_u64() == Some(layer.id.0)).map(|(key, _)| key.clone()))
                        .collect::<Vec<_>>()
                };
                if order(&a.layers, old_ids) != order(&b.layers, new_ids) {
                    preserved.push("layerOrder".into());
                    conflicts.push("layerOrder".into());
                }
                let mut project = (*before.project).clone();
                // Scene conversions allocate fresh footage IDs. Keep the old item for
                // the same source file, and copy newly generated media into this
                // composition before merging its layers.
                let mut footage_ids = BTreeMap::new();
                for (new_id, item) in &after.project.items {
                    if let ec::project::ItemKind::Footage(new_footage) = &item.kind {
                        let existing = project.items.iter().find_map(|(old_id, old_item)| match &old_item.kind {
                            ec::project::ItemKind::Footage(old) if old.path == new_footage.path => Some(*old_id),
                            _ => None,
                        });
                        let id = existing.unwrap_or_else(|| project.add_item(&item.name, item.label, None, item.kind.clone()));
                        footage_ids.insert(new_id.0, id.0);
                    }
                }
                for value in incoming.values_mut() {
                    if value.pointer("/source/type").and_then(Value::as_str) == Some("Footage")
                        && let Some(id) = value.pointer_mut("/source/item")
                    {
                        let new_id = id.as_u64().ok_or_else(|| bad(CMD, "Invalid generated footage reference"))?;
                        *id = json!(footage_ids.get(&new_id).ok_or_else(|| bad(CMD, "Generated footage is missing"))?);
                    }
                }
                let mut next = project.next_id;
                let mut merged_by_id = BTreeMap::new();
                let mut ids = serde_json::Map::new();
                let mut deleted: BTreeSet<String> =
                    old_meta["deletedKeys"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_owned)).collect();
                let mut overridden = BTreeSet::new();
                let keys = old_ids.keys().chain(new_ids.keys()).collect::<BTreeSet<_>>();
                for key in keys {
                    let path = format!("layers/{key}");
                    if !current.contains_key(key) && old_ids.contains_key(key) {
                        deleted.insert(key.clone());
                    }
                    if current.contains_key(key) {
                        deleted.remove(key);
                    }
                    if deleted.contains(key) {
                        preserved.push(path.clone());
                        overridden.insert(key.clone());
                        if incoming.contains_key(key) {
                            conflicts.push(path);
                        }
                        if let Some(id) = old_ids.get(key) {
                            ids.insert(key.clone(), id.clone());
                        }
                        continue;
                    }
                    let count = preserved.len();
                    let value = match (baseline.get(key), current.get(key), incoming.get(key)) {
                        (Some(base), Some(edited), Some(generated)) if base.get("source") != generated.get("source") && !same(base, edited) => {
                            // Shape/text source changes can replace the property schema. An edited
                            // layer must stay intact rather than mixing incompatible node trees.
                            preserved.push(path.clone());
                            conflicts.push(path.clone());
                            Some(edited.clone())
                        }
                        _ => merge_value(baseline.get(key), current.get(key), incoming.get(key), &path, &mut next, &mut preserved, &mut conflicts)?,
                    };
                    if preserved.len() > count {
                        overridden.insert(key.clone());
                    }
                    if let Some(value) = value {
                        let layer: ec::project::Layer = serde_json::from_value(value).map_err(|e| bad(CMD, format!("Invalid merged layer {key}: {e}")))?;
                        ids.insert(key.clone(), json!(layer.id.0));
                        merged_by_id.insert(layer.id.0, layer);
                    }
                }
                // Native parent references are numeric layer IDs, while generated
                // identity is semantic. Rebind each unchanged parent to the merged
                // group's actual ID, including newly generated groups.
                let mut reparented = Vec::new();
                for (key, value) in &incoming {
                    let Some(new_parent) = value["parent"].as_u64() else { continue };
                    let manually_reparented = baseline.get(key).and_then(|v| v.get("parent")) != current.get(key).and_then(|v| v.get("parent"));
                    if manually_reparented {
                        continue;
                    }
                    let parent_key = new_ids.iter().find(|(_, id)| id.as_u64() == Some(new_parent)).map(|(key, _)| key);
                    let parent_id = parent_key
                        .and_then(|key| ids.get(key))
                        .and_then(Value::as_u64)
                        .ok_or_else(|| bad(CMD, "Generated parent group is missing after merge"))?;
                    if let Some(layer_id) = ids.get(key).and_then(Value::as_u64)
                        && let Some(layer) = merged_by_id.get_mut(&layer_id)
                    {
                        layer.parent = Some(ec::project::LayerId(parent_id));
                    }
                    reparented.push((key.clone(), parent_id));
                }
                for (key, parent_id) in reparented {
                    if let Some(value) = incoming.get_mut(&key) {
                        value["parent"] = json!(parent_id);
                    }
                }
                // Matte declarations also refer to semantic layer identities. Native IDs
                // from a regenerated scene are temporary, just like parent IDs above.
                for (key, value) in &mut incoming {
                    let Some(new_matte) = value.pointer("/track_matte/layer").and_then(Value::as_u64) else { continue };
                    let manually_linked =
                        baseline.get(key).and_then(|v| v.pointer("/track_matte/layer")) != current.get(key).and_then(|v| v.pointer("/track_matte/layer"));
                    if manually_linked {
                        continue;
                    }
                    let matte_key = new_ids.iter().find(|(_, id)| id.as_u64() == Some(new_matte)).map(|(key, _)| key);
                    let matte_id =
                        matte_key.and_then(|key| ids.get(key)).and_then(Value::as_u64).ok_or_else(|| bad(CMD, "Generated matte is missing after merge"))?;
                    if let Some(layer_id) = ids.get(key).and_then(Value::as_u64)
                        && let Some(layer) = merged_by_id.get_mut(&layer_id)
                        && let Some(matte) = &mut layer.track_matte
                    {
                        matte.layer = ec::project::LayerId(matte_id);
                    }
                    value["track_matte"]["layer"] = json!(matte_id);
                }
                let mut merged = Vec::new();
                let comp = project.comp_mut(ec::project::ItemId(old.comp)).ok_or_else(|| bad(CMD, "Missing old composition"))?;
                for layer in &comp.layers {
                    if let Some(updated) = merged_by_id.remove(&layer.id.0) {
                        merged.push(updated);
                    } else if !old_ids.values().any(|id| id.as_u64() == Some(layer.id.0)) {
                        preserved.push(format!("manual/{}", layer.id.0));
                        overridden.insert(format!("manual/{}", layer.id.0));
                        merged.push(layer.clone());
                    }
                }
                // New generated layers follow the incoming painter order. Existing layers,
                // including manually inserted layers, retain their exact stack position.
                for layer in &b.layers {
                    if let Some(key) = new_ids.iter().find(|(_, id)| id.as_u64() == Some(layer.id.0)).map(|(key, _)| key)
                        && let Some(id) = ids.get(key).and_then(Value::as_u64)
                        && let Some(added) = merged_by_id.remove(&id)
                    {
                        merged.push(added);
                    }
                }
                comp.layers = merged;
                project.next_id = next;
                let raw = project.to_file_json().map_err(|e| bad(CMD, e.to_string()))?;
                crate::podcast_composition::decode(&raw, old.comp)?;
                let mut value: Value = serde_json::from_str(&raw).map_err(|e| bad(CMD, e.to_string()))?;
                let mut meta = new_meta;
                meta["layers"] = Value::Object(ids);
                meta["baseline"] = json!(incoming);
                meta["deletedKeys"] = json!(deleted);
                meta["manualEdited"] = json!(!preserved.is_empty());
                meta["overrides"] = json!(overridden);
                value[META] = meta;
                graphic.project = serde_json::to_string(&value).map_err(|e| bad(CMD, e.to_string()))?.into();
                if graphic.project.len() > 16_000_000 {
                    return Err(bad(CMD, "Merged graphic exceeds 16 MB; simplify the scene or explicitly discard manual edits"));
                }
                graphic.comp = old.comp;
            }
        }
        let mut raw: Value = serde_json::from_str(&graphic.project).map_err(|e| bad(CMD, e.to_string()))?;
        raw[META]["revision"] = json!(old_meta["revision"].as_u64().unwrap_or(0).saturating_add(1));
        graphic.project = serde_json::to_string(&raw).map_err(|e| bad(CMD, e.to_string()))?.into();
        s.edit("Regenerate original graphic", |project, _| {
            project.podcast_graphics.insert(item, graphic);
            Ok(())
        })?;
        return Ok(json!({"item":item.0,"regenerated":true,"preserved":preserved,"conflicts":conflicts}));
    }
    let time = match p.get("time") {
        None => s.playhead(),
        Some(v) => Tick(v.as_i64().ok_or_else(|| bad(CMD, "time must be ticks"))?),
    };
    crate::podcast_composition::place_on(s, graphic, name, time, p.get("track").and_then(Value::as_u64))
}
pub fn commands() -> Vec<CommandSpec> {
    vec![CommandSpec {
        id: CMD,
        label: "Import editable graphic scene",
        menu: &[],
        shortcut: None,
        params: "{scene, name?, time? ticks, track? video track index (0 = V1), item? regeneration target, expectedRevision?, discardManualEdits? explicit}",
        enabled: has_seq,
        run: import,
        journal: true,
    }]
}
