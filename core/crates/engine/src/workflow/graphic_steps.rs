//! `graphic.place` and `graphic.create` (decided 2026-11-04, "Graphics" and "Designs belong to a show").
//!
//! **Place graphic** (pass, no AI): puts an approved design of the current show on the timeline at each `when`
//! (a moment reference or a time), fills its slots, and proposes it for review; apply lands every placement as one
//! Undo. The placed graphic is an ordinary editable native graphic.
//!
//! Slot values (`slots` setting): `{name, value}` for text, color and image; `{name, items:[..]}` for a list;
//! `{name, row}` (1 = first row) or `{name, timed:[{at:{seconds}|{moment}, row}]}` for an index. A timed index
//! writes hold keyframes on the row colors inside each placed graphic, so the current row moves without the graphic
//! entering again. With a `chapters` input (chapter-list from `chapters.find`) and the `chapters` setting
//! `{list, index}`, the list fills from the chapter titles and the index moves at each chapter start; `when` defaults
//! to the first chapter start and `duration` to the end of the last chapter.
//!
//! `chapters: {each: <text slot>}` instead places the design once per chapter, at its start, with that slot holding
//! the chapter title (chapter cards). `allow_draft: true` (a workflow setting; the AI planner may not set it) lets
//! the step place a DRAFT design of the current show: the proposal says `draft: true` with the design id and version,
//! and each placed graphic is named "<design> (draft vN, needs approval)". Default: approved designs only.
//!
//! **Create graphic** (AI at the authoring point only, like `judgment.edit`): Decide (`graphic-create.js`) asks
//! the AI once for a scene recipe, saved verbatim as a file (`path`) with `decided_for`, the fingerprint of what it
//! was decided on (brief, mode, slots, data file, places, show, style kit). The step replays the file without AI:
//! it expands the recipe's `chart` / `map` blocks with the helpers (exact positions), checks it (allowed motion
//! commands only, style kit colors and fonts unless `off_kit`, declared slots), previews it on a scratch copy and
//! renders three stills for the review. `one_off` places it; `reusable_design` saves a DRAFT design into the show
//! library on apply (approving stays the user's). A one-off's keys without their own hold or easing get the house
//! ease, and its `out_at` (given, or derived as the end of the longest keyless stretch) must sit between the
//! entrance and the exit. Library save and approve run the style kit and layout region checks again.
//!
//! Recipe file (version 1):
//! ```json
//! {"version":1,"scene":{importScene scene v1/v2},"motion":[{"id":"layer.style.add","params":{}}],
//!  "slots":[{"name":"name","type":"text","layer":"name","default":"Eric"}],"out_at":4.0,
//!  "chart":{"kind":"bar","box":[x,y,w,h],"colors":["#E8424F"],"inner":0.6,"source_line":{"position":[x,y],"size":24,"color":"#333336"}},
//!  "map":{"view":{"bbox":[minLon,minLat,maxLon,maxLat],"width":w,"height":h,"canvas":[w,h]},"marker":{"radius":12,"color":"#E8424F"},"labels":{"size":28,"color":"#333336","offset":[20,0]}},
//!  "layout":"full_screen","note":"why this form"}
//! ```
//! `map` may also hold `routes:[{from,to,bend?}]` and `route:{color,width}`; its `view` may be left out when the
//! step has a `basemap` (required for a map: a real image of the world, see `graphic_helpers::basemap`).
//!
//! **Layout** (`layout` setting on both steps, else the recipe's `layout`): `corner_card` (definitions, bottom left),
//! `full_screen` (charts and maps, the whole frame; captions stay on top of it; covers
//! the sidebar: it takes the stacking order's track for a visual, above the furniture and under popups
//! (`screen_layout`), so an explicit track is refused), `center_modal` (one number or quote, centred, over a
//! generated `layout/dim` layer). Every layer must stay inside the layout's region (`graphic_helpers::layout_region`).
//!
//! **Popups** (screen layout spec section 4): a placement with a `corner_card` or `center_modal` layout, or none and
//! shorter than half the sequence (a lower third), gives way to the captions and faces: compacted (backing plates fit
//! their text), then stepped down in size to the show's `layout.popup_min_scale` (default 0.7), then moved within the
//! popup area (`screen_layout::zones`), never over the caption box, the furniture or a face (face boxes from an
//! optional `footage_log` input; without one the summary says faces were not checked). If nothing fits the step
//! fails with a templated reason instead of overlapping.
//!
//! **Timed** (`timed: true`, maps and charts timed to what is said; Round B, 2026-11-04): exactly one `when` and no
//! `duration`. Decide gets the transcript from 10 s before the `when` to 150 s after (about ten words a line, sequence
//! seconds) and, with `shapes` (a file of named areas, pipelines / shipping lanes and labels), the shapes and where
//! they land on the basemap. The recipe adds `beats:[{quote, occurrence?, near_seconds?, do, ..args}]`; each quote
//! resolves inside that transcript window, in spoken order. `until` (older recipes) is accepted and ignored: the end
//! is computed (decided 2026-11-05). A timed graphic is a scene in three parts:
//! - Establish: the base (every layer no beat draws: background, basemap, title, axes, places no beat points at)
//!   arrives together in one fade over the kit's in seconds; nothing appears later on its own.
//! - Build: each beat draws at its spoken time, or right after the establish if earlier.
//! - Settle: after the last beat, a read time (3 s, plus 1 s per 6 words of a stat or peak label, at most 3 s more),
//!   then the whole scene leaves together over the kit's out seconds.
//!
//! When more than 10 s pass after a beat with nothing new drawn, the graphic ends and re-enters for the next beat: one
//! placement per part, each with its own establish and settle, the earlier parts' beats shown as part of its base. A
//! part starts the kit's in seconds before its first beat, stays up at least 5 s and at most 180 s, and is cut at the
//! start of another full-screen graphic already on the timeline. The scene's own duration is nominal: its entrance is
//! fitted into the establish and its exit into the end. Protected regions: In = the establish, Out = the exit.
//! `graphic_helpers::beat_keys` writes each beat's keys (eased, between the end of the establish and `out_at`).
//! Actions: `zoom {to:[names]}` (first beat only; frames the map from the start), `area {name}`, `line {name}`, `route {i}`, `place {name}`,
//! `move {icon:"tanker", along: line name, route name or route number, seconds, repeat<=4}`, `stat {text, near: place}` (its numbers
//! must be spoken in the window), `chart_base` (nothing: the axes are base), `chart_draw {to: category}`,
//! `peak {category}`, `figure {value, label?}` (big figures and simple comparisons, History Shorts rule restored
//! 2026-11-05: a `center_modal` or `full_screen` layout; one row per figure, the white label over the figure in large
//! red, each revealed when it is said; the frame behind is dimmed and blurred (`blur_behind`, default
//! [`FIGURE_BLUR`] when unset); the red is the step's `figure_color`, else the kit's `emphasis` or `alert` color,
//! else `graphic_helpers::FIGURE_RED`, and the proposal records it; every number in a value must be spoken). The proposal lists the parts and the beats (time, quote, action, part) and shows one still per
//! beat (at most 8).
use super::graph_picture as picture;
use super::graphic_helpers as helpers;
use super::moment_ref::{self, Edge, MomentRef, Tolerances};
use super::screen_layout::{Rect, Zones, zones};
use super::show_library::{self as library, Design, Slot, SlotKind, Status};
use crate::Session;
use assembly_edit::transcript::SeqWord;
use assembly_time::{FrameRate, Tick, TimeRange};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

