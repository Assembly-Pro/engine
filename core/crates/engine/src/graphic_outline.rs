//! Layer outlines of motion graphics, for LARP mode's layer-by-layer build (product decision, 2026-12-10: "I want to see it
//! drop the graphic layer, add the shapes individually, and play the needle so I can see how each graphic layer
//! gets played").
//!
//! Every graphic the editor makes today is a native composition ([`PodcastGraphic`]): `graphics.newText` /
//! `newRectangle` / `upgradeCaption` (via `podcast_graphic_convert`), Chat's graphics, and captured HTML pages
//! (`podcast.graphic.replay` / page layouts place the capture's `spec.json` as one). Their layers live in the
//! composition, not in the clip's effects. [`of_graphic`] lists the root composition's visible layers bottom to top
//! (kind, in / out, keyframe times, text) and [`partial`] makes a transient copy of the graphic that draws only the
//! bottom `keep` of them, so the Program monitor can show a graphic as it is being built, through the same native
//! renderer as always.
//!
//! [`of_capture_dir`] reads a capture folder's `spec.json` (`appa-comp-spec-1`), else its `capture.json`
//! (`appa-capture-1`), for a captured page placed some other way (a baked video file with `capture.dir`).
//!
//! Everything here is cosmetic and untrusted: files over [`MAX_FILE_BYTES`], compositions over the same size and
//! anything that fails to parse give an error (the caller falls back to a single render sweep); at most
//! [`MAX_LAYERS`] layers come back (more are merged into runs). Parsed outlines are cached by content.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use assembly_motion_engine as ec;
use assembly_project::PodcastGraphic;
use serde_json::Value;

use crate::Result;
pub use crate::code_source::RevealKind;
use crate::commands::bad;

const CMD: &str = "graphic.outline";
/// Most layers an outline has (more visible layers are merged into runs of neighbours).
pub const MAX_LAYERS: usize = 400;
/// Largest file or composition read.
pub const MAX_FILE_BYTES: u64 = 20 * 1024 * 1024;
/// Most keyframe times kept per layer (sampled evenly when there are more).
const MAX_KEYS: usize = 48;
/// Most outlines cached.
const CACHE: usize = 64;
/// Most capture frames / items per frame looked at.
const MAX_FRAMES: usize = 20_000;
const MAX_ITEMS: usize = 5_000;
/// Deepest property tree / spec object walked.
const MAX_DEPTH: usize = 48;

/// What a layer is built as.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LayerKind {
    Text,
    Shape,
    Image,
    Background,
    Group,
}

impl LayerKind {
    pub fn as_str(self) -> &'static str {
        match self {
            LayerKind::Text => "text",
            LayerKind::Shape => "shape",
            LayerKind::Image => "image",
            LayerKind::Background => "background",
            LayerKind::Group => "group",
        }
    }
}

/// One layer (or a run of neighbouring layers in a very big graphic), in graphic time (seconds from the graphic's
/// start, which is the clip's source time).
#[derive(Clone, Debug, PartialEq)]
pub struct OutlineLayer {
    pub name: String,
    pub kind: LayerKind,
    pub t_in: f64,
    pub t_out: f64,
    /// Keyframe times, sorted, at most 48.
    pub keys: Vec<f64>,
    /// A text layer's text (first 200 characters).
    pub text: String,
    /// Visible layers from the bottom up to and including this one: [`partial`] with `keep = upto` draws exactly
    /// the layers of the outline up to here.
    pub upto: usize,
    /// A capture.json layer's box on the page over its whole life (x0, y0, x1, y1, capture pixels): what a masked
    /// reveal of the baked frames shows for it. None for other sources.
    pub rect: Option<[f64; 4]>,
    /// Its animated properties (with keyframes; a run: all of its layers'): what [`Built::props`] counts.
    pub props: usize,
    /// How it looks at rest (native compositions only; runs and other sources: unknown): what LARP mode's slow show
    /// crafts step by step ([`Craft`]).
    pub look: LayerLook,
}

/// A native composition layer's look at rest (product decision, 2026-12-11: "drag the text onto screen, adjust it, change the
/// colour, add the keyframes or the transition or the FX"): where it comes to rest, its scale, its fill colour, its
/// effects and its animated properties' names. Unknown values are None / empty (LARP mode then skips that step).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LayerLook {
    /// Its position at rest (the static value, or its last keyframe's), composition pixels.
    pub rest: Option<[f64; 2]>,
    /// Its scale at rest, percent, when it isn't 100 %.
    pub scale: Option<[f64; 2]>,
    /// Its fill colour (RGBA 0..1: a text layer's fill, else its first shape fill) when it isn't the default white.
    pub fill: Option<[f64; 4]>,
    /// Its effects' names, at most [`MAX_LOOK_NAMES`].
    pub fx: Vec<String>,
    /// Its animated properties' names in property order (as [`Built::props`] counts them), at most [`MAX_LOOK_NAMES`].
    pub keyed: Vec<String>,
}

/// Most effect / animated property names a [`LayerLook`] keeps.
pub const MAX_LOOK_NAMES: usize = 8;

/// Steps of each [`Craft`] change (0 = not started, this = done).
pub const CRAFT_STEPS: u8 = 8;

/// Where LARP mode drops a layer on the canvas before dragging it to `rest` (composition pixels, canvas `size`):
/// halfway toward the centre and off to one side, always inside the canvas and a visible drag away from `rest`.
pub fn drop_point(rest: [f64; 2], size: (f64, f64)) -> [f64; 2] {
    let sane = |x: f64, d: f64| if x.is_finite() && x >= 1.0 { x.min(1.0e6) } else { d };
    let (w, h) = (sane(size.0, 1920.0), sane(size.1, 1080.0));
    let rx = if rest[0].is_finite() { rest[0].clamp(-w, 2.0 * w) } else { w / 2.0 };
    let ry = if rest[1].is_finite() { rest[1].clamp(-h, 2.0 * h) } else { h / 2.0 };
    let side = if rx > 0.42 * w { -1.0 } else { 1.0 };
    let x = (rx + (w / 2.0 - rx) * 0.45 + side * 0.18 * w).clamp(0.12 * w, 0.88 * w);
    let y = (ry + (h / 2.0 - ry) * 0.45 + 0.14 * h).clamp(0.15 * h, 0.85 * h);
    [x, y]
}

/// A graphic's layers, bottom to top.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Outline {
    pub layers: Vec<OutlineLayer>,
    /// The graphic's length and canvas size.
    pub duration: f64,
    pub size: (f64, f64),
}

type Cache = Mutex<HashMap<u64, Arc<Outline>>>;

fn cache() -> &'static Cache {
    static C: std::sync::OnceLock<Cache> = std::sync::OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cached(key: u64, make: impl FnOnce() -> Result<Outline>) -> Result<Arc<Outline>> {
    if let Some(o) = cache().lock().unwrap_or_else(PoisonError::into_inner).get(&key) {
        return Ok(o.clone());
    }
    let o = Arc::new(make()?);
    let mut c = cache().lock().unwrap_or_else(PoisonError::into_inner);
    if c.len() >= CACHE {
        c.clear();
    }
    c.insert(key, o.clone());
    Ok(o)
}

fn fin(x: f64) -> f64 {
    if x.is_finite() { x } else { 0.0 }
}

fn short(s: &str) -> String {
    s.chars().take(200).collect()
}

/// A layer named like a background (word match, any case).
fn named_bg(name: &str) -> bool {
    name.to_lowercase().split(|c: char| !c.is_alphanumeric()).any(|w| matches!(w, "background" | "backdrop" | "bg" | "fill" | "plate"))
}

/// Whether `(w, h)` covers most of the canvas.
fn covers(w: f64, h: f64, size: (f64, f64)) -> bool {
    w.is_finite() && h.is_finite() && size.0 > 0.0 && size.1 > 0.0 && w.abs() >= 0.8 * size.0 && h.abs() >= 0.8 * size.1
}

/// Sorted, de-duplicated (1 ms), at most [`MAX_KEYS`] (even sample).
fn tidy_keys(mut keys: Vec<f64>) -> Vec<f64> {
    keys.retain(|k| k.is_finite());
    keys.sort_by(f64::total_cmp);
    keys.dedup_by(|a, b| (*a - *b).abs() < 1e-3);
    if keys.len() > MAX_KEYS {
        let n = keys.len();
        keys = (0..MAX_KEYS).filter_map(|i| keys.get(i * (n - 1) / (MAX_KEYS - 1)).copied()).collect();
    }
    keys
}

/// At most [`MAX_LAYERS`] entries: neighbouring layers merged into runs (named after the first, "+n").
fn merge(layers: Vec<OutlineLayer>) -> Vec<OutlineLayer> {
    if layers.len() <= MAX_LAYERS {
        return layers;
    }
    let per = layers.len().div_ceil(MAX_LAYERS);
    layers
        .chunks(per)
        .filter_map(|run| {
            let first = run.first()?;
            let last = run.last()?;
            let mut keys: Vec<f64> = run.iter().flat_map(|l| l.keys.iter().copied()).collect();
            keys = tidy_keys(std::mem::take(&mut keys));
            Some(OutlineLayer {
                name: if run.len() > 1 { format!("{} +{}", first.name, run.len() - 1) } else { first.name.clone() },
                kind: first.kind,
                t_in: run.iter().map(|l| l.t_in).fold(f64::INFINITY, f64::min),
                t_out: run.iter().map(|l| l.t_out).fold(f64::NEG_INFINITY, f64::max),
                keys,
                text: first.text.clone(),
                upto: last.upto,
                rect: run.iter().filter_map(|l| l.rect).reduce(union),
                props: run.iter().fold(0usize, |n, l| n.saturating_add(l.props)),
                look: if run.len() == 1 { first.look.clone() } else { LayerLook::default() },
            })
        })
        .collect()
}

// ---- native compositions ------------------------------------------------------------------------------------

/// Whether a composition layer draws anything (the eye is on, not a guide / null / camera / light). The same test
/// decides what [`partial`] counts.
fn visible(l: &ec::project::Layer) -> bool {
    use ec::project::LayerSource as S;
    l.switches.video && !l.switches.guide && !matches!(l.source, S::Null | S::Camera | S::Light { .. })
}

