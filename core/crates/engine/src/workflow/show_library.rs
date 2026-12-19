//! The show library: each show's approved designs and its style kit (decided 2026-11-04,
//! `docs/framework-and-design-space.md`, "Designs belong to a show").
//!
//! Show key: a short slug (`northwind`, lowercase letters, digits and dashes, at most 64), the same
//! namespace as the podcast show profiles' `showId`. A project names its show in the sidecar
//! `<project>.appa-show.json` (`{"show":"northwind"}`), so every episode project of a show shares one
//! library. The library itself is app data: `<app data>/show-library/<show>.json`, one file per show.
//! Library writes are outside the timeline history (like publishing show profiles): never journaled,
//! never undone with the timeline.
//!
//! Only approved designs of the current show are listed to the AI and to tools (`graphic.library.list`,
//! `graphic.library.get`). Drafts are visible only through `graphic.library.drafts` (a user surface).
//! Approving, copying between shows and changing the style kit are the user's commands; none of them is an
//! assistant query or an audited project edit, so the AI can read but never approve. `graphic.library.save` installs a
//! design as a draft without a workflow run (user only, like approve).
//!
//! Slot types: `text`, `color`, `image` write one `layer`. `list` fills `rows` (top to bottom, each row its layer
//! keys, the first a text layer that gets the item) from a list of strings and hides the unused rows. `index` names
//! the current row of its `list` and colors every row by state: `states.{current,past,upcoming}` give one fill color
//! per row layer (same order as the row's keys; null keeps the design's color). A timed index (`graphic.place`)
//! becomes hold keyframes inside one placed graphic. An index may `scroll` (`{row, ease_seconds}`): the list moves up at
//! each change so the current row stays at that display row (eased position keys; rows above the top fade out).
//! A library holding a `list` or `index` slot is saved as file
//! version 2 so an older app refuses it cleanly instead of misreading it.
use crate::{
    Result, Session,
    commands::{CommandSpec, always, bad},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, path::PathBuf};

const MAX_FILE: u64 = 8 * 1024 * 1024;
const MAX_DESIGNS: usize = 256;
pub const SIDECAR: &str = ".appa-show.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Draft,
    Approved,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlotKind {
    #[default]
    Text,
    Color,
    Image,
    List,
    Index,
}
/// A value the user fills when placing the design: which layer (scene `key`) it writes and what.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Slot {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: SlotKind,
    /// The layer a text, color or image slot writes (empty for list and index).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub layer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    /// `list`: the rows, top to bottom; each row is its layer keys, the first a text layer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rows: Vec<Vec<String>>,
    /// `index`: the list slot whose rows it styles.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub list: Option<String>,
    /// `index`: fill colors per row state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub states: Option<RowStates>,
    /// `index`: scroll the list so the current row stays at display row `row`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scroll: Option<Scroll>,
}
/// List scrolling for an index: at each change the whole list moves up (an eased move of `ease_seconds`) so the
/// current row sits at display row `row` (1 = top). Rows that move above the top row fade out; the list never moves
/// down past its first row. Row spacing is the distance between the first layers of rows 1 and 2.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scroll {
    pub row: usize,
    #[serde(default = "default_ease")]
    pub ease_seconds: f64,
}
fn default_ease() -> f64 {
    0.5
}
/// One `#RRGGBB` (or null: keep the design's color) per row layer, for each state of a row.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RowStates {
    pub current: Vec<Option<String>>,
    pub past: Vec<Option<String>>,
    pub upcoming: Vec<Option<String>>,
}
/// An editable native graphic: the importScene scene (layers + keyframes), optional embedded motion
/// commands run after import, and its slot map.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Design {
    pub name: String,
    pub status: Status,
    pub version: u64,
    pub slots: Vec<Slot>,
    pub scene: Value,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub motion: Vec<Value>,
    /// Keys at or after this design time are the out animation; a longer placement moves them to the end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub out_at: Option<f64>,
    /// Where it came from: `{created_by, recipe_sha256?}` or `{copied_from:{show,design,version}}`.
    #[serde(default)]
    pub provenance: Value,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Library {
    pub version: u32,
    pub show: String,
    pub revision: u64,
    pub style_kit: Value,
    pub designs: BTreeMap<String, Design>,
}