/// Editor actions both steps may run: import the scene, then its embedded motion commands (same graphic, selected).
/// With `blur_behind` they also lay a blur adjustment layer under the graphic (`blur_behind`).
pub const EMITS: &[&str] = &[
    "podcast.graphic.importScene",
    "podcast.graphic.command",
    "timeline.select",
    "edit.clear",
    "sequence.addTracks",
    "timeline.setTrack",
    "file.newAdjustmentLayer",
    "clip.rename",
    "timeline.place",
    "effects.apply",
    "effects.setParam",
];
/// The graphic commands a proposal itself may carry.
const PLACE_EMITS: &[&str] = &["podcast.graphic.importScene", "podcast.graphic.command"];
const MAX_RECIPE: u64 = 1 << 20;
const MAX_PLACEMENTS: usize = 64;
type Fail = (&'static str, String);

fn bound(s: &Session, binding: &Value) -> Result<(), Fail> {
    if s.state.active_sequence.map(|id| id.0) != binding["sequence"].as_u64() {
        return Err(("wrong_sequence", "Open the bound sequence".into()));
    }
    Ok(())
}

/// Times for each `when` entry: `{seconds}` or a moment reference (`{quote, occurrence?, near_seconds?, edge?}`).
fn placements(s: &Session, when: &Value) -> Result<Vec<(Tick, Value)>, Fail> {
    let list =
        when.as_array().filter(|a| !a.is_empty() && a.len() <= MAX_PLACEMENTS).ok_or(("invalid_settings", "Set when the graphic appears".to_string()))?;
    let q = s.active_sequence().ok_or(("missing_input", "Open a sequence".to_string()))?;
    let rate = s.sequence_rate();
    let mut words = None;
    let mut out = vec![];
    for item in list {
        if let Some(sec) = item.get("seconds") {
            let sec = sec.as_f64().filter(|n| n.is_finite() && *n >= 0.0).ok_or(("invalid_settings", "A time is seconds from the start".to_string()))?;
            let at = rate.snap(Tick::from_seconds_f64(sec));
            out.push((at, json!({"seconds":sec})));
            continue;
        }
        let r: MomentRef = serde_json::from_value(item.clone()).map_err(|e| ("invalid_settings", format!("Not a moment: {e}")))?;
        let words = words.get_or_insert_with(|| assembly_edit::transcript::sequence_words(q, &s.project.transcripts));
        let all = TimeRange::from_bounds(Tick::ZERO, q.duration());
        let hit = moment_ref::resolve(words, all, &r, Edge::Start, rate, Tolerances::default())
            .map_err(|report| ("moment", format!("The moment could not be found: {}", moment_ref::describe_failure(&report))))?;
        out.push((hit.at, hit.report));
    }
    Ok(out)
}

/// A slot value as placed. `Timed` holds (sequence seconds, row) pairs; rows count from 1.
#[derive(Clone, Debug, PartialEq)]
pub enum SlotValue {
    One(String),
    Items(Vec<String>),
    Row(usize),
    Timed(Vec<(f64, usize)>),
}

/// Fill slots and retime to `duration` for a placement starting at `start` (sequence seconds; timed values are
/// relative to it). Unknown slots and missing values without a default are refused.
pub fn fill(d: &Design, values: &BTreeMap<String, SlotValue>, duration: Option<f64>, start: f64) -> Result<Value, String> {
    if let Some(name) = values.keys().find(|k| !d.slots.iter().any(|s| &s.name == *k)) {
        return Err(format!("the design has no slot `{name}`"));
    }
    let mut scene = d.scene.clone();
    let mut hidden = BTreeSet::new();
    let layers = scene["layers"].as_array_mut().ok_or("the design has no layers")?;
    for slot in &d.slots {
        if slot.kind == SlotKind::Index {
            continue;
        }
        if slot.kind == SlotKind::List {
            let Some(SlotValue::Items(items)) = values.get(&slot.name) else { return Err(format!("fill the list slot `{}` with items", slot.name)) };
            if items.len() > slot.rows.len() || items.iter().any(|t| t.chars().count() > 2000) {
                return Err(format!("the list slot `{}` holds at most {} items", slot.name, slot.rows.len()));
            }
            for (row, item) in slot.rows.iter().zip(items.iter().map(Some).chain(std::iter::repeat(None))) {
                match item {
                    Some(text) => layers.iter_mut().find(|l| l["key"] == row[0].as_str()).ok_or("a list row is missing")?["text"] = json!(text),
                    None => hidden.extend(row.iter().cloned()),
                }
            }
            continue;
        }
        let value = match values.get(&slot.name) {
            Some(SlotValue::One(v)) => Some(v),
            None => slot.default.as_ref(),
            Some(_) => return Err(format!("slot `{}` takes one value", slot.name)),
        }
        .ok_or(format!("fill the slot `{}`", slot.name))?;
        let layer = layers.iter_mut().find(|l| l["key"] == slot.layer.as_str()).ok_or(format!("slot `{}` names a missing layer", slot.name))?;
        match slot.kind {
            SlotKind::Text if value.chars().count() <= 2000 => layer["text"] = json!(value),
            SlotKind::Color => {
                let mut c = helpers::rgba(value).ok_or(format!("slot `{}` is a color: #RRGGBB", slot.name))?;
                c[3] = layer["fill"][3].as_f64().unwrap_or(1.0);
                layer["fill"] = json!(c);
            }
            SlotKind::Image if std::path::Path::new(value).is_absolute() && std::path::Path::new(value).is_file() => layer["asset"] = json!(value),
            _ => return Err(format!("slot `{}` does not accept that value", slot.name)),
        }
    }
    if let Some(new) = duration {
        let old = scene["duration"].as_f64().unwrap_or(new);
        let fps = scene["fps"].as_f64().unwrap_or(30.0);
        let delta = new - old;
        let out_at = d.out_at;
        let mut last = 0.0f64;
        for layer in scene["layers"].as_array_mut().into_iter().flatten() {
            for key in layer.get_mut("keys").and_then(Value::as_array_mut).into_iter().flatten() {
                let t = key["time"].as_f64().or_else(|| key["frame"].as_f64().map(|f| f / fps)).unwrap_or(0.0);
                let shifted = if out_at.is_some_and(|o| t >= o) { t + delta } else { t };
                if key.get("frame").is_some() {
                    key["frame"] = json!((shifted * fps).round().max(0.0) as u64);
                } else {
                    key["time"] = json!(shifted);
                }
                last = last.max(shifted);
            }
        }
        if out_at.is_some_and(|o| new < o) || last > new + 1e-9 {
            return Err(format!("this design animates for {:.2} s; place it for at least that long", last.max(out_at.unwrap_or(0.0))));
        }
        scene["duration"] = json!(new);
    }
    // In / hold / out (before the index keys, which move inside the hold): the hold starts when the last
    // entrance key lands and ends at `out_at`, both in placed-scene time.
    if let Some(out) = d.out_at {
        let fps = d.scene["fps"].as_f64().unwrap_or(30.0);
        let delta = duration.map_or(0.0, |new| new - d.scene["duration"].as_f64().unwrap_or(new));
        let keys = d.scene["layers"].as_array().into_iter().flatten().flat_map(|l| l["keys"].as_array().into_iter().flatten());
        let intro = keys.filter_map(|k| k["time"].as_f64().or_else(|| k["frame"].as_f64().map(|f| f / fps))).filter(|t| *t < out).fold(0.0, f64::max);
        scene["hold"] = json!([intro, out + delta]);
    }
    // Each filled slot is exposed under its own name on the placed composition.
    let mut exposed = vec![];
    for slot in &d.slots {
        match slot.kind {
            SlotKind::Index => {}
            SlotKind::List => {
                let shown = slot.rows.iter().filter_map(|row| row.first()).filter(|k| !hidden.contains(*k));
                exposed.extend(shown.enumerate().map(|(i, k)| json!({"name":format!("{} {}", slot.name, i + 1),"layer":k,"type":"text"})));
            }
            _ => exposed.push(json!({"name":slot.name,"layer":slot.layer,"type":slot.kind})),
        }
    }
    scene["slots"] = json!(exposed);
    for slot in d.slots.iter().filter(|sl| sl.kind == SlotKind::Index) {
        index_keys(&mut scene, d, slot, values, start)?;
    }
    let layers = scene["layers"].as_array_mut().ok_or("the design has no layers")?;
    layers.retain(|l| !l["key"].as_str().is_some_and(|k| hidden.contains(k)));
    if let Some(l) = layers.iter().find(|l| [&l["parent"], &l["matte"]["layer"]].iter().any(|r| r.as_str().is_some_and(|k| hidden.contains(k)))) {
        return Err(format!("layer {} depends on an unused list row", l["key"]));
    }
    Ok(scene)
}

/// Color the rows of an index slot's list by state (past, current, upcoming). A timed index becomes hold keys on
/// `paint/fillColor`, one per change, in scene time; a row layer whose color never changes gets a plain fill.
fn index_keys(scene: &mut Value, d: &Design, slot: &Slot, values: &BTreeMap<String, SlotValue>, start: f64) -> Result<(), String> {
    let list = d.slots.iter().find(|l| Some(&l.name) == slot.list.as_ref()).ok_or("an index names a missing list")?;
    let states = slot.states.as_ref().ok_or("an index has no states")?;
    let shown = match values.get(&list.name) {
        Some(SlotValue::Items(items)) => items.len(),
        _ => 0,
    };
    let (fps, length) = (scene["fps"].as_f64().unwrap_or(30.0), scene["duration"].as_f64().unwrap_or(0.0));
    // (frame, current row) from the placement start; frame 0 is the state the graphic enters with.
    let mut points: Vec<(f64, Option<usize>)> = vec![(0.0, None)];
    match values.get(&slot.name) {
        None => {}
        Some(SlotValue::Row(r)) => points[0].1 = Some(*r),
        Some(SlotValue::Timed(timed)) => {
            let mut timed = timed.clone();
            timed.sort_by(|a, b| a.0.total_cmp(&b.0));
            for (at, r) in timed {
                let frame = ((at - start) * fps).round().max(0.0);
                if frame / fps >= length {
                    break;
                }
                if points.last().is_some_and(|p| p.0 == frame) {
                    points.pop();
                }
                points.push((frame, Some(r)));
            }
        }
        Some(SlotValue::One(_) | SlotValue::Items(_)) => return Err(format!("the index slot `{}` takes a row or timed rows", slot.name)),
    }
    if let Some(r) = points.iter().filter_map(|p| p.1).find(|r| *r == 0 || *r > shown) {
        return Err(format!("the index slot `{}` names row {r}; the list shows {shown}", slot.name));
    }
    let layers = scene["layers"].as_array_mut().ok_or("the design has no layers")?;
    for (n, row) in list.rows.iter().take(shown).enumerate() {
        for (i, key) in row.iter().enumerate() {
            let layer = layers.iter_mut().find(|l| l["key"] == key.as_str()).ok_or("a list row is missing")?;
            let own = layer["fill"].as_array().map(|a| a.iter().filter_map(Value::as_f64).collect::<Vec<_>>()).filter(|c| c.len() == 4);
            let own = own.map_or([1.0, 1.0, 1.0, 1.0], |c| [c[0], c[1], c[2], c[3]]);
            let color = |cur: Option<usize>| {
                let state = match cur {
                    Some(c) if c == n + 1 => &states.current,
                    Some(c) if c > n + 1 => &states.past,
                    _ => &states.upcoming,
                };
                state[i].as_deref().and_then(helpers::rgba).map_or(own, |mut c| {
                    c[3] = own[3];
                    c
                })
            };
            let mut keys: Vec<(f64, [f64; 4])> = vec![];
            for (frame, cur) in &points {
                let c = color(*cur);
                if keys.last().is_none_or(|k| k.1 != c) {
                    keys.push((*frame, c));
                }
            }
            layer["fill"] = json!(keys[0].1);
            if keys.len() > 1 {
                let list = layer.as_object_mut().ok_or("a layer is not an object")?.entry("keys").or_insert(json!([]));
                let list = list.as_array_mut().ok_or("layer keys are not a list")?;
                list.extend(keys.iter().map(|(frame, c)| json!({"path":"paint/fillColor","time":frame / fps,"value":c,"hold":true})));
            }
        }
    }
    if let Some(sc) = &slot.scroll {
        scroll_keys(layers, list, shown, sc, &points, fps)?;
    }
    Ok(())
}

/// The index `scroll`: every shown row layer gets its position moved up by `offset(t)` rows and its opacity scaled
/// so rows above the top display row fade out. `offset` steps at each change, eased over `ease_seconds`.
/// Existing position and opacity keys (the entrance and exit) keep their times and get the same offset.
fn scroll_keys(layers: &mut [Value], list: &Slot, shown: usize, sc: &library::Scroll, points: &[(f64, Option<usize>)], fps: f64) -> Result<(), String> {
    let y = |key: &str| layers.iter().find(|l| l["key"] == key).and_then(|l| l["position"][1].as_f64());
    let spacing = match (list.rows.first(), list.rows.get(1)) {
        (Some(a), Some(b)) => y(&b[0]).zip(y(&a[0])).map(|(b, a)| b - a).ok_or("a list row is missing")?,
        _ => return Err("scroll needs two rows".into()),
    };
    let rows_up = |cur: Option<usize>| cur.map_or(0.0, |c| c.saturating_sub(sc.row) as f64);
    // (start, end, from, to) of each move, in scene seconds.
    let mut moves: Vec<(f64, f64, f64, f64)> = vec![];
    let first = rows_up(points.first().and_then(|p| p.1));
    let mut now = first;
    for (frame, cur) in points.iter().skip(1) {
        let to = rows_up(*cur);
        if to != now {
            let t = frame / fps;
            moves.push((t, t + sc.ease_seconds, now, to));
            now = to;
        }
    }
    let offset = |t: f64| {
        moves.iter().fold(first, |o, &(a, b, from, to)| {
            if t >= b {
                to
            } else if t > a {
                from + (to - from) * (t - a) / (b - a)
            } else {
                o
            }
        })
    };
    if moves.is_empty() && first == 0.0 {
        return Ok(());
    }
    let times: Vec<f64> = moves.iter().flat_map(|m| [m.0, m.1]).collect();
    let ease = ease();
    for (n, row) in list.rows.iter().take(shown).enumerate() {
        for key in row {
            let layer = layers.iter_mut().find(|l| l["key"] == key.as_str()).ok_or("a list row is missing")?;
            let rest = [layer["position"][0].as_f64().unwrap_or(0.0), layer["position"][1].as_f64().unwrap_or(0.0), 0.0];
            modulate(layer, "transform/position", rest.to_vec(), &times, fps, &ease, |t, mut v| {
                if v.len() > 1 {
                    v[1] -= offset(t) * spacing;
                }
                v
            })?;
            // Display row of this row, 0 = the top: visible at 0 and below, gone one row above.
            modulate(layer, "transform/opacity", vec![100.0], &times, fps, &ease, |t, v| {
                let shown = (n as f64 - offset(t) + 1.0).clamp(0.0, 1.0);
                v.into_iter().map(|o| o * shown).collect()
            })?;
        }
    }
    Ok(())
}
/// The house ease ("ease in and out", 60 % influence both sides): scroll moves and one-off keys without their own.
fn ease() -> Value {
    json!({"in":{"speed":0,"influence":60},"out":{"speed":0,"influence":60}})
}
/// The hold of a one-off scene: the longest stretch with no key, the scene's start and end counting as keys. The
/// entrance ends where it starts and the exit begins where it ends.
fn hold(scene: &Value) -> (f64, f64) {
    let fps = scene["fps"].as_f64().filter(|f| *f > 0.0).unwrap_or(30.0);
    let duration = scene["duration"].as_f64().filter(|d| d.is_finite()).unwrap_or(0.0);
    let keys = scene["layers"].as_array().into_iter().flatten().flat_map(|l| l["keys"].as_array().into_iter().flatten());
    let mut times: Vec<f64> = keys.filter_map(|k| k["time"].as_f64().or_else(|| k["frame"].as_f64().map(|f| f / fps))).filter(|t| t.is_finite()).collect();
    times.extend([0.0, duration]);
    times.sort_by(f64::total_cmp);
    times.windows(2).map(|w| (w[0], w[1])).reduce(|best, g| if g.1 - g.0 > best.1 - best.0 { g } else { best }).unwrap_or((0.0, duration))
}
/// Rewrite a layer's keys on `path` as `f(t, value)`: its own keys keep their times and options, and a key is added
/// at each of `times` (value read off its own keys, linearly, or `rest` without keys) with `ease`.
// ponytail: linear read-off between the layer's own keys; the added keys sit after the entrance in practice.
fn modulate(layer: &mut Value, path: &str, rest: Vec<f64>, times: &[f64], fps: f64, ease: &Value, f: impl Fn(f64, Vec<f64>) -> Vec<f64>) -> Result<(), String> {
    let all = layer.as_object_mut().ok_or("a layer is not an object")?.entry("keys").or_insert(json!([]));
    let all = all.as_array_mut().ok_or("layer keys are not a list")?;
    let time = |k: &Value| k["time"].as_f64().or_else(|| k["frame"].as_f64().map(|fr| fr / fps)).unwrap_or(0.0);
    let nums = |k: &Value| -> Vec<f64> {
        match &k["value"] {
            Value::Array(a) => a.iter().filter_map(Value::as_f64).collect(),
            v => v.as_f64().into_iter().collect(),
        }
    };
    let (mut own, others): (Vec<Value>, Vec<Value>) = all.drain(..).partition(|k| k["path"] == path);
    *all = others;
    own.sort_by(|a, b| time(a).total_cmp(&time(b)));
    let read = |t: f64| -> Vec<f64> {
        let Some(after) = own.iter().position(|k| time(k) >= t) else { return own.last().map_or(rest.clone(), nums) };
        if after == 0 {
            return nums(&own[0]);
        }
        let (a, b) = (&own[after - 1], &own[after]);
        let u = (t - time(a)) / (time(b) - time(a)).max(1e-9);
        nums(a).iter().zip(nums(b)).map(|(x, y)| x + (y - x) * u).collect()
    };
    let mut out: Vec<Value> = times
        .iter()
        .filter(|t| !own.iter().any(|k| (time(k) - **t).abs() < 0.5 / fps))
        .map(|t| json!({"path":path,"time":t,"value":f(*t, read(*t)),"easing":ease}))
        .collect();
    for mut k in own.clone() {
        k["value"] = json!(f(time(&k), nums(&k)));
        out.push(k);
    }
    for k in &mut out {
        if k["value"].as_array().is_some_and(|a| a.len() == 1) {
            k["value"] = k["value"][0].clone();
        }
    }
    out.sort_by(|a, b| time(a).total_cmp(&time(b)));
    all.extend(out);
    Ok(())
}

/// One import per (time, filled scene).
/// A placed graphic records its `layout` in the scene's `source` (kept with the composition), so later steps can
/// read it off the timeline: `captions.add` with `avoid: "auto"` keeps captions clear of it. It records its screen
/// role there too (`tag`, from `screen_layout::placed_tag`), which decides its track.
fn place_commands(placed: &[(Tick, Value)], motion: &[Value], name: &str, track: Option<u64>, layout: Option<&str>, tag: &Value) -> Vec<Value> {
    let mut commands = vec![];
    for (t, scene) in placed {
        let mut scene = scene.clone();
        if let Some(l) = layout {
            if !scene["source"].is_object() {
                scene["source"] = json!({});
            }
            scene["source"]["layout"] = json!(l);
        }
        for (k, v) in tag.as_object().into_iter().flatten() {
            if !scene["source"].is_object() {
                scene["source"] = json!({});
            }
            scene["source"][k] = v.clone();
        }
        let mut params = json!({"scene":scene,"name":name,"time":t.0});
        if let Some(track) = track {
            params["track"] = json!(track);
        }
        commands.push(json!({"id":"podcast.graphic.importScene","params":params}));
        if !motion.is_empty() {
            // importScene selects the new graphic, so the wrapper edits exactly that one.
            commands.push(json!({"id":"podcast.graphic.command","params":{"commands":motion}}));
        }
    }
    commands
}
fn track(settings: &Value) -> Option<u64> {
    settings["track"].as_u64().filter(|n| *n >= 1).map(|n| n - 1)
}
fn duration(settings: &Value) -> Option<f64> {
    settings["duration"].as_f64().filter(|n| n.is_finite() && *n > 0.0)
}
/// The `slots` setting as values; timed `at` moments resolve against the sequence.
fn slot_values(s: &Session, settings: &Value) -> Result<BTreeMap<String, SlotValue>, Fail> {
    let mut out = BTreeMap::new();
    for v in settings["slots"].as_array().into_iter().flatten() {
        let name = v["name"].as_str().unwrap_or("").to_owned();
        let value = if let Some(text) = v["value"].as_str() {
            SlotValue::One(text.into())
        } else if let Some(items) = v["items"].as_array() {
            SlotValue::Items(items.iter().map(|i| i.as_str().unwrap_or("").to_owned()).collect())
        } else if let Some(row) = v["row"].as_u64() {
            SlotValue::Row(row as usize)
        } else if let Some(timed) = v["timed"].as_array().filter(|t| !t.is_empty()) {
            let ats: Vec<Value> = timed.iter().map(|t| t["at"].clone()).collect();
            let times = placements(s, &json!(ats))?;
            SlotValue::Timed(times.iter().zip(timed).map(|((t, _), item)| (t.seconds(), item["row"].as_u64().unwrap_or(0) as usize)).collect())
        } else {
            return Err(("invalid_settings", format!("Give the slot `{name}` a value, items, a row or timed rows")));
        };
        out.insert(name, value);
    }
    Ok(out)
}
/// Chapter-list wiring: the list slot gets the titles, the index slot a row per chapter start. Returns the first
/// start and the last end (sequence seconds).
fn chapter_values(chapters: &Value, binding: &Value, map: &Value, values: &mut BTreeMap<String, SlotValue>) -> Result<(f64, f64), Fail> {
    let list = chapters["chapters"].as_array().filter(|l| !l.is_empty()).ok_or(("missing_input", "The chapters input has no chapters".to_string()))?;
    if chapters["binding"]["sequence"] != binding["sequence"] {
        return Err(("wrong_sequence", "The chapters were found on another sequence".into()));
    }
    let (Some(list_slot), Some(index_slot)) = (map["list"].as_str(), map["index"].as_str()) else {
        return Err(("invalid_settings", "Set which list and index slots the chapters fill".into()));
    };
    let starts: Vec<f64> = list.iter().map(|c| c["start_seconds"].as_f64().unwrap_or(0.0)).collect();
    values.insert(list_slot.into(), SlotValue::Items(list.iter().map(|c| c["title"].as_str().unwrap_or("").to_owned()).collect()));
    values.insert(index_slot.into(), SlotValue::Timed(starts.iter().enumerate().map(|(i, t)| (*t, i + 1)).collect()));
    let end = list.last().and_then(|c| c["end_seconds"].as_f64()).unwrap_or(0.0);
    Ok((starts[0], end))
}

/// Run the commands in `work`, refusing anything outside `EMITS` or the audited project edits.
fn run(work: &mut Session, commands: &Value) -> crate::Result<()> {
    for c in commands.as_array().into_iter().flatten() {
        let id = c["id"].as_str().unwrap_or("");
        if !PLACE_EMITS.contains(&id) || !crate::podcast_assistant::project_edit(id) {
            return Err(crate::commands::bad("graphic", format!("`{id}` is not an allowed editor action")));
        }
        crate::assistant_parameters::validate_proposal(id, &c["params"])?;
        work.execute(id, c["params"].clone())?;
    }
    Ok(())
}
/// `native.apply` arm for `graphic-commands` (place and one-off create): one Undo in the candidate session.
pub fn apply_commands(work: &mut Session, proposal: &Value) -> crate::Result<Value> {
    super::blur_behind::around(work, proposal["blur_behind"].as_f64(), |w| run(w, &proposal["commands"]))?;
    Ok(json!({"sequence":proposal["binding"]["sequence"],"placed":proposal["placements"].as_array().map_or(0, Vec::len),"design":proposal["design"]}))
}
/// `native.apply` arm for `graphic-design`: save the reviewed draft into the show library. No timeline change.
pub fn apply_design(s: &Session, proposal: &Value) -> crate::Result<Value> {
    const CMD: &str = "graphic.create";
    let show = proposal["show"].as_str().unwrap_or("");
    let id = proposal["design_id"].as_str().unwrap_or("");
    let design: Design = serde_json::from_value(proposal["design"].clone()).map_err(|e| crate::commands::bad(CMD, e.to_string()))?;
    let saved = library::save_draft(s, show, id, design, CMD)?;
    Ok(json!({"sequence":proposal["binding"]["sequence"],"show":show,"design":id,"version":saved.version,"status":"draft"}))
}

/// Preview on a scratch copy and render stills at 25 %, 50 % and 90 % of the first placement.
fn preview(s: &Session, commands: &Value, blur: Option<f64>, first: Tick, seconds: f64) -> Result<Vec<Value>, Fail> {
    preview_at(s, commands, blur, first, &[0.25 * seconds, 0.5 * seconds, 0.9 * seconds])
}
/// Preview on a scratch copy and render a still at each offset (seconds after `first`).
fn preview_at(s: &Session, commands: &Value, blur: Option<f64>, first: Tick, offsets: &[f64]) -> Result<Vec<Value>, Fail> {
    let mut work = crate::podcast_assistant::snapshot(s);
    super::blur_behind::around(&mut work, blur, |w| run(w, commands)).map_err(|e| ("graphic", format!("The graphic cannot be placed: {e}")))?;
    let mut stills = vec![];
    for off in offsets {
        let t = first + Tick::from_seconds_f64(*off);
        // ponytail: 320x180 keeps three stills small inside the run journal; render bigger on demand if needed.
        if let Ok(frame) = crate::podcast_assistant::render_frame(&work, t, 320, 180, "after") {
            stills.push(frame);
        }
    }
    Ok(stills)
}

/// The `graphic.place` adapter. `chapters` is the optional chapter-list input.
pub fn plan_place(s: &Session, binding: &Value, chapters: Option<&Value>, log: Option<&Value>, settings: &Value) -> Result<Value, Fail> {
    const CMD: &str = "graphic.place";
    bound(s, binding)?;
    let show = library::require_show(s, CMD).map_err(|e| ("no_show", e.to_string()))?;
    let id = settings["design"].as_str().unwrap_or("");
    let allow_draft = settings["allow_draft"] == true;
    let design = library::placeable(s, &show, id, allow_draft, CMD).map_err(|e| ("design", e.to_string()))?;
    let draft = design.status == library::Status::Draft;
    // A draft placed for review is labelled on the timeline until the design is approved and placed again.
    let label = if draft { format!("{} (draft v{}, needs approval)", design.name, design.version) } else { design.name.clone() };
    let mut values = slot_values(s, settings)?;
    let mut when = settings["when"].clone();
    let mut length = duration(settings);
    // `chapters: {each: slot}`: one placement per chapter, at its start, with that text slot holding its title.
    if let Some(each) = settings["chapters"]["each"].as_str() {
        let c = chapters.ok_or(("missing_input", "Connect a chapter list to place one per chapter".to_string()))?;
        let list = c["chapters"]
            .as_array()
            .filter(|l| !l.is_empty() && l.len() <= MAX_PLACEMENTS)
            .ok_or(("missing_input", "The chapters input has no chapters".to_string()))?;
        if c["binding"]["sequence"] != binding["sequence"] {
            return Err(("wrong_sequence", "The chapters were found on another sequence".into()));
        }
        let rate = s.sequence_rate();
        let mut placed = vec![];
        for ch in list {
            let start = ch["start_seconds"].as_f64().filter(|t| t.is_finite() && *t >= 0.0).ok_or(("invalid_input", "A chapter has no start".to_string()))?;
            let mut v = values.clone();
            v.insert(each.to_owned(), SlotValue::One(ch["title"].as_str().unwrap_or("").to_owned()));
            let t = rate.snap(Tick::from_seconds_f64(start));
            placed.push((t, fill(&design, &v, length, t.seconds()).map_err(|e| ("invalid_settings", e))?));
        }
        let at: Vec<(Tick, Value)> = placed.iter().zip(list).map(|((t, _), ch)| (*t, json!({"chapter":ch["title"]}))).collect();
        return place_proposal(s, binding, &show, id, &design, draft, &label, settings, chapters, log, &placed, &at);
    }
    let span = match (chapters, settings.get("chapters")) {
        (Some(c), Some(map)) => Some(chapter_values(c, binding, map, &mut values)?),
        (None, Some(_)) => return Err(("missing_input", "Connect a chapter list to fill the slots from chapters".into())),
        (Some(_), None) => return Err(("invalid_settings", "Set which list and index slots the chapters fill".into())),
        (None, None) => None,
    };
    if let Some((first, _)) = span
        && when.is_null()
    {
        when = json!([{"seconds":first}]);
    }
    let at = placements(s, &when)?;
    if let Some((_, end)) = span
        && length.is_none()
    {
        // ponytail: one span from the first placement to the last chapter's end; set `duration` for anything else.
        length = Some(end - at[0].0.seconds()).filter(|n| *n > 0.0);
    }
    let placed = at
        .iter()
        .map(|(t, _)| fill(&design, &values, length, t.seconds()).map(|scene| (*t, scene)))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| ("invalid_settings", e))?;
    place_proposal(s, binding, &show, id, &design, draft, &label, settings, chapters, log, &placed, &at)
}