fn content_key(g: &PodcastGraphic) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    "graphic".hash(&mut h);
    g.comp.hash(&mut h);
    g.project.hash(&mut h);
    h.finish()
}

fn decode(g: &PodcastGraphic) -> Result<ec::project::Project> {
    if g.project.len() as u64 > MAX_FILE_BYTES {
        return Err(bad(CMD, "graphic is too large to outline"));
    }
    crate::podcast_composition::decode(&g.project, g.comp)
}

/// Keyframe times (layer time) of every property under `g`.
fn prop_keys(g: &ec::project::PropGroup, depth: usize, out: &mut Vec<ec::time::Tick>) {
    if depth > MAX_DEPTH {
        return;
    }
    for c in &g.children {
        match c {
            ec::project::Node::Prop(p) => out.extend(p.keys.iter().take(10_000).map(|k| k.time)),
            ec::project::Node::Group(sub) => prop_keys(sub, depth + 1, out),
        }
    }
}

fn layer_kind(p: &ec::project::Project, l: &ec::project::Layer, size: (f64, f64)) -> LayerKind {
    use ec::project::LayerSource as S;
    let item_size = |id: ec::project::ItemId| match p.item(id).map(|i| &i.kind) {
        Some(ec::project::ItemKind::Solid(s)) => Some((f64::from(s.width), f64::from(s.height))),
        Some(ec::project::ItemKind::Footage(f)) => Some((f64::from(f.width), f64::from(f.height))),
        _ => None,
    };
    match &l.source {
        S::Text => LayerKind::Text,
        S::Shape => {
            if named_bg(&l.name) {
                LayerKind::Background
            } else {
                LayerKind::Shape
            }
        }
        S::Solid { item } => {
            if named_bg(&l.name) || item_size(*item).is_some_and(|(w, h)| covers(w, h, size)) {
                LayerKind::Background
            } else {
                LayerKind::Shape
            }
        }
        S::Footage { item } => {
            if named_bg(&l.name) && item_size(*item).is_some_and(|(w, h)| covers(w, h, size)) {
                LayerKind::Background
            } else {
                LayerKind::Image
            }
        }
        S::Comp { .. } => LayerKind::Group,
        _ if l.switches.adjustment => LayerKind::Group,
        _ => LayerKind::Image,
    }
}

fn outline_comp(p: &ec::project::Project, root: u64) -> Result<Outline> {
    let c = p.comp(ec::project::ItemId(root)).ok_or_else(|| bad(CMD, "missing composition"))?;
    let size = (f64::from(c.width), f64::from(c.height));
    let duration = fin(c.duration.seconds()).max(0.0);
    let mut layers = Vec::new();
    // layer #1 is the top: bottom to top is the list reversed
    for (n, l) in c.layers.iter().rev().filter(|l| visible(l)).enumerate() {
        let upto = n + 1;
        let mut ticks = Vec::new();
        prop_keys(&l.props, 0, &mut ticks);
        let mut props = 0usize;
        l.props.walk("", &mut |_, p| props += usize::from(!p.keys.is_empty()));
        let keys = tidy_keys(ticks.into_iter().map(|t| fin(l.comp_time(t).seconds())).collect());
        let text = match l.props.prop("text/sourceText").map(|p| &p.value) {
            Some(ec::keyframe::Value::Text(d)) => short(&d.text),
            Some(ec::keyframe::Value::Str(s)) => short(s),
            _ => String::new(),
        };
        let (a, b) = (fin(l.in_point.seconds()).clamp(0.0, duration), fin(l.out_point.seconds()).clamp(0.0, duration));
        let look = look_of(l);
        layers.push(OutlineLayer {
            name: short(&l.name),
            kind: layer_kind(p, l, size),
            t_in: a.min(b),
            t_out: b.max(a),
            keys,
            text,
            upto,
            rect: None,
            props,
            look,
        });
    }
    Ok(Outline { layers: merge(layers), duration, size })
}

/// A property's value at rest: its last keyframe's, else its static value.
fn at_rest(p: &ec::project::Property) -> &ec::keyframe::Value {
    p.keys.last().map_or(&p.value, |k| &k.value)
}

/// The x / y of a point value.
fn xy(v: &ec::keyframe::Value) -> Option<[f64; 2]> {
    match v {
        ec::keyframe::Value::Vec2([x, y]) | ec::keyframe::Value::Vec3([x, y, _]) if x.is_finite() && y.is_finite() => Some([*x, *y]),
        _ => None,
    }
}

/// Whether an RGBA colour is (nearly) the default white.
fn white(c: [f64; 4]) -> bool {
    c.iter().take(3).all(|v| (v - 1.0).abs() < 0.02)
}

/// The match paths of a layer's shape fill colours (`contents/…/fill/color`, not inside its effects), at most 64.
fn fill_paths(props: &ec::project::PropGroup) -> Vec<String> {
    let mut out = Vec::new();
    props.walk("", &mut |_, q| {
        if q.match_id == "color" && out.len() < 64 {
            let path = props.match_path_of(q.uid).unwrap_or_default();
            let segs: Vec<&str> = path.split('/').collect();
            let parent = segs.len().checked_sub(2).and_then(|i| segs.get(i)).copied().unwrap_or("");
            if parent.starts_with("fill") && !path.starts_with("effects/") {
                out.push(path);
            }
        }
    });
    out
}

/// A composition layer's [`LayerLook`].
fn look_of(l: &ec::project::Layer) -> LayerLook {
    let rest = l.props.prop("transform/position").and_then(|p| xy(at_rest(p)));
    let scale = l.props.prop("transform/scale").and_then(|p| xy(at_rest(p))).filter(|s| (s[0] - 100.0).abs() > 0.5 || (s[1] - 100.0).abs() > 0.5);
    let text_fill = match l.props.prop("text/sourceText").map(at_rest) {
        Some(ec::keyframe::Value::Text(d)) => Some(d.fill.map(f64::from)),
        _ => None,
    };
    let fill = text_fill
        .or_else(|| {
            let path = fill_paths(&l.props).into_iter().next()?;
            match l.props.prop(&path).map(at_rest) {
                Some(ec::keyframe::Value::Color(c)) => Some(*c),
                _ => None,
            }
        })
        .filter(|c| c.iter().all(|v| v.is_finite()) && !white(*c));
    let fx = l.props.group("effects").map(|g| g.children.iter().take(MAX_LOOK_NAMES).map(|c| short(c.name())).collect()).unwrap_or_default();
    let mut keyed = Vec::new();
    l.props.walk("", &mut |_, q| {
        if !q.keys.is_empty() && keyed.len() < MAX_LOOK_NAMES {
            keyed.push(short(&q.name));
        }
    });
    LayerLook { rest, scale, fill, fx, keyed }
}

/// The visible layers of a native graphic's root composition, bottom to top (cached by content).
pub fn of_graphic(g: &PodcastGraphic) -> Result<Arc<Outline>> {
    cached(content_key(g), || outline_comp(&decode(g)?, g.comp))
}

/// A transient copy of `g` that draws only its bottom `keep` visible layers (the rest have their eye off); the
/// layers' content, timing and keyframes are untouched. For display only: never store it in a project.
pub fn partial(g: &PodcastGraphic, keep: usize) -> Result<PodcastGraphic> {
    partial_keys(g, Built::all(keep)).map(|p| p.graphic)
}

/// How far LARP mode's build of a graphic has got (product decision, 2026-12-11: "make the editable graphic layer and then open
/// it up, add the layers and do the keyframing"): what [`partial_keys`] draws. Layers count bottom up among the
/// visible ones (the same count as [`OutlineLayer::upto`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Built {
    /// Visible layers in, from the bottom (the rest have their eye off).
    pub keep: usize,
    /// Layers (from the bottom) with all their keyframes.
    pub keyed: usize,
    /// Of the next layer (`keyed + 1`, when it is in): how many of its animated properties (in property order) have
    /// their keyframes so far. Its other animated properties, and those of every layer above it, hold still at their
    /// last keyframe's value (where the layer comes to rest).
    pub props: usize,
    /// The top layer in (`keep`), a text layer being typed: its first `typed` characters.
    pub typed: Option<usize>,
    /// The top layer in (`keep`) part way through being crafted (dropped, moved, scaled, coloured, given its effects);
    /// None = as it is.
    pub craft: Option<Craft>,
}

impl Built {
    /// `keep` layers with all their keyframes (a finished build, as far as it goes).
    pub fn all(keep: usize) -> Built {
        Built { keep, keyed: usize::MAX, props: 0, typed: None, craft: None }
    }
}

/// How far LARP mode's slow show has crafted the top layer in (product decision, 2026-12-11: "drag the text onto screen, adjust
/// it, change the colour, add the keyframes … the FX"). Each change runs 0 → [`CRAFT_STEPS`] (done). [`partial_keys`]
/// draws the layer from [`drop_point`] (`pos` 0) to where it rests, from 100 % (`scale` 0) to its own scale, drawn out
/// from nothing (`grow` 0, a shape being dragged out) to full size, from white (`color` 0) to its own fill, and without
/// its effects until `fx`.
///
/// A code-drawn layer (LARP-28: a canvas the page's code paints) generates instead: `reveal` runs 0 (nothing of it
/// shows) → [`REVEAL_STEPS`] (all of it), through a reveal matched to its `kind` ([`reveal_effect`]). With a trace of
/// its real code (LARP-29, [`crate::code_trace`]) it shows `live`: one snapshot of the picture as the code drew it,
/// crossfading to the real layer at the end.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Craft {
    pub grow: u8,
    pub pos: u8,
    pub scale: u8,
    pub color: u8,
    pub fx: bool,
    pub reveal: u8,
    pub kind: RevealKind,
    pub live: Option<LiveFrame>,
}

/// A live-code layer's picture right now (LARP-29): snapshot `snap` of loaded trace `trace`
/// ([`crate::code_trace::snapshot_path`]) in place of the layer's own pixels, `fade` of [`LIVE_FADE_STEPS`] of the way
/// to the real layer (the trace's last snapshot crossfades to the real frame as the layer finishes).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LiveFrame {
    pub trace: u64,
    pub snap: u16,
    pub fade: u8,
}