pub fn valid_key(text: &str) -> bool {
    !text.is_empty() && text.len() <= 64 && text.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-') && !text.starts_with('-')
}
fn key<'a>(p: &'a Value, field: &str, cmd: &str) -> Result<&'a str> {
    p[field].as_str().filter(|k| valid_key(k)).ok_or_else(|| bad(cmd, format!("{field} must be a short name: lowercase letters, digits and dashes")))
}
fn hex(v: &Value) -> bool {
    v.as_str().is_some_and(super::node_registry::is_color)
}
fn closed<'a>(v: &'a Value, allowed: &[&str], what: &str) -> std::result::Result<&'a serde_json::Map<String, Value>, String> {
    let o = v.as_object().ok_or(format!("{what} must be an object"))?;
    match o.keys().find(|k| !allowed.contains(&k.as_str())) {
        Some(k) => Err(format!("{what} has no field `{k}`")),
        None => Ok(o),
    }
}

/// Style kit shape (every part optional; a new show starts with `{}`):
/// `{colors:{name:"#RRGGBB"}, fonts:{heading?,body?,caption?:family}, motion:{in,out:fade|slide_up|slide_down|slide_left|slide_right|scale|none,
///   in_seconds,out_seconds}, logo:"/abs/file.png", spacing:{margin,gap}, captions:{font,size,color,highlight?,outline?,shadow?,
///   speakers?:[{speaker,color}], reserve?:{left_px?,right_px?,top_px?,bottom_px?}},
///   lines?:1..3, width?:0.2..1 (share of the visible width)},
///   background:{type:none|color|gradient, color?, colors?:[from,to], angle?}, reserve:{left_px?,right_px?,top_px?,bottom_px?},
///   layout:{popup_min_scale?:0.4..1 (smallest size a popup may step down to)}, framing:{tightness?:wide|medium|tight}}`
/// (screen layout spec section 7: the show's own measured or chosen values, never another show's).
pub fn validate_style_kit(kit: &Value) -> std::result::Result<(), String> {
    let o = closed(kit, &["colors", "fonts", "motion", "logo", "spacing", "captions", "background", "reserve", "layout", "framing"], "style kit")?;
    if let Some(c) = o.get("colors") {
        let c = c.as_object().filter(|c| c.len() <= 32).ok_or("colors must map up to 32 names to #RRGGBB")?;
        if c.iter().any(|(k, v)| k.is_empty() || k.len() > 64 || !hex(v)) {
            return Err("colors must map up to 32 names to #RRGGBB".into());
        }
    }
    let family = |v: &Value| v.as_str().is_some_and(|f| !f.trim().is_empty() && f.len() <= 120);
    if let Some(f) = o.get("fonts") {
        let f = closed(f, &["heading", "body", "caption"], "fonts")?;
        if !f.values().all(family) {
            return Err("fonts are font family names".into());
        }
    }
    if let Some(m) = o.get("motion") {
        let m = closed(m, &["in", "out", "in_seconds", "out_seconds"], "motion")?;
        const STYLES: [&str; 7] = ["fade", "slide_up", "slide_down", "slide_left", "slide_right", "scale", "none"];
        for k in ["in", "out"] {
            if m.get(k).is_some_and(|v| !v.as_str().is_some_and(|s| STYLES.contains(&s))) {
                return Err(format!("motion {k} is one of {}", STYLES.join(", ")));
            }
        }
        for k in ["in_seconds", "out_seconds"] {
            if m.get(k).is_some_and(|v| !v.as_f64().is_some_and(|n| (0.0..=10.0).contains(&n))) {
                return Err(format!("motion {k} is 0 to 10 seconds"));
            }
        }
    }
    if let Some(l) = o.get("logo")
        && !l.is_null()
        && !l.as_str().is_some_and(|p| p.len() <= 4096 && std::path::Path::new(p).is_absolute())
    {
        return Err("logo is an absolute file path".into());
    }
    if let Some(s) = o.get("spacing") {
        let s = closed(s, &["margin", "gap"], "spacing")?;
        if !s.values().all(|v| v.as_f64().is_some_and(|n| (0.0..=4000.0).contains(&n))) {
            return Err("spacing values are 0 to 4000 pixels".into());
        }
    }
    // Picture lane (shot.frame, clip.key): the background behind a keyed camera and the frame edges that persistent
    // show graphics cover.
    if let Some(b) = o.get("background") {
        let b = closed(b, &["type", "color", "colors", "angle"], "background")?;
        let ok = match b.get("type").and_then(Value::as_str) {
            Some("none") => true,
            Some("color") => b.get("color").is_some_and(hex),
            Some("gradient") => b.get("colors").and_then(Value::as_array).is_some_and(|c| c.len() == 2 && c.iter().all(hex)),
            _ => false,
        } && b.get("angle").is_none_or(|a| a.as_f64().is_some_and(|n| (-360.0..=360.0).contains(&n)));
        if !ok {
            return Err("background is {type: none} | {type: color, color} | {type: gradient, colors: [two #RRGGBB], angle?}".into());
        }
    }
    if let Some(r) = o.get("reserve") {
        let r = closed(r, &["left_px", "right_px", "top_px", "bottom_px"], "reserve")?;
        if !r.values().all(|v| v.as_f64().is_some_and(|n| (0.0..=8192.0).contains(&n))) {
            return Err("reserve values are 0 to 8192 pixels".into());
        }
    }
    // Screen layout (spec section 7).
    if let Some(l) = o.get("layout")
        && closed(l, &["popup_min_scale"], "layout")?.get("popup_min_scale").is_some_and(|v| !v.as_f64().is_some_and(|n| (0.4..=1.0).contains(&n)))
    {
        return Err("layout popup_min_scale is 0.4 to 1".into());
    }
    if let Some(f) = o.get("framing")
        && closed(f, &["tightness"], "framing")?.get("tightness").is_some_and(|t| t.as_str().and_then(super::graph_picture::face_share).is_none())
    {
        return Err("framing tightness is wide, medium or tight".into());
    }
    if let Some(c) = o.get("captions") {
        let c = closed(c, &["font", "size", "color", "highlight", "outline", "shadow", "speakers", "reserve", "lines", "width"], "captions")?;
        if c.get("lines").is_some_and(|v| !v.as_u64().is_some_and(|n| (1..=3).contains(&n)))
            || c.get("width").is_some_and(|v| !v.as_f64().is_some_and(|n| (0.2..=1.0).contains(&n)))
        {
            return Err("captions lines are 1 to 3, width 0.2 to 1 of the visible width".into());
        }
        if c.get("font").is_some_and(|v| !family(v))
            || c.get("size").is_some_and(|v| !v.as_f64().is_some_and(|n| (4.0..=400.0).contains(&n)))
            || ["color", "highlight"].iter().any(|k| c.get(*k).is_some_and(|v| !hex(v)))
        {
            return Err("captions are {font, size 4..400, color #RRGGBB, highlight #RRGGBB}".into());
        }
        let px = |v: &Value, max: f64| v.as_f64().is_some_and(|n| (0.0..=max).contains(&n));
        if c.get("outline").is_some_and(|v| !px(v, 20.0)) || c.get("shadow").is_some_and(|v| !px(v, 40.0)) {
            return Err("captions outline is 0 to 20 pixels, shadow 0 to 40".into());
        }
        if let Some(r) = c.get("reserve")
            && !closed(r, &["left_px", "right_px", "top_px", "bottom_px"], "captions reserve")?.values().all(|v| px(v, 4096.0))
        {
            return Err("captions reserve values are 0 to 4096 pixels".into());
        }
        if let Some(sp) = c.get("speakers") {
            let ok = |e: &Value| {
                closed(e, &["speaker", "color"], "captions speaker").is_ok_and(|e| {
                    e.get("speaker").and_then(Value::as_str).is_some_and(|n| !n.trim().is_empty() && n.len() <= 120) && e.get("color").is_some_and(hex)
                })
            };
            if !sp.as_array().is_some_and(|a| a.len() <= 16 && a.iter().all(ok)) {
                return Err("captions speakers are up to 16 {speaker, color #RRGGBB}".into());
            }
        }
    }
    Ok(())
}