#[allow(clippy::too_many_arguments)]
fn place_proposal(
    s: &Session,
    binding: &Value,
    show: &str,
    id: &str,
    design: &Design,
    draft: bool,
    label: &str,
    settings: &Value,
    chapters: Option<&Value>,
    log: Option<&Value>,
    placed: &[(Tick, Value)],
    at: &[(Tick, Value)],
) -> Result<Value, Fail> {
    let layout = settings["layout"].as_str();
    if let Some(l) = layout {
        let scene = &placed[0].1;
        let region = helpers::layout_region(l, scene["width"].as_f64().unwrap_or(1920.0), scene["height"].as_f64().unwrap_or(1080.0))
            .ok_or(("invalid_settings", format!("Layout is one of {}", helpers::LAYOUTS.join(", "))))?;
        let out = helpers::outside_region(scene, region);
        if !out.is_empty() {
            return Err(("invalid_settings", format!("The design {} does not fit the {l} layout: {}", design.name, out.join("; "))));
        }
    }
    let (placed, fitted) = fit_popups(s, placed, layout, log, &design.name)?;
    let scenes: Vec<&Value> = placed.iter().map(|(_, sc)| sc).collect();
    let tag = super::screen_layout::placed_tag(s, &scenes, layout, settings);
    let commands = json!(place_commands(&placed, &design.motion, label, track_for(settings, layout)?, layout, &tag));
    let blur = super::blur_behind::setting(settings, layout)?;
    let seconds = placed[0].1["duration"].as_f64().unwrap_or(0.0);
    let first = at.first().map_or(Tick::ZERO, |p| p.0);
    let stills = preview(s, &commands, blur, first, seconds)?;
    let views: Vec<Value> = at.iter().map(|(t, r)| json!({"at_seconds":t.seconds(),"ref":r})).collect();
    let what = if draft { format!("the DRAFT design {} (v{}, not approved yet)", design.name, design.version) } else { design.name.clone() };
    Ok(json!({"kind":"graphic-commands","binding":binding,"show":show,"draft":draft,
        "design":{"id":id,"name":design.name,"version":design.version,"status":design.status,"draft":draft,"sha256":library::design_sha(design)},
        "slots":settings["slots"],"chapters":chapters.map(|c| json!({"sha256":c["sha256"],"count":c["chapters"].as_array().map_or(0, Vec::len)})),
        "duration_seconds":seconds,"placements":views,"commands":commands,"stills":stills,"blur_behind":blur,
        "summary":format!("Place {what} {} time{} ({:.1} s each).{fitted}", at.len(), if at.len() == 1 { "" } else { "s" }, seconds)}))
}

// ---- Create graphic ----

fn data(settings: &Value) -> Result<Option<(Value, String)>, Fail> {
    match settings["data"].as_str().filter(|p| !p.is_empty()) {
        None => Ok(None),
        Some(p) => helpers::read_data(p).map(Some).map_err(|e| ("data", e)),
    }
}
fn show_and_kit(s: &Session) -> Result<(Option<String>, Value), Fail> {
    let Some(show) = library::current_show(s) else { return Ok((None, json!({}))) };
    let lib = library::load(s, &show, "graphic.create").map_err(|e| ("library", e.to_string()))?;
    Ok((Some(show), lib.style_kit))
}
/// What the decision depends on; a change makes the saved recipe stale.
fn fingerprint(settings: &Value, data_sha: Option<&str>, show: &Option<String>, kit: &Value) -> String {
    let mut basis = json!({"brief":settings["brief"],"mode":settings["mode"],"design":settings["design"],"slots":settings["slots"],
        "data":data_sha,"places":settings["places"],"off_kit":settings["off_kit"],"show":show,"style_kit":kit});
    // Added later: only part of the basis when set, so recipes decided before them stay current.
    for k in ["layout", "basemap", "timed", "shapes"] {
        if !settings[k].is_null() && settings[k] != false {
            basis[k] = settings[k].clone();
        }
    }
    format!("{:x}", Sha256::digest(basis.to_string().as_bytes()))
}

/// `graphic_create_context` (webview, before Decide): the real data the prompt is built from.
pub fn context(s: &Session, p: &Value) -> Result<Value, Fail> {
    let settings = &p["settings"];
    let (show, kit) = show_and_kit(s)?;
    let data = data(settings)?;
    let q = s.active_sequence().ok_or(("missing_input", "Open a sequence".to_string()))?;
    let rate = s.sequence_rate();
    let designs = library::ai_context(s).map(|v| v["designs"].clone()).unwrap_or(json!([]));
    let canvas = [f64::from(q.settings.width), f64::from(q.settings.height)];
    let layouts: Value = helpers::LAYOUTS
        .iter()
        .map(|l| {
            let motion = match *l {
                "corner_card" => kit["motion"].clone(),
                "full_screen" => json!({"in":"fade","out":"fade","in_seconds":kit["motion"]["in_seconds"],"out_seconds":kit["motion"]["out_seconds"]}),
                "half_right" => json!({"in":"slide_left","out":"slide_right","in_seconds":0.6,"out_seconds":0.8}),
                _ => json!({"in":"scale","out":"fade","in_seconds":kit["motion"]["in_seconds"],"out_seconds":kit["motion"]["out_seconds"]}),
            };
            json!({"layout":l,"region":helpers::layout_region(l, canvas[0], canvas[1]),"motion":motion})
        })
        .collect();
    let basemap = settings.get("basemap").filter(|b| !b.is_null()).map(|b| helpers::basemap(b).map_err(|e| ("basemap", e))).transpose()?;
    let map = match (settings["places"].as_array().filter(|a| !a.is_empty()), &basemap) {
        // With a basemap the view is fixed; where each place lands when the map fills the canvas.
        (Some(places), Some((_, bbox, _))) => {
            let aspect = helpers::mercator_aspect(*bbox);
            let pos = helpers::map_positions(&json!({"bbox":bbox,"width":canvas[0],"height":canvas[0] / aspect,"canvas":canvas}), &json!(places)).ok();
            json!({"basemap_bbox":bbox,"aspect":aspect,"positions_full_canvas":pos})
        }
        // The places' own bounding box, padded 20 %, so the AI starts from a view that shows all of them.
        (Some(places), None) => {
            let (lat, lon): (Vec<f64>, Vec<f64>) = places.iter().filter_map(|p| Some((p["lat"].as_f64()?, p["lon"].as_f64()?))).unzip();
            let span = |v: &[f64]| v.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), x| (a.min(*x), b.max(*x)));
            let ((a, b), (c, d)) = (span(&lon), span(&lat));
            let (px, py) = (((b - a) * 0.2).max(0.5), ((d - c) * 0.2).max(0.5));
            json!({"suggested_bbox":[(a - px).max(-180.0), (c - py).max(-85.0), (b + px).min(180.0), (d + py).min(85.0)]})
        }
        (None, _) => Value::Null,
    };
    let shapes = shapes(settings)?;
    let mut out = json!({"fingerprint":fingerprint(settings, data.as_ref().map(|d| d.1.as_str()), &show, &kit),"show":show,"style_kit":kit,
        "approved_designs":designs,"canvas":{"width":q.settings.width,"height":q.settings.height,"fps":rate.as_f64()},
        "motion_commands":crate::podcast_composition::motion_command_specs(),"chart_kinds":helpers::CHART_KINDS,
        "data":data.map(|d| d.0),"places":settings["places"],"map":map,"layout":settings["layout"],"layouts":layouts});
    if let Some(sh) = &shapes {
        out["shapes"] = sh.clone();
        if let Some((_, bbox, _)) = &basemap {
            out["shape_positions_full_canvas"] = shape_positions(sh, *bbox, canvas);
        }
    }
    if timed(settings)? {
        let (at, window) = window(s, settings)?;
        let words = crate::transcript::sequence_words(s);
        out["transcript"] = json!(transcript_lines(&words, window));
        out["timed"] = json!({"when_seconds":at.seconds(),"window":[window.start.seconds(), window.end().seconds()],"max_seconds":MAX_TIMED});
    }
    Ok(out)
}