/// Steps of a live-code layer's crossfade to its real pixels ([`LiveFrame::fade`]).
pub const LIVE_FADE_STEPS: u8 = 8;

impl Default for Craft {
    /// Done: the layer as it is.
    fn default() -> Self {
        Craft {
            grow: CRAFT_STEPS,
            pos: CRAFT_STEPS,
            scale: CRAFT_STEPS,
            color: CRAFT_STEPS,
            fx: true,
            reveal: REVEAL_STEPS,
            kind: RevealKind::Dissolve,
            live: None,
        }
    }
}

impl Craft {
    /// Whether every change is done (the layer as it is).
    pub fn done(&self) -> bool {
        self.grow >= CRAFT_STEPS
            && self.pos >= CRAFT_STEPS
            && self.scale >= CRAFT_STEPS
            && self.color >= CRAFT_STEPS
            && self.fx
            && self.reveal >= REVEAL_STEPS
            && self.live.is_none_or(|l| l.fade >= LIVE_FADE_STEPS)
    }
}

/// Steps of a code-drawn layer's reveal ([`Craft::reveal`]).
pub const REVEAL_STEPS: u8 = 12;
/// The dot pitch of a dot field's reveal cells, composition pixels (the launch video's dot grids are 9 px).
pub const DOT_CELL: f64 = 9.0;

/// The motion-engine effect a code-drawn layer generates through, part way (`shown` 0..1 of it visible), as
/// (effect id, its parameters): a dot field appears dot cell by dot cell in a seeded noise order (Block Dissolve on a
/// [`DOT_CELL`] grid), audio waves draw left to right and line art is traced by a diagonal sweep (Linear Wipe), anything
/// else dissolves in bigger blocks. Fully shown = no effect.
pub fn reveal_effect(kind: RevealKind, shown: f64) -> Option<(&'static str, Vec<(&'static str, ec::keyframe::Value)>)> {
    use ec::keyframe::Value as V;
    let shown = if shown.is_finite() { shown.clamp(0.0, 1.0) } else { 1.0 };
    if shown >= 1.0 {
        return None;
    }
    let done = V::Scalar((1.0 - shown) * 100.0);
    let block = |cell: f64| {
        (
            "ec.transition.blockdissolve",
            vec![
                ("completion", done.clone()),
                ("blockWidth", V::Scalar(cell)),
                ("blockHeight", V::Scalar(cell)),
                ("feather", V::Scalar(0.0)),
                ("softEdges", V::Bool(false)),
            ],
        )
    };
    // Linear Wipe takes away from where its angle travels from (90° = left first): 270° leaves the left part shown
    // first, 315° the top-left
    let wipe = |angle: f64| ("ec.transition.linearwipe", vec![("completion", done.clone()), ("angle", V::Scalar(angle)), ("feather", V::Scalar(0.0))]);
    Some(match kind {
        RevealKind::Dots => block(DOT_CELL),
        RevealKind::Wave => wipe(270.0),
        RevealKind::Lines => wipe(315.0),
        RevealKind::Dissolve => block(24.0),
    })
}

/// Fraction 0..1 of a [`Craft`] step count.
fn craft_frac(s: u8) -> f64 {
    f64::from(s.min(CRAFT_STEPS)) / f64::from(CRAFT_STEPS)
}

/// The craft paths of a layer: its Position, Scale and fill colour (Source Text for a text layer) match paths.
fn craft_paths(l: &ec::project::Layer) -> CraftPaths {
    let has = |p: &str| l.props.prop(p).is_some().then(|| p.to_string());
    let fill = has("text/sourceText").filter(|_| matches!(l.source, ec::project::LayerSource::Text)).or_else(|| fill_paths(&l.props).into_iter().next());
    CraftPaths { position: has("transform/position"), scale: has("transform/scale"), fill }
}

/// Lerp a colour from white to `c` by `f`.
fn from_white(c: [f64; 4], f: f64) -> [f64; 4] {
    [1.0 + (c[0] - 1.0) * f, 1.0 + (c[1] - 1.0) * f, 1.0 + (c[2] - 1.0) * f, c[3]]
}

/// A text document's fills (base and runs) from white by `f`.
fn text_from_white(v: &mut ec::keyframe::Value, f: f64) {
    if let ec::keyframe::Value::Text(d) = v {
        let lerp = |c: [f32; 4]| from_white(c.map(f64::from), f).map(|x| x as f32);
        d.fill = lerp(d.fill);
        for r in &mut d.runs {
            r.style.fill = lerp(r.style.fill);
        }
    }
}

/// Set the x / y of a point value.
fn set_xy(v: &mut ec::keyframe::Value, x: f64, y: f64) {
    match v {
        ec::keyframe::Value::Vec2(p) => *p = [x, y],
        ec::keyframe::Value::Vec3(p) => (p[0], p[1]) = (x, y),
        _ => {}
    }
}

/// The top layer mid-craft (see [`Craft`]): its held position, scale and fills moved part way, its effects off.
fn apply_craft(l: &mut ec::project::Layer, c: Craft, size: (f64, f64)) {
    if c.done() {
        return;
    }
    if let Some(q) = l.props.prop_mut("transform/position") {
        hold(q);
        if let Some(rest) = xy(&q.value) {
            let d = drop_point(rest, size);
            let f = craft_frac(c.pos);
            set_xy(&mut q.value, d[0] + (rest[0] - d[0]) * f, d[1] + (rest[1] - d[1]) * f);
        }
    }
    if let Some(q) = l.props.prop_mut("transform/scale") {
        hold(q);
        if let Some(rest) = xy(&q.value) {
            let (f, g) = (craft_frac(c.scale), craft_frac(c.grow));
            set_xy(&mut q.value, (100.0 + (rest[0] - 100.0) * f) * g, (100.0 + (rest[1] - 100.0) * f) * g);
        }
    }
    if c.color < CRAFT_STEPS {
        let f = craft_frac(c.color);
        if let Some(q) = l.props.prop_mut("text/sourceText") {
            text_from_white(&mut q.value, f);
            for k in &mut q.keys {
                text_from_white(&mut k.value, f);
            }
        }
        for path in fill_paths(&l.props) {
            if let Some(q) = l.props.prop_mut(&path) {
                hold(q);
                if let ec::keyframe::Value::Color(col) = &mut q.value {
                    *col = from_white(*col, f);
                }
            }
        }
    }
    if !c.fx
        && let Some(g) = l.props.group_mut("effects")
    {
        g.children.clear();
    }
}

/// A code-drawn top layer part way through generating ([`Craft::reveal`]): its reveal effect goes on last, so it masks
/// everything the layer draws. `next` is the project's next id.
fn apply_reveal(l: &mut ec::project::Layer, c: Craft, size: (f64, f64), next: &mut u64) {
    if c.reveal >= REVEAL_STEPS {
        return;
    }
    let Some((id, params)) = reveal_effect(c.kind, f64::from(c.reveal) / f64::from(REVEAL_STEPS)) else { return };
    let Some(spec) = ec::effects::find(id) else { return };
    let mut g = ec::effects::instantiate(spec, &mut ec::project::build::Ids(next), spec.name, [size.0, size.1]);
    for (k, v) in params {
        if let Some(p) = g.get_mut(k) {
            p.value = v;
        }
    }
    if let Some(fx) = l.props.sub_mut("effects") {
        fx.children.push(g.into());
    }
}

/// A live-code top layer (LARP-29): `layer` of composition `comp` draws snapshot `live.snap` of its trace instead of its
/// own pixels (a still footage item of the snapshot file, added to this display-only copy); while it crossfades to its
/// real pixels the snapshot is a copy of the layer just under it and the real layer fades in over it. No snapshot file
/// (an unknown or hostile id) = the real layer.
fn apply_live(p: &mut ec::project::Project, comp: ec::project::ItemId, layer: ec::project::LayerId, live: LiveFrame) {
    let fade = live.fade.min(LIVE_FADE_STEPS);
    if fade >= LIVE_FADE_STEPS || p.next_id >= u64::MAX - 16 {
        return;
    }
    let Some(path) = crate::code_trace::snapshot_path(live.trace, usize::from(live.snap)) else { return };
    let Some(l) = p.comp(comp).and_then(|c| c.layers.iter().find(|l| l.id == layer)).cloned() else { return };
    let ec::project::LayerSource::Footage { item } = l.source else { return };
    let Some(src) = p.item(item).cloned() else { return };
    let ec::project::ItemKind::Footage(mut f) = src.kind else { return };
    f.path = path.to_string_lossy().into_owned();
    f.kind = ec::project::FootageKind::Still;
    f.sequence.clear();
    f.missing = false;
    let snap = p.add_item(&src.name, src.label, src.parent, ec::project::ItemKind::Footage(f));
    let copy_id = (fade > 0).then(|| ec::project::LayerId(p.alloc()));
    let Some(c) = p.comp_mut(comp) else { return };
    let Some(at) = c.layers.iter().position(|x| x.id == layer) else { return };
    match copy_id {
        None => {
            if let Some(x) = c.layers.get_mut(at) {
                x.source = ec::project::LayerSource::Footage { item: snap };
            }
        }
        Some(id) => {
            // the real layer fading in over the snapshot (where they agree nothing changes)
            let mut under = l;
            under.id = id;
            under.source = ec::project::LayerSource::Footage { item: snap };
            if let Some(x) = c.layers.get_mut(at)
                && let Some(q) = x.props.prop_mut("transform/opacity")
            {
                hold(q);
                if let ec::keyframe::Value::Scalar(v) = &mut q.value {
                    *v *= f64::from(fade) / f64::from(LIVE_FADE_STEPS);
                }
            }
            c.layers.insert(at.saturating_add(1).min(c.layers.len()), under);
        }
    }
}

/// A partly built graphic ([`partial_keys`]).
#[derive(Clone, Debug)]
pub struct Partial {
    pub graphic: PodcastGraphic,
    /// The visible layers in, bottom to top (composition layer ids): the rows the composition view shows.
    pub ids: Vec<u64>,
    /// The top layer in (`keep`): its id and the match paths (`transform/position`…) of its animated properties in
    /// the full graphic, in property order (the rows the view reveals as keyframes go on).
    pub focus: Option<(u64, Vec<String>)>,
    /// The top layer in: the rows LARP mode's slow show crafts (its Position, Scale and fill colour).
    pub craft: CraftPaths,
}