fn validate_design(id: &str, d: &Design) -> std::result::Result<(), String> {
    if !valid_key(id) || d.name.trim().is_empty() || d.name.len() > 240 || d.version == 0 {
        return Err(format!("design {id}: invalid id, name or version"));
    }
    let layers = d.scene["layers"].as_array().ok_or(format!("design {id}: scene has no layers"))?;
    let mut names = std::collections::BTreeSet::new();
    let find = |key: &str| layers.iter().find(|l| l["key"] == key);
    for slot in &d.slots {
        if !valid_key(&slot.name) || !names.insert(slot.name.as_str()) {
            return Err(format!("design {id}: slot names are unique short names"));
        }
        let rowed = matches!(slot.kind, SlotKind::List | SlotKind::Index);
        if rowed != slot.layer.is_empty() || rowed && slot.default.is_some() {
            return Err(format!("design {id}: slot {}: a list or index slot has no layer or default; the others name one layer", slot.name));
        }
        if (slot.kind == SlotKind::List) == slot.rows.is_empty()
            || (slot.kind == SlotKind::Index) != (slot.list.is_some() && slot.states.is_some())
            || slot.kind != SlotKind::Index && slot.scroll.is_some()
        {
            return Err(format!("design {id}: slot {}: only a list has rows, only an index has list, states and scroll", slot.name));
        }
        match slot.kind {
            SlotKind::List => validate_rows(slot, &find).map_err(|e| format!("design {id}: slot {}: {e}", slot.name))?,
            SlotKind::Index => validate_index(slot, &d.slots, &find).map_err(|e| format!("design {id}: slot {}: {e}", slot.name))?,
            kind => {
                let layer = find(&slot.layer).ok_or(format!("design {id}: slot {} names a missing layer", slot.name))?;
                let fits = match kind {
                    SlotKind::Text => layer["kind"] == "text",
                    SlotKind::Image => layer["kind"] == "image",
                    _ => colorable(layer),
                };
                if !fits {
                    return Err(format!("design {id}: slot {} does not fit layer {} ({})", slot.name, slot.layer, layer["kind"]));
                }
            }
        }
    }
    if d.slots.len() > 32 || d.motion.len() > 128 || d.out_at.is_some_and(|t| !(t.is_finite() && t >= 0.0)) {
        return Err(format!("design {id}: too many slots or motion commands, or invalid out_at"));
    }
    Ok(())
}