/// Recipe checks plus chart/map expansion. Returns the final scene, motion and declared slots.
/// `timing` (beats resolved against the transcript, and which part to key) is set exactly when the step is timed.
fn check_recipe(
    recipe: &Value,
    settings: &Value,
    kit: &Value,
    data: Option<&Value>,
    shapes: Option<&Value>,
    timing: Option<(&Timing, usize)>,
) -> Result<Checked, Vec<String>> {
    let mut problems = vec![];
    let allowed = ["version", "scene", "motion", "slots", "out_at", "chart", "map", "layout", "note", "beats", "until"];
    if let Some(k) = recipe.as_object().and_then(|o| o.keys().find(|k| !allowed.contains(&k.as_str()))) {
        problems.push(format!("the recipe has no field `{k}`"));
    }
    if timing.is_none() && (recipe.get("beats").is_some() || recipe.get("until").is_some()) {
        problems.push("beats and until belong to a timed graphic (the step's Timed setting)".into());
    }
    if recipe["version"] != 1 {
        problems.push("the recipe version is 1".into());
    }
    let mut scene = recipe["scene"].clone();
    if !scene["layers"].is_array() {
        return Err(vec!["the recipe needs a scene with layers".into()]);
    }
    let body_font = kit["fonts"]["body"].as_str().unwrap_or("DM Sans");
    let canvas = [scene["width"].as_f64().unwrap_or(1920.0), scene["height"].as_f64().unwrap_or(1080.0)];
    let layout = settings["layout"].as_str().or(recipe["layout"].as_str()).map(str::to_owned);
    let mut extra = vec![];
    match (recipe.get("chart"), data) {
        (Some(c), Some(d)) => extra.extend(helpers::chart_layers(c, d, body_font, canvas[1]).unwrap_or_else(|e| {
            problems.push(format!("chart: {e}"));
            vec![]
        })),
        (Some(_), None) => problems.push("a chart needs a data file (the step's Data setting)".into()),
        _ => {}
    }
    let mut under = vec![];
    match (recipe.get("map"), settings["places"].as_array().filter(|a| !a.is_empty())) {
        (Some(m), Some(_)) => {
            // A pipeline's dark casing is the kit's darkest color, so the kit check passes.
            let mut m = m.clone();
            if m["route"].is_null() || m["route"].is_object() && m["route"]["casing"].is_null() {
                let [r, g, b] = byte(kit_dark(kit));
                m["route"]["casing"] = json!(format!("#{r:02X}{g:02X}{b:02X}"));
            }
            match helpers::map_layers(&m, &settings["places"], body_font, settings.get("basemap").filter(|b| !b.is_null()), canvas, shapes) {
                Ok((bottom, top)) => {
                    under = bottom;
                    extra.extend(top);
                }
                Err(e) => problems.push(format!("map: {e}")),
            }
        }
        (Some(_), None) => problems.push("a map needs places (the step's Places setting)".into()),
        _ => {}
    }
    // The basemap must stay visible: no opaque layer of the recipe may cover most of it.
    if let Some(map) = under.first().and_then(helpers::layer_bounds) {
        for l in scene["layers"].as_array().into_iter().flatten().filter(|l| l["fill"][3].as_f64().is_some_and(|a| a > 0.8)) {
            if let Some(b) = helpers::layer_bounds(l) {
                let overlap = (b[0] + b[2]).min(map[0] + map[2]) - b[0].max(map[0]);
                let overlap = overlap.max(0.0) * ((b[1] + b[3]).min(map[1] + map[3]) - b[1].max(map[1])).max(0.0);
                if overlap > 0.6 * map[2] * map[3] {
                    problems.push(format!("layer {} covers the basemap; leave the map visible (side panels only, or a fill under 80 % opacity)", l["key"]));
                }
            }
        }
    }
    if let Some(l) = &layout
        && !helpers::LAYOUTS.contains(&l.as_str())
    {
        problems.push(format!("layout is one of {}", helpers::LAYOUTS.join(", ")));
    }
    let figures = has_figures(recipe);
    if figures && !layout.as_deref().is_some_and(|l| super::blur_behind::LAYOUTS.contains(&l)) {
        problems.push("big figures take the center_modal or full_screen layout".into());
    }
    if layout.as_deref() == Some("center_modal") || figures && layout.as_deref() == Some("full_screen") {
        under.insert(0, dim_layer(kit, scene["duration"].as_f64().unwrap_or(0.0), canvas));
    }
    if let Some(layers) = scene["layers"].as_array_mut() {
        layers.extend(extra);
        layers.splice(0..0, under);
    }
    if let Some(region) = layout.as_deref().and_then(|l| helpers::layout_region(l, canvas[0], canvas[1])) {
        let out = helpers::outside_region(&scene, region);
        if !out.is_empty() {
            problems.push(format!(
                "a {} graphic stays inside x {:.0}..{:.0}, y {:.0}..{:.0}; outside: {}",
                layout.as_deref().unwrap_or(""),
                region[0],
                region[0] + region[2],
                region[1],
                region[1] + region[3],
                out.join("; ")
            ));
        }
    }
    let mut keys = BTreeSet::new();
    for l in scene["layers"].as_array().into_iter().flatten() {
        if !l["key"].as_str().is_some_and(|k| keys.insert(k.to_owned())) {
            problems.push(format!("layer keys must be unique text: {}", l["key"]));
        }
    }
    let motion: Vec<Value> = recipe["motion"].as_array().cloned().unwrap_or_default();
    if motion.len() > 128 {
        problems.push("at most 128 motion commands".into());
    }
    for m in &motion {
        let id = m["id"].as_str().unwrap_or("");
        if !crate::podcast_composition::is_motion_command(id) {
            problems.push(format!("`{id}` is not an allowed motion command"));
        }
        if m.as_object().is_some_and(|o| o.keys().any(|k| k != "id" && k != "params")) {
            problems.push(format!("motion command `{id}` has only id and params"));
        }
    }
    if settings["off_kit"] != true {
        problems.extend(kit_problems(&scene, &motion, kit));
    }
    let slots: Vec<Slot> = match serde_json::from_value(recipe.get("slots").cloned().unwrap_or(json!([]))) {
        Ok(s) => s,
        Err(e) => {
            problems.push(format!("slots: {e}"));
            vec![]
        }
    };
    if settings["mode"] == "reusable_design" {
        let want: BTreeSet<(String, String)> =
            settings["slots"].as_array().into_iter().flatten().filter_map(|v| Some((v["name"].as_str()?.to_owned(), v["type"].as_str()?.to_owned()))).collect();
        let have: BTreeSet<(String, String)> = slots.iter().map(|s| (s.name.clone(), json!(s.kind).as_str().unwrap_or("").to_owned())).collect();
        if !want.is_empty() && want != have {
            problems.push(format!("the design must declare exactly the slots {:?}; it declares {:?}", want, have));
        }
    } else if !slots.is_empty() {
        problems.push("a one-off graphic has no slots".into());
    }
    let mut out_at = recipe["out_at"].as_f64();
    if settings["mode"] != "reusable_design" {
        // One-offs ease in and out (a key's own hold or easing is kept), and a length change only stretches the
        // hold: out_at, given or derived, is where the exit starts. Easing needs scene version 2; a version 1 scene
        // without parents or holds means the same in version 2 (they differ only there), so it moves up. Else its
        // keys stay linear.
        let layers = scene["layers"].as_array().into_iter().flatten();
        let plain = layers.clone().all(|l| l["parent"].is_null() && l["keys"].as_array().into_iter().flatten().all(|k| k["hold"] != true));
        if scene["version"] == 1 && plain {
            scene["version"] = json!(2);
        }
        let easable = scene["version"] == 2;
        // Timed: establish, the beats' keys (eased below like every one-off key), settle (`timed_keys`).
        if let Some((t, i)) = timing {
            if !easable {
                problems.push("a timed graphic needs a version 2 scene so its beat keys ease".into());
            }
            let region = layout.as_deref().and_then(|l| helpers::layout_region(l, canvas[0], canvas[1]));
            let body = kit["fonts"]["body"].as_str().unwrap_or("DM Sans");
            let style = json!({"region":region,"color":figure_color(settings, kit),"body":body,"heading":kit["fonts"]["heading"].as_str().unwrap_or(body)});
            match timed_keys(&mut scene, recipe, data, t, i, kit, &style) {
                Ok((establish, out, keys)) => {
                    out_at = Some(out);
                    if let Some((layer, at)) = keys.iter().find(|(_, at)| *at < establish - 1e-6 || *at > out + 1e-6) {
                        problems.push(format!(
                            "beat keys sit between the end of the establish ({establish:.2} s) and out_at ({out:.2} s); layer {layer} has one at {at:.2} s"
                        ));
                    }
                }
                Err(e) => problems.push(e),
            }
        }
        for k in scene["layers"].as_array_mut().into_iter().flatten().flat_map(|l| l.get_mut("keys").and_then(Value::as_array_mut).into_iter().flatten()) {
            if easable && k["hold"] != true && k.get("easing").is_none_or(Value::is_null) {
                k["easing"] = ease();
            }
        }
        let (start, end) = hold(&scene);
        let duration = scene["duration"].as_f64().unwrap_or(0.0);
        match out_at {
            _ if timing.is_some() => {}
            Some(o) if !(start < o && o <= end) => problems
                .push(format!("out_at ({o:.2} s) is where the exit starts: after the entrance ends ({start:.2} s), by the time the exit starts ({end:.2} s)")),
            None if end < duration => out_at = Some(end),
            _ => {}
        }
    }
    if problems.is_empty() { Ok(Checked { scene, motion, slots, out_at, layout }) } else { Err(problems) }
}
struct Checked {
    scene: Value,
    motion: Vec<Value>,
    slots: Vec<Slot>,
    out_at: Option<f64>,
    layout: Option<String>,
}
/// `center_modal`: the frame behind the popup, dimmed with the kit's darkest color at 60 %, fading with the kit's
/// in and out times. Blurring the video behind is not possible from inside the graphic (it only sees its own layers).
fn dim_layer(kit: &Value, duration: f64, canvas: [f64; 2]) -> Value {
    let dark = kit_dark(kit);
    let secs = |k: &str, d: f64| kit["motion"][k].as_f64().filter(|s| *s > 0.0).unwrap_or(d).min(duration / 3.0);
    let (fade_in, fade_out) = (secs("in_seconds", 0.5), secs("out_seconds", 0.5));
    json!({"key":"layout/dim","name":"Dim","kind":"rect","rect":canvas,"position":[canvas[0] / 2.0, canvas[1] / 2.0],"fill":[dark[0], dark[1], dark[2], 0.6],
        "keys":[{"path":"transform/opacity","time":0.0,"value":0},{"path":"transform/opacity","time":fade_in,"value":100},
                {"path":"transform/opacity","time":duration - fade_out,"value":100},{"path":"transform/opacity","time":duration,"value":0}]})
}
/// The kit's darkest color (black for an empty kit).
pub(super) fn kit_dark(kit: &Value) -> [f64; 4] {
    kit["colors"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(_, v)| v.as_str().and_then(helpers::rgba))
        .min_by(|a, b| (a[0] + a[1] + a[2]).total_cmp(&(b[0] + b[1] + b[2])))
        .unwrap_or([0.0, 0.0, 0.0, 1.0])
}
// ---- Popups (screen layout spec section 4) ----

/// Smallest size a popup steps down to when the show sets none (`style_kit.layout.popup_min_scale`).
const POPUP_MIN_SCALE: f64 = 0.7;

fn overlaps(a: Rect, b: Rect) -> bool {
    a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3]
}
fn inside(region: Rect, r: Rect) -> bool {
    r[0] >= region[0] - 1.0 && r[1] >= region[1] - 1.0 && r[0] + r[2] <= region[0] + region[2] + 1.0 && r[1] + r[3] <= region[1] + region[3] + 1.0
}

/// Face boxes (sequence pixels) of the cameras on screen over `[a, b)`, from the footage log's face tags (the tags
/// `shot.frame` reads), through each camera clip's motion scale and position at `a`. None without a footage log or
/// when no camera on screen has face analysis.
/// ponytail: the transform at the popup's start; framing keys that move during the popup are not followed.
pub(super) fn face_boxes(s: &Session, log: Option<&Value>, a: Tick, b: Tick) -> Option<Vec<Rect>> {
    let dir = std::path::PathBuf::from(log?["analysis_dir"].as_str()?);
    let q = s.active_sequence()?;
    let (w, h) = (f64::from(q.settings.width), f64::from(q.settings.height));
    let (mut out, mut analysed) = (vec![], false);
    for it in q.video_tracks.iter().flat_map(|t| &t.items).filter(|it| it.enabled && it.start < b && it.end() > a) {
        if s.project.podcast_graphics.contains_key(&it.item) {
            continue;
        }
        let Some(cam) = picture::camera(s, it) else { continue };
        let Ok((tags, _)) = super::cleanup::load_tags(&dir, &cam.stem) else { continue };
        let Some(src) = assembly_render::source_size(&s.project, it.item) else { continue };
        let (sw, sh) = (f64::from(src.0), f64::from(src.1));
        if sw <= 0.0 || sh <= 0.0 {
            continue;
        }
        analysed = true;
        let fit = if it.scale_to_frame { (w / sw).min(h / sh) } else { 1.0 };
        let media = it.source_in + (a.max(it.start) - it.start);
        let (k, pos) = match it.effect("motion") {
            Some(m) => {
                let p = m.vec2_at("position", media);
                (m.f64_at("scale", media) / 100.0 * fit, if m.param("position").is_some() { [p.x, p.y] } else { [w / 2.0, h / 2.0] })
            }
            None => (fit, [w / 2.0, h / 2.0]),
        };
        let (fa, fb) = (picture::file_s(it, &cam, a.max(it.start)), picture::file_s(it, &cam, b.min(it.end())));
        for f in picture::faces(&tags).iter().filter(|f| f.end > fa && f.start < fb) {
            out.push([pos[0] + k * (f.bx.x * sw - sw / 2.0), pos[1] + k * (f.bx.y * sh - sh / 2.0), k * f.bx.w * sw, k * f.bx.h * sh]);
        }
    }
    analysed.then_some(out)
}

/// The popup ladder for one placed scene: it must sit inside the popup area (a center modal: the visible area) clear
/// of the caption box and of `faces` (sequence pixels). First compact it (backing plates fit their text), then step its
/// size down by 10 % to `min_scale` where it stands (anchored at its bottom left), then move it within the area (the
/// nearest free spot, largest size first). Some(changed), or None when nothing fits.
fn fit_popup(scene: &mut Value, z: &Zones, faces: &[Rect], min_scale: f64, modal: bool) -> Option<bool> {
    let fx = z.frame[0] / scene["width"].as_f64().filter(|v| *v > 0.0).unwrap_or(z.frame[0]);
    let fy = z.frame[1] / scene["height"].as_f64().filter(|v| *v > 0.0).unwrap_or(z.frame[1]);
    let canvas = |r: Rect| [r[0] / fx, r[1] / fy, r[2] / fx, r[3] / fy];
    let region = canvas(if modal { z.visible } else { z.popup_area });
    let blocks: Vec<Rect> = std::iter::once(z.caption_box).chain(faces.iter().copied()).map(canvas).collect();
    let fits = |r: Rect| inside(region, r) && !blocks.iter().any(|o| overlaps(*o, r));
    let compacted = helpers::compact(scene);
    let Some(b) = helpers::scene_box(scene) else { return Some(compacted) };
    let mut scales = vec![];
    let mut k = 1.0;
    while k > min_scale + 1e-6 {
        scales.push(k);
        k -= 0.1;
    }
    scales.push(min_scale);
    let at = [b[0], b[1] + b[3]];
    if let Some(k) = scales.iter().copied().find(|k| fits([at[0], at[1] - b[3] * k, b[2] * k, b[3] * k])) {
        helpers::scale_scene(scene, k, at);
        return Some(compacted || k < 1.0);
    }
    for k in scales {
        let (bw, bh) = (b[2] * k, b[3] * k);
        if bw > region[2] || bh > region[3] {
            continue;
        }
        let step = |i: u32, room: f64| f64::from(i) * room / 8.0;
        let mut spots: Vec<[f64; 2]> =
            (0..=8).flat_map(|i| (0..=8).map(move |j| [region[0] + step(i, region[2] - bw), region[1] + step(j, region[3] - bh)])).collect();
        let far = |p: &[f64; 2]| (p[0] - b[0]).powi(2) + (p[1] + bh - at[1]).powi(2);
        spots.sort_by(|p, q| far(p).total_cmp(&far(q)));
        if let Some(p) = spots.into_iter().find(|p| fits([p[0], p[1], bw, bh])) {
            helpers::scale_scene(scene, k, at);
            helpers::move_scene(scene, [p[0] - at[0], p[1] + bh - at[1]]);
            return Some(true);
        }
    }
    None
}