/// The match paths of the properties a crafted layer's moves change (None = it has none).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CraftPaths {
    pub position: Option<String>,
    pub scale: Option<String>,
    /// A text layer: its Source Text; else its first shape fill colour.
    pub fill: Option<String>,
}

/// Decoded compositions by content, so a show's many partial copies of one graphic decode it once.
type Decoded = Mutex<HashMap<u64, Arc<ec::project::Project>>>;

fn decoded_cache() -> &'static Decoded {
    static C: std::sync::OnceLock<Decoded> = std::sync::OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

fn decoded(g: &PodcastGraphic) -> Result<Arc<ec::project::Project>> {
    let c = decoded_cache();
    let key = content_key(g);
    if let Some(p) = c.lock().unwrap_or_else(PoisonError::into_inner).get(&key) {
        return Ok(p.clone());
    }
    let p = Arc::new(decode(g)?);
    let mut m = c.lock().unwrap_or_else(PoisonError::into_inner);
    if m.len() >= 4 {
        m.clear();
    }
    m.insert(key, p.clone());
    Ok(p)
}

/// Hold an animated property still at its last keyframe's value.
fn hold(p: &mut ec::project::Property) {
    if let Some(last) = p.keys.pop() {
        p.value = last.value;
        p.keys.clear();
    }
}

/// The first `n` characters of a Source Text value.
fn cut_text(v: &mut ec::keyframe::Value, n: usize) {
    match v {
        ec::keyframe::Value::Text(d) => {
            let len = d.char_len();
            if n < len {
                **d = d.slice(0..n);
            }
        }
        ec::keyframe::Value::Str(s) => {
            if let Some((b, _)) = s.char_indices().nth(n) {
                s.truncate(b);
            }
        }
        _ => {}
    }
}

/// A transient copy of `g` built as far as `b` says (see [`Built`]): the layers above `keep` have their eye off,
/// the keyframes not added yet are taken off (their properties hold their last keyframe's value), and a text layer
/// being typed shows only its first characters. For display only (LARP mode's Program render and composition view):
/// never store it in a project. The decoded composition is cached, so a show's many copies decode it once.
pub fn partial_keys(g: &PodcastGraphic, b: Built) -> Result<Partial> {
    let mut p = (*decoded(g)?).clone();
    let mut next = p.next_id;
    let c = p.comp_mut(ec::project::ItemId(g.comp)).ok_or_else(|| bad(CMD, "missing composition"))?;
    let size = (f64::from(c.width), f64::from(c.height));
    let (mut n, mut ids, mut focus, mut craft) = (0usize, Vec::new(), None, CraftPaths::default());
    let mut live = None;
    for l in c.layers.iter_mut().rev() {
        if !visible(l) {
            continue;
        }
        n += 1;
        if n > b.keep {
            l.switches.video = false;
            continue;
        }
        ids.push(l.id.0);
        if n == b.keep {
            let mut paths = Vec::new();
            let props = &l.props;
            props.walk("", &mut |_, q| {
                if !q.keys.is_empty() && paths.len() < 256 {
                    paths.push(props.match_path_of(q.uid).unwrap_or_default());
                }
            });
            focus = Some((l.id.0, paths));
            craft = craft_paths(l);
        }
        if n > b.keyed {
            let mut i = 0usize;
            let keep_props = if n == b.keyed.saturating_add(1) { b.props } else { 0 };
            l.props.walk_mut(&mut |q| {
                if !q.keys.is_empty() {
                    if i >= keep_props {
                        hold(q);
                    }
                    i += 1;
                }
            });
        }
        if n == b.keep
            && let Some(chars) = b.typed
            && let Some(q) = l.props.prop_mut("text/sourceText")
        {
            cut_text(&mut q.value, chars);
            for k in &mut q.keys {
                cut_text(&mut k.value, chars);
            }
        }
        if n == b.keep
            && let Some(c) = b.craft
        {
            apply_craft(l, c, size);
            match c.live {
                Some(lf) => live = Some((l.id, lf)),
                None => apply_reveal(l, c, size, &mut next),
            }
        }
    }
    p.next_id = next;
    if let Some((layer, lf)) = live {
        apply_live(&mut p, ec::project::ItemId(g.comp), layer, lf);
    }
    let project = serde_json::to_string(&p).map_err(|e| bad(CMD, e.to_string()))?;
    Ok(Partial { graphic: PodcastGraphic { project: project.into(), ..g.clone() }, ids, focus, craft })
}

// ---- capture folders -------------------------------------------------------------------------------------------

fn read(path: &Path) -> Result<Value> {
    let len = std::fs::metadata(path).map_err(|e| bad(CMD, format!("{}: {e}", path.display())))?.len();
    if len > MAX_FILE_BYTES {
        return Err(bad(CMD, format!("{} is larger than 20 MB", path.display())));
    }
    let text = std::fs::read_to_string(path).map_err(|e| bad(CMD, format!("{}: {e}", path.display())))?;
    serde_json::from_str(&text).map_err(|e| bad(CMD, format!("{}: {e}", path.display())))
}

fn file_key(path: &Path) -> Option<u64> {
    let m = std::fs::metadata(path).ok()?;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    "file".hash(&mut h);
    path.hash(&mut h);
    m.len().hash(&mut h);
    m.modified().ok().hash(&mut h);
    Some(h.finish())
}

/// A captured page's layers: its `spec.json` (preferred), else its `capture.json` (cached by path, size and time).
pub fn of_capture_dir(dir: &Path) -> Result<Arc<Outline>> {
    of_spec_file(dir).or_else(|_| of_capture_json(dir))
}

/// A capture folder's `spec.json` outline (cached).
pub fn of_spec_file(dir: &Path) -> Result<Arc<Outline>> {
    let spec = dir.join("spec.json");
    let key = file_key(&spec).ok_or_else(|| bad(CMD, "the capture folder has no spec.json"))?;
    cached(key, || spec_outline(&read(&spec)?))
}

/// A capture folder's `capture.json` outline, with each layer's box (cached).
pub fn of_capture_json(dir: &Path) -> Result<Arc<Outline>> {
    let cap = dir.join("capture.json");
    let key = file_key(&cap).ok_or_else(|| bad(CMD, "the capture folder has no capture.json"))?;
    cached(key ^ 0x9e37_79b9_7f4a_7c15, || capture_outline(&read(&cap)?))
}

type Converted = Mutex<HashMap<u64, Arc<PodcastGraphic>>>;

fn converted() -> &'static Converted {
    static C: std::sync::OnceLock<Converted> = std::sync::OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Most converted captures cached (each holds its whole composition).
const CONVERTED: usize = 8;

/// A baked captured page as a native graphic: its folder's `spec.json` through the same converter
/// `podcast.graphic.replay` / page layouts place captures with (the motion engine's comp-spec reader), for display
/// only (LARP mode's partial Program render). Refused: no / unreadable / oversized spec, footage outside the capture
/// folder, code or 3D layers (they need the host), anything the engine's graphic limits reject. Cached by the
/// spec file (path, size, time). Slow for a big page (tens of ms): call it off the UI thread.
pub fn spec_graphic(dir: &Path) -> Result<Arc<PodcastGraphic>> {
    let path = dir.join("spec.json");
    let key = file_key(&path).ok_or_else(|| bad(CMD, "the capture folder has no spec.json"))?;
    if let Some(g) = converted().lock().unwrap_or_else(PoisonError::into_inner).get(&key) {
        return Ok(g.clone());
    }
    let spec = read(&path)?;
    if spec["format"].as_str() != Some("appa-comp-spec-1") {
        return Err(bad(CMD, "not an appa-comp-spec-1 spec"));
    }
    for (_, f) in spec["footage"].as_object().into_iter().flatten() {
        let inside = |p: &str| Path::new(p).starts_with(dir) && !p.contains("..");
        let ok = f["path"].as_str().is_some_and(inside) && f["sequence"].as_array().into_iter().flatten().all(|p| p.as_str().is_some_and(inside));
        if !ok {
            return Err(bad(CMD, "the spec's footage is outside its capture folder"));
        }
    }
    let host = |l: &Value| l.get("code").is_some() || l.get("scene3d").is_some();
    if spec["comps"].as_object().into_iter().flatten().any(|(_, c)| c["layers"].as_array().into_iter().flatten().any(host)) {
        return Err(bad(CMD, "the spec has code / 3D layers"));
    }
    let (project, root) = ec::comp_spec::from_spec(&spec, None, &|_| None).map_err(|e| bad(CMD, e))?;
    let text = serde_json::to_string(&project).map_err(|e| bad(CMD, e.to_string()))?;
    if text.len() as u64 > MAX_FILE_BYTES {
        return Err(bad(CMD, "the converted capture is too large"));
    }
    let g = PodcastGraphic { project: text.into(), comp: root.0, title: 0, subtitle: 0 };
    crate::podcast_composition::decode(&g.project, g.comp)?;
    let g = Arc::new(g);
    let mut c = converted().lock().unwrap_or_else(PoisonError::into_inner);
    if c.len() >= CONVERTED {
        c.clear();
    }
    c.insert(key, g.clone());
    Ok(g)
}

/// Entries in this module's caches (outlines, decoded compositions, converted captures): tests and `perf.stats`.
pub fn cached_entries() -> usize {
    let n = |len: usize, m: usize| len.saturating_add(m);
    let outlines = cache().lock().unwrap_or_else(PoisonError::into_inner).len();
    let decoded = decoded_cache().lock().unwrap_or_else(PoisonError::into_inner).len();
    let converted = converted().lock().unwrap_or_else(PoisonError::into_inner).len();
    n(n(outlines, decoded), converted)
}