/// The style kit and layout region checks `graphic.create` runs, again when a design is saved or approved. A design
/// made with the brief's explicit `off_kit` (in its provenance) skips the kit; the region is checked when the
/// design's scene names a layout (`source.layout`). Not part of `validate_design`, so a library that predates the
/// check still loads.
fn kit_and_region(id: &str, d: &Design, kit: &Value) -> std::result::Result<(), String> {
    let mut problems = if d.provenance["off_kit"] == true { vec![] } else { super::graphic_steps::kit_problems(&d.scene, &d.motion, kit) };
    let (w, h) = (d.scene["width"].as_f64().unwrap_or(1920.0), d.scene["height"].as_f64().unwrap_or(1080.0));
    if let Some(region) = d.scene["source"]["layout"].as_str().and_then(|l| super::graphic_helpers::layout_region(l, w, h)) {
        problems.extend(super::graphic_helpers::outside_region(&d.scene, region));
    }
    if problems.is_empty() { Ok(()) } else { Err(format!("design {id}: {}", problems.join("; "))) }
}
fn colorable(layer: &Value) -> bool {
    matches!(layer["kind"].as_str(), Some("text" | "rect" | "path"))
}
fn validate_rows<'a>(slot: &Slot, find: &impl Fn(&str) -> Option<&'a Value>) -> std::result::Result<(), String> {
    let mut seen = std::collections::BTreeSet::new();
    if slot.rows.len() > 64 || slot.rows.iter().any(|r| r.is_empty() || r.len() > 8) {
        return Err("a list has 1 to 64 rows of 1 to 8 layers".into());
    }
    for row in &slot.rows {
        for (i, key) in row.iter().enumerate() {
            let layer = find(key).ok_or(format!("row layer {key} is missing"))?;
            if i == 0 && layer["kind"] != "text" || !seen.insert(key.as_str()) {
                return Err(format!("each row starts with its text layer and uses its own layers ({key})"));
            }
        }
    }
    Ok(())
}
fn validate_index<'a>(slot: &Slot, slots: &[Slot], find: &impl Fn(&str) -> Option<&'a Value>) -> std::result::Result<(), String> {
    let list = slots.iter().find(|l| Some(&l.name) == slot.list.as_ref() && l.kind == SlotKind::List).ok_or("list must name a list slot")?;
    let states = slot.states.as_ref().ok_or("states are missing")?;
    if let Some(sc) = &slot.scroll {
        let y = |row: &Vec<String>| find(&row[0]).and_then(|l| l["position"][1].as_f64());
        let spaced = list.rows.len() >= 2 && y(&list.rows[0]).zip(y(&list.rows[1])).is_some_and(|(a, b)| b > a);
        if !spaced || !(1..=list.rows.len()).contains(&sc.row) || !(0.0..=3.0).contains(&sc.ease_seconds) {
            return Err("scroll needs a list of at least 2 rows stacked downward, a row within the list and ease_seconds 0 to 3".into());
        }
    }
    for row in &list.rows {
        for (i, key) in row.iter().enumerate() {
            let colors = [&states.current, &states.past, &states.upcoming];
            if colors.iter().any(|c| c.len() != row.len()) {
                return Err("each state gives one color (or null) per row layer".into());
            }
            if colors.iter().all(|c| c[i].is_none()) {
                continue;
            }
            if colors.iter().any(|c| c[i].as_deref().is_some_and(|h| !super::node_registry::is_color(h))) {
                return Err("state colors are #RRGGBB".into());
            }
            let layer = find(key).ok_or(format!("row layer {key} is missing"))?;
            if !colorable(layer) || layer["keys"].as_array().into_iter().flatten().any(|k| k["path"] == "paint/fillColor") {
                return Err(format!("row layer {key} must be a text, rect or path layer without its own color keys"));
            }
        }
    }
    Ok(())
}
/// File version: 2 once a design uses a list or index slot.
fn file_version(lib: &Library) -> u32 {
    if lib.designs.values().flat_map(|d| &d.slots).any(|s| matches!(s.kind, SlotKind::List | SlotKind::Index)) { 2 } else { 1 }
}