/// The popup area in a scene's canvas pixels.
fn popup_canvas(z: &Zones, scene: &Value) -> Rect {
    let fx = z.frame[0] / scene["width"].as_f64().filter(|v| *v > 0.0).unwrap_or(z.frame[0]);
    let fy = z.frame[1] / scene["height"].as_f64().filter(|v| *v > 0.0).unwrap_or(z.frame[1]);
    [z.popup_area[0] / fx, z.popup_area[1] / fy, z.popup_area[2] / fx, z.popup_area[3] / fy]
}
/// Runs the popup ladder on every placement that is a popup: a `corner_card` or `center_modal` layout, or no layout,
/// on screen for less than half the sequence (longer is furniture) and centred in the popup area (a lower third; a
/// short sidebar or corner logo elsewhere is left alone; `full_screen` replaces the picture). Returns the placements and a templated note for the summary; a popup that fits nowhere is an error.
fn fit_popups(s: &Session, placed: &[(Tick, Value)], layout: Option<&str>, log: Option<&Value>, name: &str) -> Result<(Vec<(Tick, Value)>, String), Fail> {
    let Some(q) = s.active_sequence() else { return Ok((placed.to_vec(), String::new())) };
    let z = zones(s, q);
    let total = q.duration().seconds();
    let min = library::style_kit(s).and_then(|k| k["layout"]["popup_min_scale"].as_f64()).filter(|v| (0.4..=1.0).contains(v)).unwrap_or(POPUP_MIN_SCALE);
    let modal = layout == Some("center_modal");
    let (mut out, mut changed, mut popups, mut unchecked) = (vec![], 0, 0, false);
    for (t, scene) in placed {
        let secs = scene["duration"].as_f64().filter(|v| v.is_finite() && *v > 0.0).unwrap_or(0.0);
        let centre_in = |r: Rect| helpers::scene_box(scene).is_some_and(|b| inside(r, [b[0] + b[2] / 2.0, b[1] + b[3] / 2.0, 0.0, 0.0]));
        let popup = match layout {
            Some("full_screen" | "half_right") => false,
            Some(_) => true,
            None => secs * 2.0 < total && centre_in(popup_canvas(&z, scene)),
        };
        let mut scene = scene.clone();
        if popup {
            popups += 1;
            // A center modal dims the whole frame by design: only the captions and the visible area bind it.
            let faces = if modal { Some(vec![]) } else { face_boxes(s, log, *t, *t + Tick::from_seconds_f64(secs)) };
            unchecked |= faces.is_none();
            let Some(c) = fit_popup(&mut scene, &z, faces.as_deref().unwrap_or_default(), min, modal) else {
                return Err((
                    "popup_fit",
                    format!(
                        "The {name} at {:.1} s does not fit the popup area clear of the captions{} at {:.0} % of its size or larger. Shorten its text, lower the show's popup minimum size, or place it at another moment.",
                        t.seconds(),
                        if modal || faces.is_none() { "" } else { " and faces" },
                        min * 100.0
                    ),
                ));
            };
            changed += usize::from(c);
        }
        out.push((*t, scene));
    }
    let mut note = String::new();
    if changed > 0 {
        note.push_str(&format!(" {changed} of {popups} compacted, made smaller or moved to clear the captions."));
    }
    if popups > 0 && unchecked {
        note.push_str(" Faces not checked: connect a footage log with face analysis.");
    }
    Ok((out, note))
}

/// The `track` setting under a layout. A full-screen graphic must cover the sidebar, so it always takes the track the
/// stacking order gives a visual (above the furniture, under popups); an explicit track is refused.
fn track_for(settings: &Value, layout: Option<&str>) -> Result<Option<u64>, Fail> {
    if layout == Some("full_screen") && settings["track"].is_u64() {
        return Err(("invalid_settings", "A full-screen graphic goes above everything on screen, the sidebar included; leave Track empty".into()));
    }
    Ok(track(settings))
}
/// Colors and fonts outside the show's style kit. An empty kit (new show) checks nothing.
pub(super) fn kit_problems(scene: &Value, motion: &[Value], kit: &Value) -> Vec<String> {
    let mut problems = vec![];
    let fonts: BTreeSet<&str> = kit["fonts"].as_object().into_iter().flatten().filter_map(|(_, v)| v.as_str()).collect();
    let colors: BTreeSet<[u8; 3]> = kit["colors"].as_object().into_iter().flatten().filter_map(|(_, v)| v.as_str().and_then(helpers::rgba)).map(byte).collect();
    let mut check = |what: String, v: &Value| {
        if let Some(c) = rgb(v)
            && !colors.is_empty()
            && !colors.contains(&c)
        {
            problems.push(format!("{what} uses #{:02X}{:02X}{:02X}, not a style kit color", c[0], c[1], c[2]));
        }
    };
    for l in scene["layers"].as_array().into_iter().flatten() {
        let key = l["key"].as_str().unwrap_or("?");
        for f in ["fill", "stroke"] {
            check(format!("layer {key} {f}"), &l[f]);
        }
        for k in l["keys"].as_array().into_iter().flatten().filter(|k| k["path"].as_str().is_some_and(|p| p.contains("Color"))) {
            check(format!("layer {key} {}", k["path"]), &k["value"]);
        }
    }
    for m in motion {
        for (name, v) in m["params"].as_object().into_iter().flatten().filter(|(k, _)| k.to_ascii_lowercase().contains("color")) {
            check(format!("motion {} {name}", m["id"]), v);
        }
    }
    if !fonts.is_empty() {
        for l in scene["layers"].as_array().into_iter().flatten().filter(|l| l["kind"] == "text") {
            let font = l["font"].as_str().unwrap_or("");
            if !fonts.contains(font) {
                problems.push(format!("layer {} uses the font `{font}`, not a style kit font", l["key"].as_str().unwrap_or("?")));
            }
        }
    }
    problems
}
pub(super) fn byte(c: [f64; 4]) -> [u8; 3] {
    [0, 1, 2].map(|i| (c.get(i).copied().unwrap_or(0.0).clamp(0.0, 1.0) * 255.0).round() as u8)
}
fn rgb(v: &Value) -> Option<[u8; 3]> {
    if let Some(h) = v.as_str() {
        return helpers::rgba(h).map(byte);
    }
    let a = v.as_array().filter(|a| a.len() >= 3)?;
    let c: Vec<f64> = a.iter().take(3).filter_map(Value::as_f64).collect();
    // Colors may be 0..1 (scene) or 0..255 (some motion params).
    let scale = if c.iter().any(|x| *x > 1.0) { 255.0 } else { 1.0 };
    match c[..] {
        [r, g, b] => Some(byte([r / scale, g / scale, b / scale, 1.0])),
        _ => None,
    }
}

/// The `graphic.create` adapter: read and check the saved recipe, preview it, propose it. `node` (the step's id)
/// names a one-off graphic.
pub fn plan_create(s: &Session, binding: &Value, log: Option<&Value>, settings: &Value, node: &str) -> Result<Value, Fail> {
    bound(s, binding)?;
    let path = std::path::PathBuf::from(settings["path"].as_str().unwrap_or(""));
    if path.as_os_str().is_empty() {
        return Err((
            "decision_required",
            "Press Decide. The AI designs this graphic once; this step then replays the design and never calls AI itself.".into(),
        ));
    }
    let (show, kit) = show_and_kit(s)?;
    let data = data(settings)?;
    let print = fingerprint(settings, data.as_ref().map(|d| d.1.as_str()), &show, &kit);
    if settings["decided_for"].as_str() != Some(print.as_str()) {
        return Err(("decision_stale", "The brief, data, places or the show's style kit changed since this graphic was designed. Press Decide again.".into()));
    }
    if !path.is_absolute() || !path.is_file() {
        return Err(("decision_required", format!("The saved design is missing: {}. Press Decide again.", path.display())));
    }
    if std::fs::metadata(&path).map_err(|e| ("recipe", e.to_string()))?.len() > MAX_RECIPE {
        return Err(("recipe", "The saved design exceeds 1 MB".into()));
    }
    let bytes = std::fs::read(&path).map_err(|e| ("recipe", format!("{}: {e}", path.display())))?;
    let sha256 = format!("{:x}", Sha256::digest(&bytes));
    let recipe: Value = serde_json::from_slice(&bytes).map_err(|e| ("recipe", format!("The saved design is not JSON: {e}. Press Decide again.")))?;
    let reasons =
        |p: Vec<String>| ("graphic_recipe", format!("The design does not pass the checks. Press Decide again to send these reasons:\n- {}", p.join("\n- ")));
    let shapes = shapes(settings)?;
    let timing = if timed(settings)? {
        let (_, w) = window(s, settings)?;
        let names = names(settings, &recipe, shapes.as_ref(), data.as_ref().map(|d| &d.0));
        let mut t = resolve_beats(&crate::transcript::sequence_words(s), w, s.sequence_rate(), &recipe, &names, in_seconds(&kit)).map_err(reasons)?;
        clamp(s, &mut t, &kit)?;
        Some(t)
    } else {
        None
    };
    let Checked { scene, motion, slots, out_at, layout } =
        check_recipe(&recipe, settings, &kit, data.as_ref().map(|d| &d.0), shapes.as_ref(), timing.as_ref().map(|t| (t, 0))).map_err(reasons)?;
    let reusable = settings["mode"] == "reusable_design";
    let id = settings["design"].as_str().unwrap_or("");
    let note = recipe["note"].as_str().map(|n| n.chars().take(500).collect::<String>());
    let mut design = Design {
        name: id.replace('-', " "),
        status: Status::Draft,
        version: 1,
        slots,
        scene,
        motion,
        out_at,
        provenance: json!({"created_by":"graphic.create","brief":settings["brief"],"recipe_sha256":sha256}),
    };
    if settings["off_kit"] == true {
        // Library save and approve check the kit again; the brief's explicit override travels with the design.
        design.provenance["off_kit"] = json!(true);
    }
    if reusable {
        let show = show.clone().ok_or(("no_show", "A reusable design belongs to a show. Set this project's show first.".to_string()))?;
        if !library::valid_key(id) {
            return Err(("invalid_settings", "Name the design (lowercase letters, digits and dashes)".into()));
        }
        // Stills from a sample placement at the start, slots at their defaults (or their names).
        // Image slots without a default keep the scene's own image for the preview.
        let mut sample_design = design.clone();
        sample_design.slots.retain(|sl| sl.kind != SlotKind::Image || sl.default.is_some());
        let sample: BTreeMap<String, SlotValue> = sample_design
            .slots
            .iter()
            .filter(|sl| sl.default.is_none())
            .map(|sl| {
                let v = match sl.kind {
                    SlotKind::Color => SlotValue::One("#FFFFFF".into()),
                    SlotKind::List => SlotValue::Items((1..=sl.rows.len()).map(|n| format!("{} {n}", sl.name)).collect()),
                    SlotKind::Index => SlotValue::Row(1),
                    _ => SlotValue::One(sl.name.clone()),
                };
                (sl.name.clone(), v)
            })
            .collect();
        let filled = fill(&sample_design, &sample, None, 0.0).map_err(|e| ("graphic_recipe", e))?;
        let commands = json!(place_commands(&[(Tick::ZERO, filled.clone())], &design.motion, &design.name, None, None, &Value::Null));
        let stills = preview(s, &commands, None, Tick::ZERO, filled["duration"].as_f64().unwrap_or(0.0))?;
        design.version = 0;
        return Ok(json!({"kind":"graphic-design","binding":binding,"show":show,"design_id":id,"design":design,"recipe_sha256":sha256,
            "note":note,"stills":stills,"summary":format!("Save the draft design `{id}` in the {show} library ({} slots). You approve it in the library before tools can use it.", design.slots.len())}));
    }
    let scene = fill(&design, &BTreeMap::new(), duration(settings), 0.0).map_err(|e| ("invalid_settings", e))?;
    let at = match &timing {
        Some(t) => t.parts.iter().map(|p| (p.start, p.table.first().cloned().unwrap_or(Value::Null))).collect(),
        None => placements(s, &settings["when"])?,
    };
    let placed: Vec<(Tick, Value)> = match &timing {
        // One placement per part, each keyed on its own; In = the establish, Out = the exit (the whole scene).
        Some(t) => {
            let mut placed = vec![];
            for (i, p) in t.parts.iter().enumerate() {
                let mut scene = if i == 0 {
                    scene.clone()
                } else {
                    let c = check_recipe(&recipe, settings, &kit, data.as_ref().map(|d| &d.0), shapes.as_ref(), Some((t, i))).map_err(reasons)?;
                    let d = Design { scene: c.scene, out_at: c.out_at, ..design.clone() };
                    fill(&d, &BTreeMap::new(), None, 0.0).map_err(|e| ("invalid_settings", e))?
                };
                scene["hold"] = json!([in_seconds(&kit), p.length - out_seconds(&kit)]);
                placed.push((p.start, scene));
            }
            placed
        }
        None => at.iter().map(|(t, _)| (*t, scene.clone())).collect(),
    };
    // Named from data: the design name when the step has one, else the step id ("lower_third" -> "lower third").
    let name = if design.name.trim().is_empty() { node.replace(['-', '_'], " ") } else { design.name.clone() };
    let (placed, fitted) = fit_popups(s, &placed, layout.as_deref(), log, &name)?;
    let scenes: Vec<&Value> = placed.iter().map(|(_, sc)| sc).collect();
    let tag = super::screen_layout::placed_tag(s, &scenes, layout.as_deref(), settings);
    let commands = json!(place_commands(&placed, &design.motion, &name, track_for(settings, layout.as_deref())?, layout.as_deref(), &tag));
    let seconds = scene["duration"].as_f64().unwrap_or(0.0);
    let mut blur = super::blur_behind::setting(settings, layout.as_deref())?;
    let figures = has_figures(&recipe).then(|| figure_color(settings, &kit));
    if figures.is_some() && settings["blur_behind"].is_null() {
        blur = Some(FIGURE_BLUR);
    }
    let first = at.first().map_or(Tick::ZERO, |p| p.0);
    let views: Vec<Value> = at.iter().map(|(t, r)| json!({"at_seconds":t.seconds(),"ref":r})).collect();
    if let Some(t) = &timing {
        // One still per beat (at most 8), a second into it or halfway to the next, so its animation shows.
        let mut offsets = vec![];
        for p in &t.parts {
            let rel: Vec<f64> = p.beats.iter().map(|b| b.0.max(in_seconds(&kit))).collect();
            let into = |(i, a): (usize, &f64)| (a + 1.0).min((a + rel.get(i + 1).unwrap_or(&p.length)) / 2.0).min(p.length);
            offsets.extend(rel.iter().enumerate().map(into).map(|o| (p.start - first).seconds() + o));
        }
        offsets.truncate(8);
        let stills = preview_at(s, &commands, blur, first, &offsets)?;
        let total: f64 = t.parts.iter().map(|p| p.length).sum();
        let beats: usize = t.parts.iter().map(|p| p.beats.len()).sum();
        let mut summary = format!(
            "Place a timed one-off graphic with {beats} beats in {} part{} ({total:.1} s on screen). Each part leaves {READ:.0} s or more after its last beat.",
            t.parts.len(),
            if t.parts.len() == 1 { "" } else { "s" }
        );
        if let Some(note) = &t.clamped {
            summary.push(' ');
            summary.push_str(note);
        }
        summary.push_str(&fitted);
        let rows: Vec<Value> = t
            .parts
            .iter()
            .enumerate()
            .flat_map(|(i, p)| {
                p.table.iter().map(move |r| {
                    json!(r.as_object().map(|o| {
                        let mut o = o.clone();
                        o.insert("part".into(), json!(i + 1));
                        o
                    }))
                })
            })
            .collect();
        let parts: Vec<Value> = t.parts.iter().map(|p| json!({"at_seconds":p.start.seconds(),"seconds":p.length,"beats":p.beats.len()})).collect();
        return Ok(json!({"kind":"graphic-commands","binding":binding,"show":show,"design":Value::Null,"recipe_sha256":sha256,"note":note,
            "duration_seconds":total,"placements":views,"commands":commands,"stills":stills,"blur_behind":blur,"layout":layout,
            "figure_color":figures,"timed":{"beats":rows,"parts":parts,"clamped":t.clamped},"summary":summary}));
    }
    let stills = preview(s, &commands, blur, first, seconds)?;
    Ok(json!({"kind":"graphic-commands","binding":binding,"show":show,"design":Value::Null,"recipe_sha256":sha256,"note":note,
        "duration_seconds":seconds,"placements":views,"commands":commands,"stills":stills,"blur_behind":blur,
        "layout":layout,"summary":format!("Place a one-off graphic {} time{} ({:.1} s).{fitted}", at.len(), if at.len() == 1 { "" } else { "s" }, seconds)}))
}

// ---- Timed graphics (beats) ----