/// Empty this module's caches (a LARP show is over: a big page's decoded composition and converted capture are tens
/// of MB each). The next use reads and converts again.
pub fn release_caches() {
    // taken under the locks, freed after them
    let outlines = std::mem::take(&mut *cache().lock().unwrap_or_else(PoisonError::into_inner));
    let decoded = std::mem::take(&mut *decoded_cache().lock().unwrap_or_else(PoisonError::into_inner));
    let converted = std::mem::take(&mut *converted().lock().unwrap_or_else(PoisonError::into_inner));
    drop((outlines, decoded, converted));
    crate::code_source::release_caches();
    crate::code_trace::global().release();
}

fn union(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

/// A capture item's box on the page this frame: its local box (the way tools/capture/replay.mjs measures it) through
/// its CSS matrix `m` = [a, b, c, d, e, f].
fn item_box(it: &Value) -> Option<[f64; 4]> {
    let num = |v: &Value| v.as_f64().filter(|x| x.is_finite());
    let (x0, y0, x1, y1) = if it["k"] == "text" {
        let size = num(&it["font"]["size"]).unwrap_or(16.0);
        let (x, y) = (num(&it["x"]).unwrap_or(0.0), num(&it["y"]).unwrap_or(0.0));
        let tw = num(&it["tw"]).unwrap_or(size * 0.6 * it["text"].as_str().map_or(1, |t| t.chars().count().min(10_000)) as f64);
        (x, y - size, x + tw, y + size * 0.3)
    } else if let Some(r) = it["rect"].as_array() {
        let g = |i: usize| r.get(i).and_then(num);
        let (x, y, w, h) = (g(0)?, g(1)?, g(2)?, g(3)?);
        (x, y, x + w, y + h)
    } else if let Some(e) = it["ellipse"].as_array() {
        let g = |i: usize| e.get(i).and_then(num);
        let (cx, cy, rx, ry) = (g(0)?, g(1)?, g(2)?, g(3)?);
        (cx - rx, cy - ry, cx + rx, cy + ry)
    } else {
        (0.0, 0.0, num(&it["w"])?, num(&it["h"])?)
    };
    let m: Vec<f64> = it["m"].as_array().map(|a| a.iter().filter_map(num).collect()).unwrap_or_default();
    let m = if m.len() == 6 { m } else { vec![1.0, 0.0, 0.0, 1.0, 0.0, 0.0] };
    let ap = |x: f64, y: f64| (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]);
    let p = [ap(x0, y0), ap(x1, y0), ap(x1, y1), ap(x0, y1)];
    let b = [
        p.iter().map(|q| q.0).fold(f64::INFINITY, f64::min),
        p.iter().map(|q| q.1).fold(f64::INFINITY, f64::min),
        p.iter().map(|q| q.0).fold(f64::NEG_INFINITY, f64::max),
        p.iter().map(|q| q.1).fold(f64::NEG_INFINITY, f64::max),
    ];
    (b.iter().all(|x| x.is_finite() && x.abs() < 1.0e6) && b[2] > b[0] && b[3] > b[1]).then_some(b)
}

/// Spec time: seconds, or an exact `"num/den"`.
fn secs(v: &Value) -> Option<f64> {
    let s = match v {
        Value::Number(n) => n.as_f64()?,
        Value::String(s) => {
            let (a, b) = s.split_once('/')?;
            let (a, b) = (a.trim().parse::<f64>().ok()?, b.trim().parse::<f64>().ok()?);
            if b == 0.0 {
                return None;
            }
            a / b
        }
        _ => return None,
    };
    s.is_finite().then_some(s)
}

/// The first element (a time) of every `{"keys": [[t, ..], ..]}` under `v`.
fn spec_keys(v: &Value, depth: usize, out: &mut Vec<f64>) {
    if depth > MAX_DEPTH || out.len() > 100_000 {
        return;
    }
    match v {
        Value::Array(a) => a.iter().for_each(|x| spec_keys(x, depth + 1, out)),
        Value::Object(m) => {
            for (k, x) in m {
                if k == "keys" {
                    if let Value::Array(keys) = x {
                        out.extend(keys.iter().filter_map(|k| k.get(0).and_then(secs)));
                    }
                } else {
                    spec_keys(x, depth + 1, out);
                }
            }
        }
        _ => {}
    }
}

/// How many non-empty `{"keys": [..]}` (animated properties) are under `v`.
fn spec_props(v: &Value, depth: usize) -> usize {
    if depth > MAX_DEPTH {
        return 0;
    }
    match v {
        Value::Array(a) => a.iter().take(10_000).fold(0usize, |n, x| n.saturating_add(spec_props(x, depth + 1))),
        Value::Object(m) => m.iter().fold(0usize, |n, (k, x)| {
            let here = if k == "keys" { usize::from(x.as_array().is_some_and(|a| !a.is_empty())) } else { spec_props(x, depth + 1) };
            n.saturating_add(here)
        }),
        _ => 0,
    }
}

fn pair(v: &Value) -> Option<(f64, f64)> {
    Some((v.get(0)?.as_f64()?, v.get(1)?.as_f64()?))
}

/// An `appa-comp-spec-1` spec's root composition (layer #1 is the top, as in the spec).
pub fn spec_outline(spec: &Value) -> Result<Outline> {
    if spec["format"].as_str().is_some_and(|f| f != "appa-comp-spec-1") {
        return Err(bad(CMD, "not an appa-comp-spec-1 spec"));
    }
    let root = spec["root"].as_str().ok_or_else(|| bad(CMD, "spec has no root"))?;
    let comp = &spec["comps"][root];
    let list = comp["layers"].as_array().ok_or_else(|| bad(CMD, "spec root has no layers"))?;
    let size = pair(&comp["size"]).filter(|s| s.0.is_finite() && s.1.is_finite()).unwrap_or((1920.0, 1080.0));
    let duration = secs(&comp["duration"]).unwrap_or(0.0).max(0.0);
    let mut layers = Vec::new();
    let mut upto = 0usize;
    for l in list.iter().rev().take(MAX_LAYERS * 64) {
        if l["switches"]["video"] == Value::Bool(false) || l["guide"] == Value::Bool(true) || l.get("null").is_some() || l.get("camera").is_some() {
            continue;
        }
        upto += 1;
        let name = short(l["name"].as_str().unwrap_or("Layer"));
        let text = l["text"]["text"].as_str().or(l["text"].as_str()).map(short).unwrap_or_default();
        let kind = if l.get("text").is_some() {
            LayerKind::Text
        } else if let Some(s) = l.get("solid") {
            let (w, h) = pair(&s["size"]).unwrap_or(size);
            if named_bg(&name) || covers(w, h, size) { LayerKind::Background } else { LayerKind::Shape }
        } else if l.get("shape").is_some() {
            if named_bg(&name) { LayerKind::Background } else { LayerKind::Shape }
        } else if l.get("comp").is_some() {
            LayerKind::Group
        } else if l.get("footage").is_some() || l.get("image").is_some() || l.get("code").is_some() {
            LayerKind::Image
        } else {
            LayerKind::Shape
        };
        let mut keys = Vec::new();
        spec_keys(l, 0, &mut keys);
        let props = spec_props(l, 0);
        let a = l.get("in").and_then(secs).unwrap_or(0.0).clamp(0.0, duration);
        let b = l.get("out").and_then(secs).unwrap_or(duration).clamp(0.0, duration);
        layers.push(OutlineLayer {
            name,
            kind,
            t_in: a.min(b),
            t_out: b.max(a),
            keys: tidy_keys(keys),
            text,
            upto,
            rect: None,
            props,
            look: LayerLook::default(),
        });
    }
    Ok(Outline { layers: merge(layers), duration, size })
}