fn root(s: &Session, cmd: &str) -> Result<PathBuf> {
    let dir = s.persistence.as_ref().map(|p| &p.data_dir).or(s.data_dir.as_ref()).ok_or_else(|| bad(cmd, "the show library needs the app data folder"))?;
    Ok(dir.join("show-library"))
}
fn empty(show: &str) -> Library {
    Library { version: 1, show: show.into(), revision: 0, style_kit: json!({}), designs: BTreeMap::new() }
}
pub fn load(s: &Session, show: &str, cmd: &str) -> Result<Library> {
    let path = root(s, cmd)?.join(format!("{show}.json"));
    let bytes = match std::fs::metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(empty(show)),
        Err(e) => return Err(bad(cmd, format!("cannot read the show library: {e}"))),
        Ok(m) if m.len() > MAX_FILE => return Err(bad(cmd, "the show library exceeds 8 MiB")),
        Ok(_) => std::fs::read(&path).map_err(|e| bad(cmd, format!("cannot read the show library: {e}")))?,
    };
    let lib: Library = serde_json::from_slice(&bytes).map_err(|e| bad(cmd, format!("the show library is damaged and was left as is: {e}")))?;
    if !matches!(lib.version, 1 | 2) || lib.show != show || lib.designs.len() > MAX_DESIGNS {
        return Err(bad(cmd, "unsupported show library file; left as is"));
    }
    validate_style_kit(&lib.style_kit).map_err(|e| bad(cmd, e))?;
    for (id, d) in &lib.designs {
        validate_design(id, d).map_err(|e| bad(cmd, e))?;
    }
    Ok(lib)
}
/// Compare-and-swap write. ponytail: revision check without a file lock; two apps writing the same show at
/// the same instant can still race. Add the show-profiles lock file if that ever happens.
fn store(s: &Session, mut lib: Library, expected: u64, cmd: &str) -> Result<Library> {
    let current = load(s, &lib.show, cmd)?.revision;
    if current != expected {
        return Err(bad(cmd, format!("the show library changed (revision {current}, expected {expected}); read it again")));
    }
    validate_style_kit(&lib.style_kit).map_err(|e| bad(cmd, e))?;
    for (id, d) in &lib.designs {
        validate_design(id, d).map_err(|e| bad(cmd, e))?;
    }
    if lib.designs.len() > MAX_DESIGNS {
        return Err(bad(cmd, "a show holds at most 256 designs"));
    }
    lib.revision = current + 1;
    lib.version = file_version(&lib);
    let dir = root(s, cmd)?;
    std::fs::create_dir_all(&dir).map_err(|e| bad(cmd, e.to_string()))?;
    let bytes = serde_json::to_vec_pretty(&lib).map_err(|e| bad(cmd, e.to_string()))?;
    assembly_format::atomic_write(&dir.join(format!("{}.json", lib.show)), &bytes).map_err(|e| bad(cmd, format!("cannot save the show library: {e}")))?;
    Ok(lib)
}