/// The longest a part stays up.
const MAX_TIMED: f64 = 180.0;
/// Seconds of speech after a beat's animation with nothing new drawn that end a part (the next beat re-enters).
const GAP: f64 = 10.0;
/// Read time after a beat lands (`read_seconds` adds more for text).
const READ: f64 = 3.0;
/// The shortest a part stays up.
const MIN_PART: f64 = 5.0;
const MAX_BEATS: usize = 64;
/// The transcript the AI reads and the beats resolve in: this long before and after the `when`.
const WINDOW: (f64, f64) = (10.0, 150.0);
const MAP_ACTIONS: [&str; 7] = ["zoom", "area", "line", "route", "place", "move", "stat"];
const CHART_ACTIONS: [&str; 3] = ["chart_base", "chart_draw", "peak"];
/// Blur behind big figures when the step sets none.
pub const FIGURE_BLUR: f64 = 30.0;

/// Whether a recipe's beats show big figures.
fn has_figures(recipe: &Value) -> bool {
    recipe["beats"].as_array().is_some_and(|b| b.iter().any(|b| b["do"] == "figure"))
}
/// The big figures' red: the step's `figure_color`, else the kit's `emphasis` or `alert` color, else
/// `graphic_helpers::FIGURE_RED`.
fn figure_color(settings: &Value, kit: &Value) -> String {
    let set = |v: &Value| v.as_str().filter(|c| helpers::rgba(c).is_some()).map(str::to_owned);
    set(&settings["figure_color"])
        .or_else(|| set(&kit["colors"]["emphasis"]))
        .or_else(|| set(&kit["colors"]["alert"]))
        .unwrap_or_else(|| helpers::FIGURE_RED.into())
}

/// Beats resolved against the transcript, grouped into parts: each part is one placement of the graphic.
struct Timing {
    parts: Vec<Part>,
    /// Set when another full-screen graphic cut a part short.
    clamped: Option<String>,
}
/// One placement: establish (the kit's in seconds), the beats, read time, then the whole scene leaves.
struct Part {
    start: Tick,
    length: f64,
    /// (seconds from the part start, beat object), in spoken order.
    beats: Vec<(f64, Value)>,
    /// One row per beat for the review: time, timecode, quote, matched words, action.
    table: Vec<Value>,
}

fn timed(settings: &Value) -> Result<bool, Fail> {
    if settings["timed"] != true {
        return Ok(false);
    }
    if settings["when"].as_array().is_none_or(|a| a.len() != 1) {
        return Err(("invalid_settings", "A timed graphic has exactly one When: where the discussion starts".into()));
    }
    if !settings["duration"].is_null() {
        return Err(("invalid_settings", "A timed graphic is as long as its beats need; leave Duration empty".into()));
    }
    if settings["mode"] == "reusable_design" {
        return Err(("invalid_settings", "A timed graphic is a one-off".into()));
    }
    Ok(true)
}
fn out_seconds(kit: &Value) -> f64 {
    kit["motion"]["out_seconds"].as_f64().filter(|s| s.is_finite() && *s > 0.0 && *s < 10.0).unwrap_or(0.5)
}
/// The kit's in seconds: a timed graphic's establish.
fn in_seconds(kit: &Value) -> f64 {
    kit["motion"]["in_seconds"].as_f64().filter(|s| s.is_finite() && *s > 0.0 && *s < 10.0).unwrap_or(0.5)
}

/// The resolved `when` and the transcript window around it (10 s before to 150 s after, inside the sequence).
fn window(s: &Session, settings: &Value) -> Result<(Tick, TimeRange), Fail> {
    let at = placements(s, &settings["when"])?.first().map(|p| p.0).ok_or(("invalid_settings", "Set when the discussion starts".to_string()))?;
    let end = s.active_sequence().map_or(Tick::ZERO, |q| q.duration());
    let a = Tick::from_seconds_f64((at.seconds() - WINDOW.0).max(0.0));
    let b = (at + Tick::from_seconds_f64(WINDOW.1)).min(end).max(a);
    Ok((at, TimeRange::from_bounds(a, b)))
}
fn in_window(words: &[SeqWord], w: TimeRange) -> impl Iterator<Item = &SeqWord> {
    words.iter().filter(move |x| x.start >= w.start && x.end <= w.end())
}
/// About ten words a line, each stamped with the sequence seconds of its first word.
fn transcript_lines(words: &[SeqWord], w: TimeRange) -> Vec<Value> {
    let list: Vec<&SeqWord> = in_window(words, w).collect();
    list.chunks(10)
        .map(|c| {
            let at = c.first().map_or(0.0, |x| (x.start.seconds() * 100.0).round() / 100.0);
            json!({"at":at,"text":c.iter().map(|x| x.text.as_str()).collect::<Vec<_>>().join(" ")})
        })
        .collect()
}
/// Numbers in a text, commas dropped ("2,000,000" -> "2000000", "$5.4." -> "5.4").
fn numbers(text: &str) -> Vec<String> {
    text.split(|c: char| !(c.is_ascii_digit() || c == '.' || c == ','))
        .map(|t| t.replace(',', "").trim_matches('.').to_owned())
        .filter(|t| t.chars().any(|c| c.is_ascii_digit()))
        .collect()
}

/// The `shapes` file: `{source, areas:[{name, points:[[lon,lat]]}], lines:[{name, kind, points}], labels:[{name, lon, lat}]}`.
fn shapes(settings: &Value) -> Result<Option<Value>, Fail> {
    match settings["shapes"].as_str().filter(|p| !p.is_empty()) {
        None => Ok(None),
        Some(p) => read_shapes(p).map(Some).map_err(|e| ("shapes", e)),
    }
}
/// Longest `source` line of a shapes file (who traced the areas and routes, after which maps).
const MAX_SHAPES_SOURCE: usize = 4000;

fn read_shapes(path: &str) -> Result<Value, String> {
    let p = std::path::Path::new(path);
    if !p.is_absolute() {
        return Err("the shapes file path must be absolute".into());
    }
    let meta = std::fs::metadata(p).map_err(|e| format!("cannot read the shapes file: {e}"))?;
    if !meta.is_file() || meta.len() > 4 << 20 {
        return Err("the shapes file must be a file of at most 4 MB".into());
    }
    let v: Value = serde_json::from_slice(&std::fs::read(p).map_err(|e| format!("cannot read the shapes file: {e}"))?)
        .map_err(|e| format!("the shapes file is not JSON: {e}"))?;
    // Provenance, not on-screen text: a full attribution of every traced map fits.
    match v["source"].as_str().map(str::trim) {
        Some(s) if !s.is_empty() && s.len() <= MAX_SHAPES_SOURCE => {}
        Some(s) if !s.is_empty() => return Err(format!("the shapes file's `source` line is {} characters; at most {MAX_SHAPES_SOURCE}", s.len())),
        _ => return Err("the shapes file needs a `source` line (who drew the shapes)".into()),
    }
    let lon_lat = |lon: &Value, lat: &Value| {
        lon.as_f64().is_some_and(|x| (-180.0..=180.0).contains(&x)) && lat.as_f64().is_some_and(|y| (-85.0511..=85.0511).contains(&y))
    };
    for k in ["areas", "lines", "labels"] {
        if v[k].is_null() {
            continue;
        }
        let list = v[k].as_array().filter(|a| a.len() <= 200).ok_or(format!("shapes.{k} is a list of at most 200"))?;
        for (i, item) in list.iter().enumerate() {
            if !item["name"].as_str().is_some_and(|n| !n.trim().is_empty() && n.len() <= 240) {
                return Err(format!("shapes.{k}[{i}] needs a name"));
            }
            let ok = match k {
                "labels" => lon_lat(&item["lon"], &item["lat"]),
                _ => item["points"].as_array().filter(|a| (2..=5000).contains(&a.len())).is_some_and(|a| a.iter().all(|p| lon_lat(&p[0], &p[1]))),
            };
            if !ok {
                return Err(format!("shapes.{k}[{i}] ({}) needs {}", item["name"], if k == "labels" { "lon and lat" } else { "2 to 5000 points [lon, lat]" }));
            }
            if k == "lines" && !matches!(item["kind"].as_str(), Some("pipeline" | "shipping_lane")) {
                return Err(format!("shapes.lines[{i}] ({}) has kind \"pipeline\" or \"shipping_lane\"", item["name"]));
            }
        }
    }
    Ok(v)
}
/// Where the shapes land when the basemap fills the canvas width (as `positions_full_canvas` for places).
fn shape_positions(sh: &Value, bbox: [f64; 4], canvas: [f64; 2]) -> Value {
    let view = json!({"bbox":bbox,"width":canvas[0],"height":canvas[0] / helpers::mercator_aspect(bbox),"canvas":canvas});
    let r1 = |v: &Value| (v.as_f64().unwrap_or(0.0) * 10.0).round() / 10.0;
    let xy = |pts: Vec<Value>| -> Vec<Value> {
        pts.chunks(200)
            .flat_map(|c| helpers::map_positions(&view, &json!(c)).ok().and_then(|p| p["places"].as_array().cloned()).unwrap_or_default())
            .map(|p| json!([r1(&p["x"]), r1(&p["y"])]))
            .collect()
    };
    let points = |item: &Value| item["points"].as_array().into_iter().flatten().map(|p| json!({"name":"","lon":p[0],"lat":p[1]})).collect::<Vec<_>>();
    let list = |k: &str| sh[k].as_array().into_iter().flatten();
    json!({"areas":list("areas").map(|a| json!({"name":a["name"],"points":xy(points(a))})).collect::<Vec<_>>(),
        "lines":list("lines").map(|l| json!({"name":l["name"],"kind":l["kind"],"points":xy(points(l))})).collect::<Vec<_>>(),
        "labels":list("labels").map(|l| json!({"name":l["name"],"at":xy(vec![json!({"name":"","lon":l["lon"],"lat":l["lat"]})]).first()})).collect::<Vec<_>>()})
}