/// An `appa-capture-1` recording: every item key is a layer, from the first frame it shows to the last, stacked by
/// its `z`; frames where its matrix or opacity changes are its keyframes.
pub fn capture_outline(cap: &Value) -> Result<Outline> {
    if cap["format"].as_str() != Some("appa-capture-1") {
        return Err(bad(CMD, "not an appa-capture-1 capture"));
    }
    let fps = cap["fps"].as_f64().filter(|f| f.is_finite() && *f > 0.0 && *f <= 1000.0).ok_or_else(|| bad(CMD, "capture has no fps"))?;
    let frames = cap["frames"].as_array().ok_or_else(|| bad(CMD, "capture has no frames"))?;
    let size = (cap["W"].as_f64().unwrap_or(1920.0), cap["H"].as_f64().unwrap_or(1080.0));
    struct Seen {
        order: usize,
        z: f64,
        k: String,
        w: f64,
        h: f64,
        text: String,
        first: usize,
        last: usize,
        look: String,
        keys: Vec<f64>,
        rect: Option<[f64; 4]>,
    }
    let mut seen: HashMap<String, Seen> = HashMap::new();
    for (i, f) in frames.iter().take(MAX_FRAMES).enumerate() {
        let t = i as f64 / fps;
        for it in f["items"].as_array().into_iter().flatten().take(MAX_ITEMS) {
            let Some(key) = it["key"].as_str() else { continue };
            let look = format!("{}{}", it["m"], it["op"]);
            let bx = item_box(it);
            match seen.get_mut(key) {
                Some(s) => {
                    s.last = i;
                    s.rect = match (s.rect, bx) {
                        (Some(a), Some(b)) => Some(union(a, b)),
                        (a, b) => a.or(b),
                    };
                    if s.look != look && s.keys.len() < 10_000 {
                        s.keys.push(t);
                        s.look = look;
                    }
                }
                None => {
                    if seen.len() >= MAX_LAYERS * 64 {
                        continue;
                    }
                    let order = seen.len();
                    seen.insert(
                        key.to_string(),
                        Seen {
                            order,
                            z: it["z"].as_f64().filter(|z| z.is_finite()).unwrap_or(0.0),
                            k: it["k"].as_str().unwrap_or("").to_string(),
                            w: it["w"].as_f64().unwrap_or(0.0),
                            h: it["h"].as_f64().unwrap_or(0.0),
                            text: it["text"].as_str().map(short).unwrap_or_default(),
                            first: i,
                            last: i,
                            look,
                            keys: Vec::new(),
                            rect: bx,
                        },
                    );
                }
            }
        }
    }
    let duration = frames.len().min(MAX_FRAMES) as f64 / fps;
    let mut all: Vec<(String, Seen)> = seen.into_iter().collect();
    all.sort_by(|a, b| a.1.z.total_cmp(&b.1.z).then(a.1.order.cmp(&b.1.order)));
    let layers = all
        .into_iter()
        .enumerate()
        .map(|(n, (key, s))| {
            let kind = match s.k.as_str() {
                "text" => LayerKind::Text,
                "raster" | "img" | "image" | "video" | "canvas" => {
                    if covers(s.w, s.h, size) && (s.k == "raster" || named_bg(&key)) {
                        LayerKind::Background
                    } else {
                        LayerKind::Image
                    }
                }
                _ => LayerKind::Shape,
            };
            let name = if s.text.is_empty() { short(&key) } else { s.text.clone() };
            OutlineLayer {
                name,
                kind,
                t_in: s.first as f64 / fps,
                t_out: (s.last + 1) as f64 / fps,
                props: usize::from(!s.keys.is_empty()),
                keys: tidy_keys(s.keys),
                text: s.text,
                upto: n + 1,
                rect: s.rect,
                look: LayerLook::default(),
            }
        })
        .collect();
    Ok(Outline { layers: merge(layers), duration, size })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn spec(n: usize) -> Value {
        let mut layers: Vec<Value> = (0..n)
            .map(|i| {
                if i % 3 == 0 {
                    json!({"name": format!("T{i}"), "text": {"text": format!("Word {i}"), "size": 40, "fill": "#ffffff"},
                           "position": {"keys": [[0, [100, 100]], [1, [300, 200], "ease"]]}, "in": "3/30", "out": 2})
                } else {
                    json!({"name": format!("S{i}"), "shape": [{"rect": {"size": [40, 40]}}, {"fill": {"color": "#e04020"}}], "position": [100 + i, 100]})
                }
            })
            .collect();
        layers.push(json!({"name": "Bg", "solid": {"color": "#202030", "size": [640, 360]}}));
        json!({"format": "appa-comp-spec-1", "root": "R", "comps": {"R": {"size": [640, 360], "fps": 30, "duration": 3, "layers": layers}}})
    }

    #[test]
    fn spec_layers_come_out_bottom_to_top_with_kinds_times_keys_and_text() {
        let o = spec_outline(&spec(4)).unwrap();
        let kinds: Vec<_> = o.layers.iter().map(|l| l.kind).collect();
        assert_eq!(kinds, [LayerKind::Background, LayerKind::Text, LayerKind::Shape, LayerKind::Shape, LayerKind::Text]);
        let names: Vec<_> = o.layers.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["Bg", "T3", "S2", "S1", "T0"]);
        let t = &o.layers[4];
        assert_eq!((t.t_in, t.t_out, t.text.as_str()), (0.1, 2.0, "Word 0"));
        assert_eq!(t.keys, [0.0, 1.0]);
        assert_eq!((o.layers[0].t_in, o.layers[0].t_out), (0.0, 3.0));
        assert_eq!(o.layers.iter().map(|l| l.upto).collect::<Vec<_>>(), [1, 2, 3, 4, 5]);
    }

    #[test]
    fn big_specs_merge_into_at_most_400_runs() {
        let o = spec_outline(&spec(1000)).unwrap();
        assert!(o.layers.len() <= MAX_LAYERS && o.layers.len() >= 300, "{}", o.layers.len());
        assert_eq!(o.layers.last().unwrap().upto, 1001);
        assert!(o.layers.windows(2).all(|w| w[0].upto < w[1].upto));
    }

    #[test]
    fn capture_items_become_layers_by_z() {
        let frame = |i: usize| {
            let mut items = vec![
                json!({"k": "raster", "key": "#bg|canvas", "w": 1920, "h": 1080, "m": [1, 0, 0, 1, 0, 0], "op": 1, "z": 1}),
                json!({"k": "text", "key": "#t|l1", "text": "Hello", "m": [1, 0, 0, 1, i * 10, 0], "op": 1, "z": 5}),
            ];
            if i >= 3 {
                items.push(json!({"k": "rect", "key": "#box", "w": 100, "h": 50, "m": [1, 0, 0, 1, 0, 0], "op": 1, "z": 3}));
            }
            json!({"items": items})
        };
        let cap = json!({"format": "appa-capture-1", "fps": 10, "W": 1920, "H": 1080, "frames": (0..6).map(frame).collect::<Vec<_>>()});
        let o = capture_outline(&cap).unwrap();
        let got: Vec<_> = o.layers.iter().map(|l| (l.kind, l.t_in, l.t_out)).collect();
        assert_eq!(got, [(LayerKind::Background, 0.0, 0.6), (LayerKind::Shape, 0.3, 0.6), (LayerKind::Text, 0.0, 0.6)]);
        assert_eq!(o.layers[2].text, "Hello");
        assert_eq!(o.layers[2].keys.len(), 5, "the text moves every frame");
        assert!(o.layers[0].keys.is_empty());
        // each layer's box over its life, through its matrix
        assert_eq!(o.layers[0].rect, Some([0.0, 0.0, 1920.0, 1080.0]));
        assert_eq!(o.layers[1].rect, Some([0.0, 0.0, 100.0, 50.0]));
        assert!(o.layers[2].rect.is_some_and(|r| r[2] > r[0] + 40.0), "the text box spans its moves: {:?}", o.layers[2].rect);
    }

    /// A baked capture's spec converts with the replay converter; footage outside the folder and code layers are
    /// refused (the caller then masks the baked frames).
    #[test]
    fn capture_specs_convert_to_native_graphics_and_unsafe_ones_are_refused() {
        let dir = std::env::temp_dir().join(format!("assembly-specgraphic-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(spec_graphic(&dir).is_err(), "no spec");
        std::fs::write(dir.join("spec.json"), serde_json::to_vec(&spec(5)).unwrap()).unwrap();
        let g = spec_graphic(&dir).unwrap();
        assert_eq!(of_graphic(&g).unwrap().layers.len(), 6, "every layer of the spec");
        assert!(Arc::ptr_eq(&g, &spec_graphic(&dir).unwrap()), "cached");
        let mut outside = spec(1);
        outside["footage"] = json!({"F": {"path": "/etc/passwd", "kind": "Still"}});
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(dir.join("spec.json"), serde_json::to_vec(&outside).unwrap()).unwrap();
        assert!(spec_graphic(&dir).is_err(), "footage outside the folder");
        let mut code = spec(1);
        code["comps"]["R"]["layers"][0] = json!({"name": "C", "code": {"src": "x"}});
        std::fs::write(dir.join("spec.json"), serde_json::to_vec(&code).unwrap()).unwrap();
        assert!(spec_graphic(&dir).is_err(), "code layers");
        std::fs::write(dir.join("spec.json"), b"[1,2").unwrap();
        assert!(spec_graphic(&dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Read-only check on real captures (run by hand): `LARP_REAL_CAPTURES=<captures folder> LARP_STILLS=<out folder>
    /// cargo test -p assembly-engine --lib real_captures -- --ignored --nocapture`. Converts a few captures in memory
    /// and writes 25% / 50% / 100% built stills (PNG) to the out folder; nothing is written next to the captures.
    #[test]
    #[ignore]
    fn real_captures_convert_and_render_partly_built() {
        use assembly_media::{FrameRequest, MediaSource};
        let (Ok(root), Ok(out)) = (std::env::var("LARP_REAL_CAPTURES"), std::env::var("LARP_STILLS")) else { return };
        let out = std::path::PathBuf::from(out);
        std::fs::create_dir_all(&out).unwrap();
        let s = crate::Session::default();
        let mut dirs: Vec<_> = std::fs::read_dir(&root).unwrap().filter_map(|e| e.ok().map(|e| e.path())).filter(|d| d.join("spec.json").is_file()).collect();
        dirs.sort();
        let wanted = std::env::var("LARP_PICK").unwrap_or_default();
        let picked: Vec<_> = dirs.iter().filter(|d| wanted.split(',').any(|w| !w.is_empty() && d.ends_with(w))).cloned().collect();
        let dirs = if picked.is_empty() { dirs.into_iter().take(4).collect() } else { picked };
        for dir in dirs {
            let name = dir.file_name().unwrap().to_string_lossy().replace(' ', "_");
            let t0 = std::time::Instant::now();
            let g = match spec_graphic(&dir) {
                Ok(g) => g,
                Err(e) => {
                    eprintln!("{name}: not converted: {e}");
                    continue;
                }
            };
            let conv = t0.elapsed().as_secs_f64() * 1e3;
            let o = of_spec_file(&dir).unwrap();
            let n = o.layers.last().map_or(0, |l| l.upto);
            let ec = crate::podcast_graphics::load(&g).unwrap();
            let c = ec.project.comp(ec::project::ItemId(g.comp)).unwrap();
            let rate = assembly_time::FrameRate::new(c.frame_rate.num, c.frame_rate.den);
            let info = assembly_media::generators::GeneratorSource::new(
                assembly_media::Generator::TransparentVideo,
                c.width,
                c.height,
                rate,
                assembly_time::Tick(c.duration.0),
            )
            .info()
            .clone();
            let at = assembly_time::Tick::from_seconds_f64(o.duration * 0.7);
            eprintln!("{name}: {n} layers, converted in {conv:.0} ms; stills at {:.2} s", at.seconds());
            for pct in [25usize, 50, 100] {
                let keep = (n * pct).div_ceil(100);
                let p = partial(&g, keep).unwrap();
                let src = crate::podcast_graphics::GraphicSource::new(&p, info.clone(), &s.media, s.services.as_ref()).unwrap();
                let f = src.video_frame(FrameRequest::full(at)).unwrap();
                let (w, h) = (f.width, f.height);
                let img = image::RgbaImage::from_raw(w, h, f.to_rgba8()).unwrap();
                let file = out.join(format!("{name}_{pct:03}pct_{keep}of{n}.png"));
                img.save(&file).unwrap();
                eprintln!("  {}", file.display());
            }
        }
    }

    /// A native graphic (made the way captured pages are placed: a spec) lists its layers, and a partial copy
    /// draws only the bottom ones: a pixel inside a later layer's rect is transparent.
    #[test]
    fn native_graphics_outline_and_partial_render_shows_only_the_built_layers() {
        use crate::Session;
        use assembly_media::FrameRequest;
        let mut s = Session::default();
        s.execute("file.newSequence", json!({"width": 640, "height": 360, "fps": 30})).unwrap();
        let spec = json!({"format": "appa-comp-spec-1", "root": "R", "comps": {"R": {"size": [640, 360], "fps": 30, "duration": 2, "layers": [
            {"name": "Title", "text": {"text": "Built", "size": 40, "fill": "#ffffff"}, "position": [320, 300], "opacity": {"keys": [[0, 0], [0.5, 100]]}},
            {"name": "Right", "shape": [{"rect": {"size": [100, 100]}}, {"fill": {"color": "#20e040"}}], "position": [500, 120]},
            {"name": "Left", "shape": [{"rect": {"size": [100, 100]}}, {"fill": {"color": "#e04020"}}], "position": [140, 120], "in": 0.5}
        ]}}});
        let item = assembly_project::ItemId(s.execute("podcast.graphic.fromSpec", json!({"spec": spec, "time": 0})).unwrap()["item"].as_u64().unwrap());
        let g = s.project.podcast_graphics.get(&item).unwrap().clone();
        let o = of_graphic(&g).unwrap();
        let got: Vec<_> = o.layers.iter().map(|l| (l.name.as_str(), l.kind, l.upto)).collect();
        assert_eq!(got, [("Left", LayerKind::Shape, 1), ("Right", LayerKind::Shape, 2), ("Title", LayerKind::Text, 3)]);
        assert!((o.layers[0].t_in - 0.5).abs() < 1e-6 && (o.layers[0].t_out - 2.0).abs() < 1e-6, "{:?}", o.layers[0]);
        assert_eq!(o.layers[2].text, "Built");
        assert_eq!(o.layers[2].keys, [0.0, 0.5]);
        assert!(Arc::ptr_eq(&o, &of_graphic(&g).unwrap()), "cached");
        let info = s.project.item(item).unwrap().as_media().unwrap().info.clone();
        let alpha = |g: &PodcastGraphic, x: u32, y: u32| {
            let src = crate::podcast_graphics::GraphicSource::new(g, info.clone(), &s.media, s.services.as_ref()).unwrap();
            let f = src.frame(FrameRequest::full(assembly_time::Tick::from_seconds_f64(1.0)), false).unwrap();
            let w = f.width;
            f.to_rgba8()[((y * w + x) * 4 + 3) as usize]
        };
        let one = partial(&g, 1).unwrap();
        assert!(alpha(&one, 140, 120) > 200, "the first layer is drawn");
        assert_eq!(alpha(&one, 500, 120), 0, "the second is not built yet");
        let two = partial(&g, 2).unwrap();
        assert!(alpha(&two, 500, 120) > 200);
        assert_eq!(alpha(&partial(&g, 0).unwrap(), 140, 120), 0);
        assert!(alpha(&partial(&g, 99).unwrap(), 500, 120) > 200);
        assert_eq!(s.project.podcast_graphics.get(&item), Some(&g), "the project's graphic is untouched");
    }

    /// The properties of the layer with id `id` in a partial copy: (match path, key count, value) of each.
    fn props_of(g: &PodcastGraphic, id: u64) -> Vec<(String, usize, ec::keyframe::Value)> {
        let p = decode(g).unwrap();
        let c = p.comp(ec::project::ItemId(g.comp)).unwrap();
        let l = c.layers.iter().find(|l| l.id.0 == id).unwrap();
        let mut out = Vec::new();
        l.props.walk("", &mut |_, q| out.push((l.props.match_path_of(q.uid).unwrap_or_default(), q.keys.len(), q.value.clone())));
        out
    }

    /// LARP mode's progressive build: layers in, then each animated property's keyframes, then the text typed; the
    /// copy lists the built layers and the focus layer's animated properties; the original is untouched.
    #[test]
    fn partial_keys_adds_layers_then_keyframes_property_by_property() {
        let mut s = crate::Session::default();
        s.execute("file.newSequence", json!({"width": 640, "height": 360, "fps": 30})).unwrap();
        let spec = json!({"format": "appa-comp-spec-1", "root": "R", "comps": {"R": {"size": [640, 360], "fps": 30, "duration": 2, "layers": [
            {"name": "Title", "text": {"text": "Hello", "size": 40, "fill": "#ffffff"}, "position": {"keys": [[0, [100, 300]], [1, [320, 300]]]},
             "opacity": {"keys": [[0, 0], [0.5, 100]]}},
            {"name": "Box", "shape": [{"rect": {"size": [100, 100]}}, {"fill": {"color": "#20e040"}}], "position": [500, 120]}
        ]}}});
        let item = assembly_project::ItemId(s.execute("podcast.graphic.fromSpec", json!({"spec": spec, "time": 0})).unwrap()["item"].as_u64().unwrap());
        let g = s.project.podcast_graphics.get(&item).unwrap().clone();
        let o = of_graphic(&g).unwrap();
        assert_eq!(o.layers.iter().map(|l| (l.name.as_str(), l.props)).collect::<Vec<_>>(), [("Box", 0), ("Title", 2)]);
        // one layer in: the box; the title is not a row yet
        let one = partial_keys(&g, Built { keep: 1, keyed: 1, props: 0, typed: None, craft: None }).unwrap();
        assert_eq!(one.ids.len(), 1);
        let title = {
            let all = partial_keys(&g, Built::all(2)).unwrap();
            assert_eq!(all.ids.len(), 2);
            let (id, paths) = all.focus.clone().unwrap();
            assert_eq!(paths.len(), 2, "the title's animated properties: {paths:?}");
            assert!(paths.iter().any(|p| p == "transform/position") && paths.iter().any(|p| p == "transform/opacity"), "{paths:?}");
            assert_eq!(all.ids.last(), Some(&id));
            id
        };
        let keyed = |b: Built| props_of(&partial_keys(&g, b).unwrap().graphic, title).iter().filter(|p| p.1 > 0).count();
        // the title added: no keyframes yet (held at its last key: where it comes to rest), then one property, then both
        assert_eq!(keyed(Built { keep: 2, keyed: 1, props: 0, typed: None, craft: None }), 0);
        let rest = props_of(&partial_keys(&g, Built { keep: 2, keyed: 1, props: 0, typed: None, craft: None }).unwrap().graphic, title);
        let opacity = rest.iter().find(|p| p.0 == "transform/opacity").unwrap();
        assert!(opacity.1 == 0 && opacity.2.as_f64() > 0.5, "held at its last keyframe's value (fully on): {opacity:?}");
        assert_eq!(keyed(Built { keep: 2, keyed: 1, props: 1, typed: None, craft: None }), 1);
        assert_eq!(keyed(Built { keep: 2, keyed: 2, props: 0, typed: None, craft: None }), 2);
        assert_eq!(keyed(Built::all(2)), 2);
        // typing: the title's first 2 characters
        let typed = partial_keys(&g, Built { keep: 2, keyed: 1, props: 0, typed: Some(2), craft: None }).unwrap();
        let text = props_of(&typed.graphic, title).into_iter().find(|p| p.0 == "text/sourceText").unwrap();
        assert_eq!(text.2.as_text().map(|d| d.text.clone()).as_deref(), Some("He"));
        // hostile counts: no panic, sane results
        for b in [
            Built { keep: usize::MAX, keyed: usize::MAX, props: usize::MAX, typed: Some(usize::MAX), craft: None },
            Built { keep: 0, keyed: 5, props: 9, typed: Some(0), craft: None },
        ] {
            let p = partial_keys(&g, b).unwrap();
            assert!(p.ids.len() <= 2);
        }
        assert_eq!(s.project.podcast_graphics.get(&item), Some(&g), "the project's graphic is untouched");
        let bad = PodcastGraphic { project: "[]".into(), comp: 1, title: 0, subtitle: 0 };
        assert!(partial_keys(&bad, Built::all(1)).is_err());
    }

    /// A 400-layer page: the outline counts every layer's animated properties, and partial copies with keys come
    /// out in reasonable time once the page is decoded (the decode is cached).
    #[test]
    fn a_400_layer_partial_with_keys_is_fast_once_decoded() {
        let mut s = crate::Session::default();
        s.execute("file.newSequence", json!({"width": 640, "height": 360, "fps": 30})).unwrap();
        let item = assembly_project::ItemId(s.execute("podcast.graphic.fromSpec", json!({"spec": spec(399), "time": 0})).unwrap()["item"].as_u64().unwrap());
        let g = s.project.podcast_graphics.get(&item).unwrap().clone();
        let o = of_graphic(&g).unwrap();
        assert_eq!(o.layers.len(), 400);
        assert_eq!(o.layers.iter().filter(|l| l.props > 0).count(), 133, "every third word is animated");
        let t0 = std::time::Instant::now();
        partial_keys(&g, Built { keep: 10, keyed: 9, props: 0, typed: Some(2), craft: None }).unwrap();
        let cold = t0.elapsed().as_secs_f64() * 1e3;
        let mut warm = f64::MAX;
        for k in [100, 200, 300] {
            let t = std::time::Instant::now();
            let p = partial_keys(&g, Built { keep: k, keyed: k - 1, props: 1, typed: None, craft: None }).unwrap();
            warm = warm.min(t.elapsed().as_secs_f64() * 1e3);
            assert_eq!(p.ids.len(), k);
        }
        eprintln!("400-layer partial with keys: cold {cold:.1} ms, warm {warm:.1} ms (off the UI thread)");
        assert!(warm < 250.0, "warm partial took {warm:.1} ms");
    }

    /// LARP mode's slow show (product decision, 2026-12-11: "drag the text onto screen, adjust it, change the color … the FX"):
    /// the outline knows each layer's look at rest, and a crafted partial draws the top layer part way: at the drop
    /// point → at rest, 100 % → its scale (grown from nothing while drawn), white → its fill, effects off → on; the
    /// other layers and the original are untouched.
    #[test]
    fn crafted_partials_move_from_the_drop_point_and_defaults_to_the_layer_at_rest() {
        let mut s = crate::Session::default();
        s.execute("file.newSequence", json!({"width": 1920, "height": 1080, "fps": 30})).unwrap();
        let spec = json!({"format": "appa-comp-spec-1", "root": "R", "comps": {"R": {"size": [1920, 1080], "fps": 30, "duration": 2, "layers": [
            {"name": "Title", "text": {"text": "Hello", "size": 80, "fill": "#ffcc00"}, "position": {"keys": [[0, [700, 300]], [1, [960, 300]]]},
             "effects": [{"Drop Shadow": {"distance": 8}}]},
            {"name": "Box", "shape": [{"rect": {"size": [200, 100]}}, {"fill": {"color": "#2050e0"}}], "position": [500, 800], "scale": [150, 150]},
            {"name": "Plain", "shape": [{"rect": {"size": [20, 20]}}, {"fill": {"color": "#ffffff"}}], "position": [100, 100]}
        ]}}});
        let item = assembly_project::ItemId(s.execute("podcast.graphic.fromSpec", json!({"spec": spec, "time": 0})).unwrap()["item"].as_u64().unwrap());
        let g = s.project.podcast_graphics.get(&item).unwrap().clone();
        let o = of_graphic(&g).unwrap();
        let looks: Vec<&LayerLook> = o.layers.iter().map(|l| &l.look).collect();
        assert_eq!(looks[0].rest, Some([100.0, 100.0]));
        assert_eq!((looks[0].scale, looks[0].fill), (None, None), "100 % and white: no scale / colour step");
        assert_eq!((looks[1].rest, looks[1].scale), (Some([500.0, 800.0]), Some([150.0, 150.0])));
        assert!(looks[1].fill.is_some_and(|c| (c[2] - 0.878).abs() < 0.01), "{:?}", looks[1].fill);
        assert_eq!(looks[2].rest, Some([960.0, 300.0]), "a keyed position rests at its last key");
        assert!(looks[2].fill.is_some_and(|c| (c[0] - 1.0).abs() < 1e-3 && (c[1] - 0.8).abs() < 0.01));
        assert_eq!(looks[2].fx, ["Drop Shadow"]);
        assert_eq!(looks[2].keyed, ["Position"]);
        let layer = |p: &Partial, upto: usize| {
            let d = decode(&p.graphic).unwrap();
            let c = d.comp(ec::project::ItemId(g.comp)).unwrap();
            c.layers.iter().rev().filter(|l| visible(l) || !l.switches.video).nth(upto - 1).cloned().unwrap()
        };
        let pos = |l: &ec::project::Layer| xy(at_rest(l.props.prop("transform/position").unwrap())).unwrap();
        let scale = |l: &ec::project::Layer| xy(at_rest(l.props.prop("transform/scale").unwrap())).unwrap();
        let start = Craft { grow: 0, pos: 0, scale: 0, color: 0, fx: false, ..Craft::default() };
        // the box: drawn out from nothing at the drop point, white, 100 % → as it is
        let b0 = partial_keys(&g, Built { keep: 2, keyed: usize::MAX, props: 0, typed: None, craft: Some(start) }).unwrap();
        let bl = layer(&b0, 2);
        let drop = drop_point([500.0, 800.0], (1920.0, 1080.0));
        assert_eq!(pos(&bl), drop);
        assert!((drop[0] - 500.0).abs() + (drop[1] - 800.0).abs() > 100.0, "a visible drag: {drop:?}");
        assert_eq!(scale(&bl), [0.0, 0.0], "grown from nothing");
        let grown = layer(
            &partial_keys(&g, Built { keep: 2, keyed: usize::MAX, props: 0, typed: None, craft: Some(Craft { grow: CRAFT_STEPS, ..start }) }).unwrap(),
            2,
        );
        assert_eq!(scale(&grown), [100.0, 100.0], "drawn: 100 % until scaled");
        let fill = fill_paths(&bl.props);
        let col = |l: &ec::project::Layer| match at_rest(l.props.prop(&fill[0]).unwrap()) {
            ec::keyframe::Value::Color(c) => *c,
            v => panic!("{v:?}"),
        };
        assert_eq!(col(&bl)[..3], [1.0, 1.0, 1.0], "white before its colour is picked");
        let half = layer(
            &partial_keys(&g, Built { keep: 2, keyed: usize::MAX, props: 0, typed: None, craft: Some(Craft { pos: 4, ..Craft::default() }) }).unwrap(),
            2,
        );
        let p = pos(&half);
        assert!((p[0] - (drop[0] + 500.0) / 2.0).abs() < 1e-6 && (p[1] - (drop[1] + 800.0) / 2.0).abs() < 1e-6, "half way: {p:?}");
        assert_eq!(scale(&half), [150.0, 150.0]);
        assert!((col(&half)[2] - 0.878).abs() < 0.01, "its own colour once picked");
        // the title: white text, no shadow, held where its position comes to rest, then as it is
        let t0 = partial_keys(&g, Built { keep: 3, keyed: 2, props: 0, typed: Some(0), craft: Some(Craft { grow: CRAFT_STEPS, ..start }) }).unwrap();
        let tl = layer(&t0, 3);
        assert_eq!(pos(&tl), drop_point([960.0, 300.0], (1920.0, 1080.0)));
        let doc = match &tl.props.prop("text/sourceText").unwrap().value {
            ec::keyframe::Value::Text(d) => d.clone(),
            v => panic!("{v:?}"),
        };
        assert_eq!((doc.text.as_str(), doc.fill[..3].to_vec()), ("", vec![1.0f32, 1.0, 1.0]), "an empty white text box");
        assert!(tl.props.group("effects").is_some_and(|e| e.children.is_empty()), "no shadow yet");
        assert_eq!(t0.craft.fill.as_deref(), Some("text/sourceText"));
        assert_eq!(t0.craft.position.as_deref(), Some("transform/position"));
        let done = layer(&partial_keys(&g, Built { keep: 3, keyed: 2, props: 0, typed: None, craft: Some(Craft::default()) }).unwrap(), 3);
        assert_eq!(done.props.group("effects").map(|e| e.children.len()), Some(1));
        assert_eq!(pos(&done), [960.0, 300.0]);
        // the layers below and the original graphic are untouched
        assert_eq!(pos(&layer(&t0, 2)), [500.0, 800.0]);
        assert_eq!(s.project.podcast_graphics.get(&item), Some(&g));
        // hostile drop points and steps
        for (r, sz) in [([f64::NAN, f64::INFINITY], (0.0, f64::NAN)), ([1e300, -1e300], (1e300, 1.0)), ([0.0, 0.0], (-5.0, 3.0))] {
            let d = drop_point(r, sz);
            assert!(d.iter().all(|v| v.is_finite()), "{d:?}");
        }
        // a code-drawn layer generating (LARP-28): its reveal effect goes on last, part way; done = no reveal effect
        for (kind, id) in
            [(RevealKind::Dots, "ec.transition.blockdissolve"), (RevealKind::Wave, "ec.transition.linearwipe"), (RevealKind::Lines, "ec.transition.linearwipe")]
        {
            let c = Craft { reveal: REVEAL_STEPS / 4, kind, ..Craft::default() };
            let l = layer(&partial_keys(&g, Built { keep: 3, keyed: usize::MAX, props: 0, typed: None, craft: Some(c) }).unwrap(), 3);
            let last = l.props.group("effects").unwrap().groups().last().unwrap();
            assert_eq!(last.match_id, id);
            assert_eq!(last.get("completion").map(|p| p.value.clone()), Some(ec::keyframe::Value::Scalar(75.0)), "a quarter shown");
        }
        assert_eq!(done.props.group("effects").map(|e| e.children.len()), Some(1), "fully shown: only its own effects");
        assert!(reveal_effect(RevealKind::Dots, 1.0).is_none() && reveal_effect(RevealKind::Wave, f64::NAN).is_none());
        let wild = Craft { grow: 255, pos: 200, scale: 99, color: 255, fx: false, reveal: 250, kind: RevealKind::Wave, live: None };
        assert!(partial_keys(&g, Built { keep: 3, keyed: 0, props: 0, typed: Some(usize::MAX), craft: Some(wild) }).is_ok());
        assert!(partial_keys(&g, Built { keep: usize::MAX, keyed: usize::MAX, props: 0, typed: None, craft: Some(start) }).is_ok());
    }

    #[test]
    fn hostile_and_missing_inputs_are_errors_not_panics() {
        let dir = std::env::temp_dir().join(format!("assembly-outline-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(of_capture_dir(&dir).is_err(), "empty folder");
        assert!(of_capture_dir(&dir.join("missing")).is_err());
        std::fs::write(dir.join("spec.json"), b"{not json").unwrap();
        assert!(of_capture_dir(&dir).is_err(), "bad spec and no capture");
        std::fs::write(dir.join("capture.json"), serde_json::to_vec(&json!({"format": "appa-capture-1", "fps": 0, "frames": []})).unwrap()).unwrap();
        assert!(of_capture_dir(&dir).is_err(), "zero fps");
        std::fs::write(dir.join("spec.json"), serde_json::to_vec(&spec(2)).unwrap()).unwrap();
        assert_eq!(of_capture_dir(&dir).unwrap().layers.len(), 3, "a good spec wins");
        let _ = std::fs::remove_dir_all(&dir);
        for v in [
            json!(null),
            json!({"root": 5}),
            json!({"root": "R", "comps": {"R": {"layers": 7}}}),
            json!({"root": "R", "comps": {"R": {"duration": "1/0", "size": ["a"], "layers": [{"in": "x/y", "out": -5, "text": 3, "position": {"keys": [[null], 5, [[1]]]}}]}}}),
        ] {
            let _ = spec_outline(&v);
        }
        for v in [json!({"format": "appa-capture-1", "fps": 30, "frames": [{"items": [{"k": 5}, {"key": "a", "z": "x"}, 7]}, null]}), json!({"format": "x"})] {
            let _ = capture_outline(&v);
        }
        let g = PodcastGraphic { project: "{\"oops\":".into(), comp: 1, title: 0, subtitle: 0 };
        assert!(of_graphic(&g).is_err() && partial(&g, 1).is_err());
        assert_eq!(tidy_keys(vec![f64::NAN, 2.0, 1.0, 1.0004, f64::INFINITY]), [1.0, 2.0]);
    }
}