/// The current project's show, from its sidecar. `None` when the project is unsaved or names no show.
pub fn current_show(s: &Session) -> Option<String> {
    let path = format!("{}{SIDECAR}", s.path.as_deref()?);
    let v: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    v["show"].as_str().filter(|k| valid_key(k)).map(str::to_owned)
}
pub fn require_show(s: &Session, cmd: &str) -> Result<String> {
    current_show(s).ok_or_else(|| bad(cmd, "This project has no show yet. Set its show first (graphic.show.set)."))
}
fn show_param(s: &Session, p: &Value, cmd: &str) -> Result<String> {
    if p.get("show").is_some() { key(p, "show", cmd).map(str::to_owned) } else { require_show(s, cmd) }
}

/// Fingerprint of a design as placed (`graphic.place` records it in its proposal).
pub fn design_sha(d: &Design) -> String {
    format!("{:x}", Sha256::digest(serde_json::to_vec(d).unwrap_or_default()))
}
/// An approved design of `show`, the only kind tools may use.
pub fn approved(s: &Session, show: &str, id: &str, cmd: &str) -> Result<Design> {
    load(s, show, cmd)?
        .designs
        .remove(id)
        .filter(|d| d.status == Status::Approved)
        .ok_or_else(|| bad(cmd, format!("`{id}` is not an approved design of the show `{show}`")))
}
/// A design of the show `show` that Place graphic may use: approved, or (only when the workflow author allowed it with
/// `allow_draft`) a draft of that same show. Another show's designs are never reachable here: `load` reads one show.
pub fn placeable(s: &Session, show: &str, id: &str, allow_draft: bool, cmd: &str) -> Result<Design> {
    if !allow_draft {
        return approved(s, show, id, cmd);
    }
    load(s, show, cmd)?.designs.remove(id).ok_or_else(|| bad(cmd, format!("`{id}` is not a design of the show `{show}`")))
}
fn summary(id: &str, d: &Design) -> Value {
    json!({"id":id,"name":d.name,"status":d.status,"version":d.version,"slots":d.slots,"duration_seconds":d.scene["duration"],
        "width":d.scene["width"],"height":d.scene["height"],"provenance":d.provenance})
}
/// Style kit of the current project's show, or `None` (no show / empty kit). The captions lane reads
/// `style_kit(s)?["captions"]`.
pub fn style_kit(s: &Session) -> Option<Value> {
    let show = current_show(s)?;
    load(s, &show, "graphic.styleKit.get").ok().map(|lib| lib.style_kit).filter(|k| k.as_object().is_some_and(|o| !o.is_empty()))
}
/// What the planner and the AI may see about graphics: the current show, its style kit and its approved designs
/// (summaries, no drafts). Used by `graphic.library.list` and by the planner context (wiring lane).
pub fn ai_context(s: &Session) -> Result<Value> {
    let Some(show) = current_show(s) else {
        return Ok(json!({"show":null,"style_kit":{},"designs":[],"note":"This project has no show; create graphics from scratch."}));
    };
    let lib = load(s, &show, "graphic.library.list")?;
    let designs: Vec<Value> = lib.designs.iter().filter(|(_, d)| d.status == Status::Approved).map(|(id, d)| summary(id, d)).collect();
    Ok(json!({"show":show,"revision":lib.revision,"style_kit":lib.style_kit,"designs":designs}))
}