/// What beats may name: the step's places and shapes, the recipe's routes, the data's categories.
#[derive(Default)]
struct Names {
    map: bool,
    chart: bool,
    places: Vec<String>,
    areas: Vec<String>,
    lines: Vec<String>,
    labels: Vec<String>,
    /// A route's `name`, else "<from> to <to>".
    routes: Vec<String>,
    categories: Vec<String>,
}
/// The map's routes as beats name them: a route's `name`, else "<from> to <to>".
fn route_names(recipe: &Value) -> Vec<String> {
    let routes = recipe["map"]["routes"].as_array().into_iter().flatten();
    routes
        .map(|r| r["name"].as_str().map_or_else(|| format!("{} to {}", r["from"].as_str().unwrap_or(""), r["to"].as_str().unwrap_or("")), str::to_owned))
        .collect()
}
fn names(settings: &Value, recipe: &Value, shapes: Option<&Value>, data: Option<&Value>) -> Names {
    let list = |v: Option<&Value>, k: &str, field: &str| -> Vec<String> {
        v.and_then(|v| v[k].as_array()).into_iter().flatten().filter_map(|x| x[field].as_str().map(str::to_owned)).collect()
    };
    Names {
        map: recipe.get("map").is_some(),
        chart: recipe.get("chart").is_some(),
        places: list(Some(settings), "places", "name"),
        areas: list(shapes, "areas", "name"),
        lines: list(shapes, "lines", "name"),
        labels: list(shapes, "labels", "name"),
        routes: route_names(recipe),
        categories: list(data, "values", "label"),
    }
}
/// Why beat `i` (from 0) cannot be drawn, if it cannot. `said`: the numbers spoken in the window.
fn beat_problem(i: usize, b: &Value, n: &Names, said: &BTreeSet<String>) -> Option<String> {
    let has = |l: &[String], v: &Value| v.as_str().is_some_and(|x| l.iter().any(|y| y == x));
    let one_of = |what: &str, l: &[&[String]]| {
        let all: Vec<&str> = l.iter().flat_map(|l| l.iter().map(String::as_str)).collect();
        Some(if all.is_empty() { format!("{what}: the step has none") } else { format!("{what} is one of: {}", all.join(", ")) })
    };
    let act = b["do"].as_str().unwrap_or("");
    if MAP_ACTIONS.contains(&act) && !n.map {
        return Some("draws on the map: add a map block".into());
    }
    if CHART_ACTIONS.contains(&act) && !n.chart {
        return Some("draws on the chart: add a chart block".into());
    }
    match act {
        "zoom" if i > 0 => Some("zoom sets the scene: only the first beat zooms".into()),
        "zoom" => match b["to"].as_array().filter(|a| (1..=8).contains(&a.len())) {
            None => Some("zoom.to lists 1 to 8 place, area or label names".into()),
            Some(to) => to
                .iter()
                .find(|x| !has(&n.places, x) && !has(&n.areas, x) && !has(&n.labels, x))
                .and_then(|_| one_of("zoom.to", &[&n.places, &n.areas, &n.labels])),
        },
        "area" if !has(&n.areas, &b["name"]) => one_of("area.name", &[&n.areas]),
        "line" if !has(&n.lines, &b["name"]) => one_of("line.name", &[&n.lines]),
        "route" if b["i"].as_u64().is_none_or(|i| i as usize >= n.routes.len()) => {
            Some(format!("route.i counts the map's routes from 0 ({} routes)", n.routes.len()))
        }
        "place" if !has(&n.places, &b["name"]) && !has(&n.labels, &b["name"]) => one_of("place.name", &[&n.places, &n.labels]),
        "move" if b["icon"] != "tanker" => Some("move.icon is \"tanker\"".into()),
        "move" if !has(&n.lines, &b["along"]) && !has(&n.routes, &b["along"]) && b["along"].as_u64().is_none_or(|i| i as usize >= n.routes.len()) => {
            one_of("move.along", &[&n.lines, &n.routes])
        }
        "move" if b["seconds"].as_f64().is_none_or(|s| !(0.5..=120.0).contains(&s)) => Some("move.seconds is 0.5 to 120".into()),
        "move" if !b["repeat"].is_null() && b["repeat"].as_u64().is_none_or(|r| !(1..=4).contains(&r)) => Some("move.repeat is 1 to 4".into()),
        "stat" if b["text"].as_str().is_none_or(|t| t.trim().is_empty() || t.chars().count() > 120) => Some("stat.text is 1 to 120 characters".into()),
        "stat" if !has(&n.places, &b["near"]) && !has(&n.labels, &b["near"]) => one_of("stat.near", &[&n.places, &n.labels]),
        "stat" => numbers(b["text"].as_str().unwrap_or(""))
            .into_iter()
            .find(|x| !said.contains(x))
            .map(|x| format!("{x} is not spoken in this part of the transcript; show only numbers that are said")),
        "chart_draw" if !has(&n.categories, &b["to"]) => one_of("chart_draw.to", &[&n.categories]),
        "peak" if !has(&n.categories, &b["category"]) => one_of("peak.category", &[&n.categories]),
        "figure" if b["value"].as_str().is_none_or(|t| numbers(t).is_empty() || t.chars().count() > 24) => {
            Some("figure.value is the figure as said, with its digits, at most 24 characters".into())
        }
        "figure" if !b["label"].is_null() && b["label"].as_str().is_none_or(|t| t.chars().count() > 60) => Some("figure.label is at most 60 characters".into()),
        "figure" => numbers(b["value"].as_str().unwrap_or(""))
            .into_iter()
            .find(|x| !said.contains(x))
            .map(|x| format!("{x} is not spoken in this part of the transcript; show only numbers that are said")),
        a if !MAP_ACTIONS.contains(&a) && !CHART_ACTIONS.contains(&a) => {
            Some(format!("`do` is one of {}, {}, figure", MAP_ACTIONS.join(", "), CHART_ACTIONS.join(", ")))
        }
        _ => None,
    }
}
/// Resolve the recipe's beats inside the transcript window `w` and group them into parts (`parts`). `until` is
/// accepted for older recipes and ignored: the end is computed. Errors are reasons for the AI.
fn resolve_beats(words: &[SeqWord], w: TimeRange, rate: FrameRate, recipe: &Value, names: &Names, establish: f64) -> Result<Timing, Vec<String>> {
    let Some(list) = recipe["beats"].as_array().filter(|a| !a.is_empty() && a.len() <= MAX_BEATS) else {
        return Err(vec![format!("a timed graphic has 1 to {MAX_BEATS} beats")]);
    };
    let said: BTreeSet<String> = in_window(words, w).flat_map(|x| numbers(&x.text)).collect();
    let moment = |v: &Value| -> Result<MomentRef, String> {
        let m: serde_json::Map<String, Value> =
            ["quote", "occurrence", "near_seconds", "edge"].iter().filter_map(|k| v.get(*k).map(|x| ((*k).to_owned(), x.clone()))).collect();
        serde_json::from_value(Value::Object(m)).map_err(|e| format!("not a moment: {e}"))
    };
    let tol = Tolerances::default();
    let (mut problems, mut beats) = (vec![], vec![]);
    let mut prev: Option<(Tick, usize)> = None;
    for (i, b) in list.iter().enumerate() {
        let act = b["do"].as_str().unwrap_or("");
        if let Some(p) = beat_problem(i, b, names, &said) {
            problems.push(format!("beat {} ({act}): {p}", i + 1));
        }
        let hit = moment(b).and_then(|r| moment_ref::resolve(words, w, &r, Edge::Start, rate, tol).map_err(|report| moment_ref::describe_failure(&report)));
        match hit {
            Err(e) => problems.push(format!("beat {}: {e}", i + 1)),
            Ok(hit) => {
                if let Some((t, n)) = prev
                    && hit.at < t
                {
                    problems.push(format!("beat {} is spoken before beat {n}; list the beats in spoken order", i + 1));
                }
                prev = Some((hit.at, i + 1));
                let row = json!({"at_seconds":hit.at.seconds(),"timecode":hit.report["timecode"],"quote":b["quote"],"matched":hit.report["matched"],"do":act});
                beats.push((hit.at, b.clone(), row));
            }
        }
    }
    if !problems.is_empty() {
        return Err(problems);
    }
    Ok(Timing { parts: parts(beats, rate, establish), clamped: None })
}
/// Seconds a beat's text needs to be read after it lands: 3 s, plus 1 s per 6 words of a stat or peak label (at most
/// 3 s more; a peak label is one number).
fn read_seconds(beat: &Value) -> f64 {
    let words = match beat["do"].as_str() {
        Some("stat") => beat["text"].as_str().map_or(0, |t| t.split_whitespace().count()),
        Some("peak") => 1,
        Some("figure") => beat["label"].as_str().map_or(0, |t| t.split_whitespace().count()) + 1,
        _ => 0,
    };
    READ + (words as f64 / 6.0).min(3.0)
}
/// Group beats (sequence time, beat, review row) into parts. A new part starts when more than `GAP` seconds pass after
/// a beat's animation with nothing new drawn. A part starts the kit's in seconds before its first beat (its establish,
/// so the beat lands when it is said; never before the previous part ends) and ends when its last beat has been read
/// (`beat_seconds` + `read_seconds`), at least `MIN_PART` and at most `MAX_TIMED` seconds after its start.
fn parts(beats: Vec<(Tick, Value, Value)>, rate: FrameRate, establish: f64) -> Vec<Part> {
    let mut groups: Vec<Vec<(Tick, Value, Value)>> = vec![];
    for beat in beats {
        let pause = groups.last().and_then(|g| g.last()).is_some_and(|(t, b, _)| (beat.0 - *t).seconds() - helpers::beat_seconds(b) > GAP);
        match groups.last_mut() {
            Some(g) if !pause => g.push(beat),
            _ => groups.push(vec![beat]),
        }
    }
    let mut out = vec![];
    let mut free = Tick::ZERO;
    for g in groups {
        let first = g.first().map_or(Tick::ZERO, |b| b.0);
        let start = rate.snap(Tick::from_seconds_f64((first.seconds() - establish).max(0.0))).max(free);
        let beats: Vec<(f64, Value)> = g.iter().map(|(t, b, _)| ((*t - start).seconds(), b.clone())).collect();
        let end = beats.iter().map(|(t, b)| t.max(establish) + helpers::beat_seconds(b) + read_seconds(b)).fold(MIN_PART, f64::max);
        let length = end.min(MAX_TIMED);
        free = start + Tick::from_seconds_f64(length);
        out.push(Part { start, length, beats, table: g.into_iter().map(|(_, _, row)| row).collect() });
    }
    out
}
/// Another full-screen graphic already on the timeline inside a part: that part ends there and leaves out the beats
/// that would not have a second before the exit (a part left with none is dropped).
fn clamp(s: &Session, t: &mut Timing, kit: &Value) -> Result<(), Fail> {
    let full = |it: &&assembly_project::TrackItem| {
        s.project.podcast_graphics.get(&it.item).map(crate::podcast_scene::metadata).is_some_and(|m| m["source"]["layout"] == "full_screen")
    };
    let items = s.active_sequence().into_iter().flat_map(|q| &q.video_tracks).flat_map(|tr| &tr.items);
    let starts: Vec<Tick> = items.filter(|it| it.enabled).filter(full).map(|it| it.start).collect();
    let (mut notes, mut first) = (vec![], None);
    for p in &mut t.parts {
        let end = p.start + Tick::from_seconds_f64(p.length);
        let Some(next) = starts.iter().copied().filter(|x| *x > p.start && *x < end).min() else { continue };
        first = first.or(Some(next));
        let length = (next - p.start).seconds();
        let kept = p.beats.iter().filter(|b| b.0 + 1.0 <= length - out_seconds(kit)).count();
        let dropped = p.beats.len() - kept;
        let left_out = match (kept, dropped) {
            (0, _) => " and this part is left out".to_string(),
            (_, 0) => String::new(),
            _ => format!(" and its last {dropped} beat(s) are left out"),
        };
        notes.push(format!(
            "Another full-screen graphic starts at {:.1} s, so this one ends there (instead of {:.1} s){left_out}.",
            next.seconds(),
            end.seconds()
        ));
        p.beats.truncate(kept);
        p.table.truncate(kept);
        p.length = length;
    }
    t.parts.retain(|p| !p.beats.is_empty());
    if t.parts.is_empty() {
        return Err((
            "graphic_overlap",
            format!(
                "Another full-screen graphic starts at {:.1} s, before this one's first beat can show. Move one of them.",
                first.unwrap_or(Tick::ZERO).seconds()
            ),
        ));
    }
    t.clamped = (!notes.is_empty()).then(|| notes.join(" "));
    Ok(())
}
/// Key part `i` of a timed graphic as one scene: establish, build, settle (decided 2026-11-05).
/// - The recipe's own entrance is fitted into the kit's in seconds and its exit into the kit's out seconds at the end;
///   the hold stretches between.
/// - The beats key their layers (`helpers::beat_keys`), each at its time or right after the establish if earlier; an
///   earlier part's beats are already drawn (shown from the start), a later part's only widen the zoom.
/// - Every layer's opacity is multiplied by one envelope (0 at the start, full at the establish end and until the exit
///   starts, 0 at the end), so the base arrives together and the whole scene leaves together. Matte sources are left
///   alone (the layers they matte fade).
///
/// Returns (end of the establish, out_at, every key the part's own beats added as (layer, seconds)).
fn timed_keys(
    scene: &mut Value,
    recipe: &Value,
    data: Option<&Value>,
    t: &Timing,
    i: usize,
    kit: &Value,
    figures: &Value,
) -> Result<(f64, f64, Vec<(String, f64)>), String> {
    let canvas = [scene["width"].as_f64().unwrap_or(1920.0), scene["height"].as_f64().unwrap_or(1080.0)];
    let p = t.parts.get(i).ok_or("the graphic has no such part")?;
    let fps = scene["fps"].as_f64().filter(|f| *f > 0.0).unwrap_or(30.0);
    let time = |k: &Value| k["time"].as_f64().or_else(|| k["frame"].as_f64().map(|f| f / fps));
    let (entrance, end) = hold(scene);
    let duration = scene["duration"].as_f64().filter(|d| d.is_finite()).unwrap_or(end);
    let (inn, o) = (in_seconds(kit), out_seconds(kit));
    let out = p.length - o;
    if out < inn + 1.0 {
        return Err(format!("the discussion ({:.1} s on screen) is too short for this graphic's entrance and exit", p.length));
    }
    if let Some(n) = p.beats.iter().position(|b| b.0 > out) {
        return Err(format!("beat {} comes after the exit starts ({out:.2} s); a timed graphic lasts at most {MAX_TIMED} s", n + 1));
    }
    let layers = scene["layers"].as_array_mut().ok_or("the scene has no layers")?;
    for k in layers.iter_mut().flat_map(|l| l.get_mut("keys").and_then(Value::as_array_mut).into_iter().flatten()) {
        let to = match time(k) {
            Some(at) if entrance > 0.0 && at <= entrance + 1e-9 => at * inn / entrance,
            Some(at) if at >= end - 1e-9 => out + (at - end) * o / (duration - end).max(1e-9),
            _ => continue,
        };
        if k.get("frame").is_some() {
            k["frame"] = json!((to * fps).round().max(0.0));
        } else {
            k["time"] = json!(to);
        }
    }
    let keys = |layers: &[Value]| -> Vec<(String, f64, String)> {
        let each = layers.iter().flat_map(|l| l["keys"].as_array().into_iter().flatten().map(move |k| (l["key"].as_str().unwrap_or("?").to_owned(), k)));
        each.map(|(l, k)| (l, time(k).unwrap_or(0.0), k.to_string())).collect()
    };
    if keys(layers).iter().any(|k| k.1 > p.length + 1e-6) {
        return Err(format!("the exit runs past the end: make it the kit's out time ({o:.2} s)"));
    }
    let mut before: BTreeMap<(String, String), usize> = BTreeMap::new();
    for (l, _, k) in keys(layers) {
        *before.entry((l, k)).or_default() += 1;
    }
    // A tanker's `along` may name a route ("<from> to <to>" or its `name`); the helper takes routes by number.
    let routes = route_names(recipe);
    let (earlier, later) = (t.parts.get(..i).unwrap_or_default(), t.parts.get(i + 1..).unwrap_or_default());
    let other = |parts: &[Part]| parts.iter().flat_map(|q| q.beats.iter().map(|(_, b)| (0.0, b.clone()))).collect::<Vec<_>>();
    let (drawn, coming) = (other(earlier), other(later));
    let beats: Vec<(f64, Value)> = drawn
        .iter()
        .cloned()
        .chain(p.beats.iter().map(|(at, b)| (at.max(inn), b.clone())))
        .chain(coming.iter().cloned())
        .map(|(at, mut b)| {
            let line = |n: &str| layers.iter().any(|l| l["key"].as_str() == Some(&format!("map-line/{n}")));
            if let Some(i) = b["along"].as_str().filter(|n| !line(n)).and_then(|n| routes.iter().position(|r| r == n)) {
                b["along"] = json!(i);
            }
            (at, b)
        })
        .collect();
    let view = json!({"canvas":canvas,"fps":fps,"data":data,"drawn":drawn.len(),"later":coming.len(),"figures":figures});
    helpers::beat_keys(layers, &beats, out, &view)?;
    let mut added = vec![];
    for (l, at, k) in keys(layers) {
        match before.get_mut(&(l.clone(), k)) {
            Some(n) if *n > 0 => *n -= 1,
            _ if at > 1e-9 => added.push((l, at)),
            _ => {}
        }
    }
    let mattes: BTreeSet<String> = layers.iter().filter_map(|l| l["matte"]["layer"].as_str().map(str::to_owned)).collect();
    let length = p.length;
    let envelope = |at: f64| {
        (if at < inn {
            at / inn
        } else if at > out {
            (length - at) / o
        } else {
            1.0
        })
        .clamp(0.0, 1.0)
    };
    for l in layers.iter_mut().filter(|l| !l["key"].as_str().is_some_and(|k| mattes.contains(k))) {
        modulate(l, "transform/opacity", vec![100.0], &[0.0, inn, out, length], fps, &ease(), |at, v| v.iter().map(|x| x * envelope(at)).collect())?;
    }
    scene["duration"] = json!(length);
    Ok((inn, out, added))
}

/// Settings schemas (registry). `when` items are a moment reference or `{seconds}`.
pub fn when_schema() -> Value {
    json!({"type":"array","title":"When it appears","maxItems":MAX_PLACEMENTS,"items":{"type":"object","properties":{
        "quote":{"type":"string","title":"Words","minLength":1,"maxLength":500},
        "occurrence":{"type":"integer","title":"Occurrence","minimum":1,"maximum":10000},
        "near_seconds":{"type":"number","title":"Near (seconds)","minimum":0.0,"maximum":86400.0},
        "edge":{"type":"string","title":"Edge","enum":["start","end","before","after"]},
        "seconds":{"type":"number","title":"At (seconds)","minimum":0.0,"maximum":86400.0}}}})
}
fn layout_schema() -> Value {
    json!({"type":"string","title":"Layout (corner card: definitions; full screen: charts and maps; center modal: one number or quote; half right: a lecture board beside the speaker)","enum":helpers::LAYOUTS})
}
fn basemap_schema() -> Value {
    json!({"type":"object","title":"Basemap (real map imagery for a map)","required":["image","bbox","projection"],"properties":{
        "image":{"type":"string","title":"Image (PNG or JPEG)","maxLength":4096,"format":"local-file"},
        "bbox":{"type":"array","title":"Bounds [west, south, east, north]","minItems":4,"maxItems":4,"items":{"type":"number","minimum":-180.0,"maximum":180.0}},
        "projection":{"type":"string","title":"Projection","enum":["web-mercator"]},
        "attribution":{"type":"string","title":"Imagery credit (shown on screen)","minLength":1,"maxLength":500},
        "source":{"type":"string","title":"Imagery source","minLength":1,"maxLength":500}}})
}
pub fn place_schema() -> Value {
    let at = when_schema()["items"].clone();
    json!({"type":"object","additionalProperties":false,"required":["design"],"properties":{
        "design":{"type":"string","title":"Design","minLength":1,"maxLength":64,"x-options-source":"show-designs"},
        "slots":{"type":"array","title":"Slot values","maxItems":32,"items":{"type":"object","required":["name"],"properties":{
            "name":{"type":"string","title":"Slot","maxLength":64},"value":{"type":"string","title":"Value","maxLength":4096},
            "items":{"type":"array","title":"Items (list)","maxItems":64,"items":{"type":"string","maxLength":2000}},
            "row":{"type":"integer","title":"Current row (index, 1 = first)","minimum":1,"maximum":64},
            "timed":{"type":"array","title":"Current row over time (index)","maxItems":MAX_PLACEMENTS,"items":{"type":"object","required":["at","row"],"properties":{
                "at":at,"row":{"type":"integer","title":"Row","minimum":1,"maximum":64}}}}}}},
        "chapters":{"type":"object","title":"Fill from the chapter list","additionalProperties":false,"properties":{
            "list":{"type":"string","title":"List slot (chapter titles)","maxLength":64},
            "index":{"type":"string","title":"Index slot (current chapter)","maxLength":64},
            "each":{"type":"string","title":"One per chapter: text slot for its title","maxLength":64}}},
        "layout":layout_schema(),
        "blur_behind":{"type":"number","title":"Blur the video behind (blurriness; center modal and full screen; 0 = off)","minimum":0.0,"maximum":500.0},
        "allow_draft":{"type":"boolean","title":"Allow a draft design of this show (labelled, needs approval)","default":false},
        "when":when_schema(),
        "duration":{"type":"number","title":"Duration (seconds)","minimum":0.1,"maximum":3600.0},
        "track":{"type":"integer","title":"Video track (1 = V1; empty = first free)","minimum":1,"maximum":64},
        "stays_over_visuals":{"type":"boolean","title":"Stays over full-screen pictures (a logo that must always show)","default":false}}})
}
pub fn create_schema() -> Value {
    json!({"type":"object","additionalProperties":false,"required":["brief"],"properties":{
        "brief":{"type":"string","title":"Brief","minLength":1,"maxLength":4000},
        "mode":{"type":"string","title":"Make","enum":["one_off","reusable_design"],"default":"one_off"},
        "design":{"type":"string","title":"Design name (reusable)","maxLength":64},
        "slots":{"type":"array","title":"Slots (reusable)","maxItems":32,"items":{"type":"object","required":["name","type"],"properties":{
            "name":{"type":"string","title":"Slot","minLength":1,"maxLength":64},"type":{"type":"string","title":"Type","enum":["text","color","image","list","index"]}}}},
        "when":when_schema(),
        "duration":{"type":"number","title":"Duration (seconds)","minimum":0.1,"maximum":3600.0},
        "track":{"type":"integer","title":"Video track (1 = V1; empty = first free)","minimum":1,"maximum":64},
        "data":{"type":"string","title":"Data file (values + source)","maxLength":4096,"format":"local-file"},
        "places":{"type":"array","title":"Places","maxItems":200,"items":{"type":"object","required":["name","lat","lon"],"properties":{
            "name":{"type":"string","title":"Name","minLength":1,"maxLength":240},
            "lat":{"type":"number","title":"Latitude","minimum":-85.0511,"maximum":85.0511},
            "lon":{"type":"number","title":"Longitude","minimum":-180.0,"maximum":180.0}}}},
        "basemap":basemap_schema(),
        "layout":layout_schema(),
        "blur_behind":{"type":"number","title":"Blur the video behind (blurriness; center modal and full screen; 0 = off)","minimum":0.0,"maximum":500.0},
        "off_kit":{"type":"boolean","title":"The brief overrides the style kit","default":false},
        "timed":{"type":"boolean","title":"Timed to what is said (maps and charts build as the point is explained)","default":false},
        "figure_color":{"type":"string","format":"color","title":"Big figures' color (empty = the show's emphasis or alert color, else #E53935)"},
        "shapes":{"type":"string","title":"Shapes file (areas, pipelines, shipping lanes, labels)","maxLength":4096,"format":"local-file"},
        "path":{"type":"string","title":"Saved design","maxLength":4096,"format":"local-file"},
        "decided_for":{"type":"string","title":"Decided for","maxLength":128}}})
}

#[cfg(test)]
mod tests {
    use super::*;
    use assembly_project::{ClipId, ItemId};

    const RATE: FrameRate = FrameRate::FPS_30;
    /// Words 0.3 s long, 0.4 s apart, from each sentence's start.
    fn words(sentences: &[(f64, &str)]) -> Vec<SeqWord> {
        let mut out = vec![];
        for (t0, text) in sentences {
            for (i, w) in text.split_whitespace().enumerate() {
                let a = t0 + 0.4 * i as f64;
                out.push(SeqWord {
                    text: w.into(),
                    start: Tick::from_seconds_f64(a),
                    end: Tick::from_seconds_f64(a + 0.3),
                    clip: ClipId(1),
                    item: ItemId(1),
                    index: out.len(),
                    track: 0,
                    speaker: None,
                    confidence: 1.0,
                });
            }
        }
        out
    }
    fn talk() -> Vec<SeqWord> {
        words(&[
            (5.0, "so the Permian basin in west Texas is where the oil comes from"),
            (15.0, "Midland sits right in the middle of it"),
            (25.0, "then pipelines carry the crude down to Houston on the coast"),
            (35.0, "about 5.4 million barrels a day move that way"),
            (50.0, "and that is why the Permian matters so much"),
        ])
    }
    fn names() -> Names {
        Names {
            map: true,
            places: vec!["Midland".into(), "Houston".into()],
            areas: vec!["Permian Basin".into()],
            lines: vec!["Permian Highway".into()],
            routes: vec!["Midland to Houston".into()],
            ..Default::default()
        }
    }
    fn all() -> TimeRange {
        TimeRange::from_bounds(Tick::ZERO, Tick::from_seconds_f64(90.0))
    }
    fn go(beats: Value) -> Result<Timing, Vec<String>> {
        resolve_beats(&talk(), all(), RATE, &json!({"beats":beats}), &names(), 0.5)
    }
    const ZOOM: &str = "the Permian basin in west Texas";

    #[test]
    fn beats_resolve_in_spoken_order_and_the_end_is_the_last_beat_plus_read_time() {
        let t = go(json!([{"quote":ZOOM,"do":"zoom","to":["Permian Basin","Houston"]},
            {"quote":"Midland sits right","do":"place","name":"Midland"},
            {"quote":"pipelines carry the crude","do":"line","name":"Permian Highway"},
            {"quote":"carry the crude down to Houston","do":"move","icon":"tanker","along":"Midland to Houston","seconds":4,"repeat":2},
            {"quote":"about 5.4 million barrels","do":"stat","text":"5.4 million barrels a day","near":"Houston"}]))
        .unwrap();
        assert_eq!(t.parts.len(), 1, "no pause of more than 10 s with nothing drawn");
        let p = &t.parts[0];
        let rows: Vec<&str> = p.table.iter().map(|r| r["do"].as_str().unwrap()).collect();
        assert_eq!(rows, ["zoom", "place", "line", "move", "stat"]);
        // First beat: the gap before "the" (5.4 s), two frames of handle (5.333 s); the part starts the establish
        // (0.5 s) before it, so the beat lands when it is said.
        assert!((p.start.seconds() - (5.4 - 2.0 / 30.0 - 0.5)).abs() < 1e-6, "{}", p.start.seconds());
        assert!((p.beats[0].0 - 0.5).abs() < 1e-6);
        assert!((p.beats[1].0 - (15.0 - 2.0 / 30.0 - p.start.seconds())).abs() < 1e-6);
        // The end: the stat lands (35 s less the handle), fades in 0.6 s, then 3 s plus 5 words / 6 to read it.
        let stat = 35.0 - 2.0 / 30.0 - p.start.seconds();
        assert!((p.length - (stat + 0.6 + 3.0 + 5.0 / 6.0)).abs() < 1e-6, "{}", p.length);
        assert_eq!(p.table[1]["matched"], "Midland sits right");
        // `until` from older recipes is accepted and ignored, even when it no longer resolves.
        let old = json!({"beats":[{"quote":"Midland sits right","do":"place","name":"Midland"}],"until":{"quote":"not said at all"}});
        assert!(resolve_beats(&talk(), all(), RATE, &old, &names(), 0.5).is_ok());
    }

    #[test]
    fn text_extends_the_read_time_up_to_three_seconds() {
        let stat = |words: usize| json!({"do":"stat","text":vec!["w"; words].join(" ")});
        assert_eq!(read_seconds(&json!({"do":"line"})), 3.0);
        assert_eq!(read_seconds(&stat(6)), 4.0);
        assert_eq!(read_seconds(&stat(12)), 5.0);
        assert_eq!(read_seconds(&stat(40)), 6.0);
        assert!((read_seconds(&json!({"do":"peak"})) - (3.0 + 1.0 / 6.0)).abs() < 1e-9);
    }

    #[test]
    fn a_long_pause_splits_the_graphic_into_parts_of_at_least_five_seconds() {
        // The place at 15 s, then 20 s of talk with nothing drawn, then the stat at 35 s: two parts.
        let t = go(json!([{"quote":"Midland sits right","do":"place","name":"Midland"},
            {"quote":"about 5.4 million barrels","do":"stat","text":"5.4 million barrels a day","near":"Houston"}]))
        .unwrap();
        assert_eq!(t.parts.len(), 2);
        let (a, b) = (&t.parts[0], &t.parts[1]);
        // Each part: establish 0.5 s, its beat, read time; both shorter than 5 s, so both stay up 5 s.
        assert_eq!((a.length, b.length), (MIN_PART, MIN_PART));
        assert!((a.start.seconds() - (15.0 - 2.0 / 30.0 - 0.5)).abs() < 1e-6);
        assert!((b.start.seconds() - (35.0 - 2.0 / 30.0 - 0.5)).abs() < 1e-6);
        assert_eq!((a.beats.len(), b.beats.len(), a.table.len(), b.table.len()), (1, 1, 1, 1));
        // 10 s or less with nothing new stays one part.
        let one = go(json!([{"quote":ZOOM,"do":"zoom","to":["Houston"]},{"quote":"Midland sits right","do":"place","name":"Midland"}])).unwrap();
        assert_eq!(one.parts.len(), 1);
    }

    #[test]
    fn beat_problems_are_reasons_the_ai_can_act_on() {
        let reasons = |beats: Value| go(beats.clone()).err().unwrap_or_else(|| panic!("accepted: {beats}")).join("\n");
        let zoom = json!({"quote":ZOOM,"do":"zoom","to":["Houston"]});
        // Missing and ambiguous quotes.
        let r = reasons(json!([zoom, {"quote":"Dallas is big","do":"place","name":"Houston"}]));
        assert!(r.contains("beat 2: \"Dallas is big\" (start): not spoken in range"), "{r}");
        let r = reasons(json!([{"quote":"the Permian","do":"place","name":"Houston"}]));
        assert!(r.contains("ambiguous: spoken 2 times in range; add occurrence or near_seconds"), "{r}");
        assert!(go(json!([{"quote":"the Permian","occurrence":1,"do":"place","name":"Houston"}])).is_ok());
        // Spoken order, zoom first only.
        let r = reasons(json!([{"quote":"Midland sits right","do":"place","name":"Midland"}, {"quote":"is where the oil","do":"area","name":"Permian Basin"}]));
        assert!(r.contains("beat 2 is spoken before beat 1"), "{r}");
        let r = reasons(json!([{"quote":"Midland sits right","do":"place","name":"Midland"}, zoom]));
        assert!(r.contains("beat 2 (zoom): zoom sets the scene: only the first beat zooms"), "{r}");
        // Names come from the step's data.
        let r = reasons(json!([{"quote":"Midland sits right","do":"place","name":"Odessa"}]));
        assert!(r.contains("place.name is one of: Midland, Houston"), "{r}");
        let r = reasons(json!([{"quote":"Midland sits right","do":"peak","category":"2024"}]));
        assert!(r.contains("add a chart block"), "{r}");
        // A stat shows only numbers that are said.
        let r = reasons(json!([{"quote":"about 5.4 million barrels","do":"stat","text":"6 million barrels","near":"Houston"}]));
        assert!(r.contains("6 is not spoken"), "{r}");
        assert!(reasons(json!([])).contains("1 to 64 beats"));
    }

    #[test]
    fn numbers_drop_commas_and_edge_dots() {
        assert_eq!(numbers("$5.4 million, 2,000,000 barrels in 2024."), ["5.4", "2000000", "2024"]);
        assert!(numbers("no digits").is_empty());
    }

    #[test]
    fn the_scene_arrives_together_and_leaves_together() {
        let fade = |a: f64, b: f64, c: f64, d: f64| {
            json!([{"path":"transform/opacity","time":a,"value":0},{"path":"transform/opacity","time":b,"value":100},
                {"path":"transform/opacity","time":c,"value":100},{"path":"transform/opacity","time":d,"value":0}])
        };
        // The recipe's title enters over 1 s and leaves over 0.5 s; the background has no keys.
        let mut scene = json!({"version":2,"fps":30,"duration":6,"layers":[{"key":"title","keys":fade(0.0, 1.0, 5.5, 6.0)},{"key":"bg"}]});
        // No beats here (the real keys are tested in graph_graphics); only establish and exit.
        let part = |length: f64, beats: Vec<(f64, Value)>| Timing { parts: vec![Part { start: Tick::ZERO, length, beats, table: vec![] }], clamped: None };
        let kit = json!({"motion":{"in_seconds":0.5,"out_seconds":0.5}});
        let (establish, out, added) = timed_keys(&mut scene, &json!({}), None, &part(40.0, vec![]), 0, &kit, &Value::Null).unwrap();
        assert_eq!((establish, out), (0.5, 39.5));
        assert!(added.is_empty(), "no beats, no keys");
        assert_eq!(scene["duration"], 40.0);
        // Every layer: in over the kit's in seconds, out over its out seconds, nothing between.
        for l in scene["layers"].as_array().unwrap() {
            let keys: Vec<(f64, f64)> = l["keys"].as_array().unwrap().iter().map(|k| (k["time"].as_f64().unwrap(), k["value"].as_f64().unwrap())).collect();
            assert_eq!(keys, [(0.0, 0.0), (0.5, 100.0), (39.5, 100.0), (40.0, 0.0)], "{}", l["key"]);
        }
        // A beat after the exit, or a part shorter than the establish and exit, is refused.
        let late = part(40.0, vec![(39.8, json!({}))]);
        assert!(timed_keys(&mut scene.clone(), &json!({}), None, &late, 0, &kit, &Value::Null).unwrap_err().contains("after the exit starts"));
        assert!(timed_keys(&mut scene, &json!({}), None, &part(1.5, vec![]), 0, &kit, &Value::Null).unwrap_err().contains("too short"));
        // A beat spoken during the establish waits for it to finish.
        let mut scene = json!({"version":2,"fps":30,"duration":6,"layers":[{"key":"map-area/Basin","kind":"rect","rect":[10,10],"position":[5,5]}]});
        let early = part(10.0, vec![(0.1, json!({"do":"area","name":"Basin"}))]);
        let (_, _, added) = timed_keys(&mut scene, &json!({}), None, &early, 0, &kit, &Value::Null).unwrap();
        assert_eq!(added.iter().map(|a| a.1).collect::<Vec<_>>(), [0.5, 1.1]);
    }

    #[test]
    fn a_non_timed_fingerprint_is_unchanged() {
        let settings = json!({"brief":"b","mode":"one_off","when":[{"seconds":1}],"layout":"full_screen","timed":false});
        let kit = json!({"colors":{"a":"#FFFFFF"}});
        // The basis exactly as before timed and shapes existed.
        let old = json!({"brief":"b","mode":"one_off","design":null,"slots":null,"data":null,"places":null,"off_kit":null,"show":"northwind",
            "style_kit":kit,"layout":"full_screen"});
        let want = format!("{:x}", Sha256::digest(old.to_string().as_bytes()));
        assert_eq!(fingerprint(&settings, None, &Some("northwind".into()), &kit), want);
        let mut timed = settings.clone();
        timed["timed"] = json!(true);
        assert_ne!(fingerprint(&timed, None, &Some("northwind".into()), &kit), want);
    }

    /// A shapes file's `source` is provenance, so a long attribution (several traced maps) is read; past the limit the
    /// error says the length instead of claiming the line is missing.
    #[test]
    fn a_long_shapes_source_line_is_read_and_the_limit_is_named() {
        let dir = std::env::temp_dir().join(format!("appa-shapes-source-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = |source: Value| {
            let p = dir.join("shapes.json");
            std::fs::write(&p, json!({"source":source,"labels":[{"name":"Iran","lon":55.5,"lat":27.35}]}).to_string()).unwrap();
            read_shapes(p.to_str().unwrap())
        };
        assert!(file(json!("x".repeat(541))).is_ok(), "the ep12 attribution is 541 characters");
        assert!(file(json!("x".repeat(MAX_SHAPES_SOURCE + 1))).unwrap_err().contains("characters; at most"));
        assert!(file(json!(" ")).unwrap_err().contains("needs a `source` line"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