/// Save (or replace) a draft design. Used by `graphic.create` (reusable mode) on apply. An approved design
/// is never overwritten: a new draft needs a new id.
pub fn save_draft(s: &Session, show: &str, id: &str, mut design: Design, cmd: &str) -> Result<Design> {
    let mut lib = load(s, show, cmd)?;
    let expected = lib.revision;
    if let Some(old) = lib.designs.get(id) {
        if old.status == Status::Approved {
            return Err(bad(cmd, format!("`{id}` is already an approved design; name the new design differently")));
        }
        design.version = old.version + 1;
    } else {
        design.version = 1;
    }
    design.status = Status::Draft;
    kit_and_region(id, &design, &lib.style_kit).map_err(|e| bad(cmd, e))?;
    lib.designs.insert(id.into(), design.clone());
    store(s, lib, expected, cmd)?;
    Ok(design)
}

pub fn show_get(s: &mut Session, _: &Value) -> Result<Value> {
    Ok(json!({"show":current_show(s)}))
}
pub fn show_set(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "graphic.show.set";
    let show = key(p, "show", CMD)?;
    let project = s.path.as_deref().ok_or_else(|| bad(CMD, "save the project first"))?;
    assembly_format::atomic_write(std::path::Path::new(&format!("{project}{SIDECAR}")), json!({"show":show}).to_string().as_bytes())
        .map_err(|e| bad(CMD, e.to_string()))?;
    Ok(json!({"show":show}))
}
pub fn list(s: &mut Session, _: &Value) -> Result<Value> {
    ai_context(s)
}
pub fn get(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "graphic.library.get";
    let show = require_show(s, CMD)?;
    let id = key(p, "design", CMD)?;
    let d = approved(s, &show, id, CMD)?;
    Ok(json!({"show":show,"id":id,"design":d,"sha256":design_sha(&d)}))
}
pub fn drafts(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "graphic.library.drafts";
    let show = show_param(s, p, CMD)?;
    let lib = load(s, &show, CMD)?;
    let all: BTreeMap<_, _> = lib.designs.iter().filter(|(_, d)| d.status == Status::Draft).collect();
    Ok(json!({"show":show,"revision":lib.revision,"designs":all}))
}
pub fn approve(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "graphic.library.approve";
    let show = show_param(s, p, CMD)?;
    let id = key(p, "design", CMD)?;
    let version = p["version"].as_u64().ok_or_else(|| bad(CMD, "version is the draft version you reviewed"))?;
    let mut lib = load(s, &show, CMD)?;
    let expected = lib.revision;
    let d = lib.designs.get_mut(id).ok_or_else(|| bad(CMD, format!("no design `{id}` in `{show}`")))?;
    if d.version != version {
        return Err(bad(CMD, format!("`{id}` is now version {}; review it again", d.version)));
    }
    kit_and_region(id, d, &lib.style_kit).map_err(|e| bad(CMD, e))?;
    d.status = Status::Approved;
    let out = summary(id, d);
    store(s, lib, expected, CMD)?;
    Ok(out)
}
/// User only (never an assistant query or edit): install a design as a draft without a workflow run.
pub fn save(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "graphic.library.save";
    let show = show_param(s, p, CMD)?;
    let id = key(p, "id", CMD)?;
    let mut raw = p["design"].clone();
    let o = raw.as_object_mut().ok_or_else(|| bad(CMD, "design is the design: {name, slots, scene, motion?, out_at?, provenance?}"))?;
    o.entry("status").or_insert(json!("draft"));
    o.entry("version").or_insert(json!(1));
    if o.get("provenance").is_none_or(Value::is_null) {
        o.insert("provenance".into(), json!({"created_by":CMD}));
    }
    let design: Design = serde_json::from_value(raw).map_err(|e| bad(CMD, format!("not a design: {e}")))?;
    validate_design(id, &design).map_err(|e| bad(CMD, e))?;
    let saved = save_draft(s, &show, id, design, CMD)?;
    Ok(json!({"show":show,"id":id,"design":summary(id, &saved)}))
}
pub fn copy(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "graphic.library.copy";
    let from = key(p, "from_show", CMD)?;
    let id = key(p, "design", CMD)?;
    let to: String = if p.get("to_show").is_some() { key(p, "to_show", CMD)?.to_owned() } else { require_show(s, CMD)? };
    let new_id = if p.get("as").is_some() { key(p, "as", CMD)? } else { id };
    if from == to && new_id == id {
        return Err(bad(CMD, "copy to another show or under another name"));
    }
    let source = load(s, from, CMD)?.designs.remove(id).ok_or_else(|| bad(CMD, format!("no design `{id}` in `{from}`")))?;
    let mut lib = load(s, &to, CMD)?;
    let expected = lib.revision;
    if lib.designs.contains_key(new_id) {
        return Err(bad(CMD, format!("`{to}` already has a design `{new_id}`")));
    }
    let provenance = json!({"copied_from":{"show":from,"design":id,"version":source.version,"sha256":design_sha(&source)}});
    // A copy arrives as a draft: each show approves what it reuses.
    let design = Design { status: Status::Draft, version: 1, provenance, ..source };
    lib.designs.insert(new_id.into(), design.clone());
    store(s, lib, expected, CMD)?;
    Ok(json!({"show":to,"id":new_id,"design":summary(new_id, &design)}))
}
pub fn kit_get(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "graphic.styleKit.get";
    let show = if p.get("show").is_some() { Some(key(p, "show", CMD)?.to_owned()) } else { current_show(s) };
    let Some(show) = show else { return Ok(json!({"show":null,"revision":0,"style_kit":{}})) };
    let lib = load(s, &show, CMD)?;
    Ok(json!({"show":show,"revision":lib.revision,"style_kit":lib.style_kit}))
}
pub fn kit_set(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "graphic.styleKit.set";
    let show = show_param(s, p, CMD)?;
    let expected = p["expected_revision"].as_u64().ok_or_else(|| bad(CMD, "expected_revision is the revision you read"))?;
    validate_style_kit(&p["style_kit"]).map_err(|e| bad(CMD, e))?;
    let mut lib = load(s, &show, CMD)?;
    lib.style_kit = p["style_kit"].clone();
    let lib = store(s, lib, expected, CMD)?;
    Ok(json!({"show":show,"revision":lib.revision,"style_kit":lib.style_kit}))
}

pub(crate) fn commands() -> Vec<CommandSpec> {
    let spec = |id, label, params, run| CommandSpec { id, label, menu: &[], shortcut: None, params, enabled: always, run, journal: false };
    // The graphic.* library commands were removed 2026-11-25 (no screen or agent used them); the workflow
    // graphic steps and their tests call the functions above directly.
    vec![
        // The planner prompt (wiring lane) reads the library view under this id.
        spec("graphics.showLibrary", "Show Library for Planning", "{} -> {show, style_kit, designs:[approved design summaries with slots]}", list),
    ]
}
