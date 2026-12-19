//! 3D Scene layers in compositions (lane: layer-model, `docs/compose-3d.md`).
//!
//! - `compose3d.addSceneLayer` adds a comp-sized 3D Scene layer to a motion graphic: a new code
//!   scene (bundled template or code, like `scene3d.add`) or a copy of a 3D scene already in the
//!   project. The scene is an editing engine [`Scene3d`] stored in the layer (the motion engine keeps it as
//!   opaque JSON), so duplicating the layer duplicates the scene.
//! - [`SceneRef`] lets the scene commands (`scene3d.setControl`, `code.*`, ...) edit either a
//!   project 3D scene item (`item`) or a layer's scene (`item` = the graphic + `layer` +
//!   `compPath?`). Every layer edit decodes the graphic, changes the scene and stores the graphic
//!   again inside the caller's `Session::edit` (one Undo).
//! - A layer holding a scene from the removed 3D editor stays in the graphic and draws the
//!   failure placeholder ([`check_layers`] lets it through).

use std::borrow::Cow;

use assembly_motion_engine as ec;
use assembly_project::{ItemId, Project, Scene3d, SceneSource};
use assembly_time::{FrameRate, Tick};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, bad, clip_p, has_seq, item_p, str_p};
use crate::{EngineError, Result, Session};

pub(crate) const ADD: &str = "compose3d.addSceneLayer";

/// A 3D Scene layer of a motion graphic: the graphic's project item, the root-to-child
/// composition path (layer ids of precomp layers, empty = the root comp) and the layer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SceneLayer {
    pub graphic: ItemId,
    pub comp_path: Vec<u64>,
    pub layer: u64,
}

/// What a 3D scene command edits: a project 3D scene item, or the scene of a 3D Scene layer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SceneRef {
    Item(ItemId),
    Layer(SceneLayer),
}

impl SceneRef {
    /// `item` (a 3D scene item), or `item` (the graphic) + `layer` (+ `compPath`).
    pub(crate) fn from_params(p: &Value, cmd: &str) -> Result<Self> {
        let item = item_p(p, "item").ok_or_else(|| bad(cmd, "missing `item` (a 3D scene project item, or the motion graphic of `layer`)"))?;
        let Some(layer) = p.get("layer").filter(|v| !v.is_null()) else { return Ok(SceneRef::Item(item)) };
        let layer = layer.as_u64().ok_or_else(|| bad(cmd, "`layer` must be a 3D Scene layer id"))?;
        Ok(SceneRef::Layer(SceneLayer { graphic: item, comp_path: comp_path(p, cmd)?, layer }))
    }

    /// The project item: the 3D scene item, or the layer's graphic.
    pub fn item(&self) -> ItemId {
        match self {
            SceneRef::Item(i) => *i,
            SceneRef::Layer(l) => l.graphic,
        }
    }

    /// The scene (borrowed for an item, decoded for a layer).
    pub(crate) fn scene<'a>(&self, pr: &'a Project, cmd: &str) -> Result<Cow<'a, Scene3d>> {
        match self {
            SceneRef::Item(i) => crate::scene3d::scene_of(pr, *i).map(Cow::Borrowed).ok_or_else(|| bad(cmd, format!("item {} is not a 3D scene", i.0))),
            SceneRef::Layer(l) => Ok(Cow::Owned(open(pr, l, cmd)?.scene)),
        }
    }

    /// Change the scene with `f` (call inside `Session::edit`). A layer's scene is checked and
    /// stored back into its graphic; nothing changes when `f` or the check fails.
    pub(crate) fn edit<R>(&self, pr: &mut Project, cmd: &str, f: impl FnOnce(&mut Scene3d) -> Result<R>) -> Result<R> {
        match self {
            SceneRef::Item(i) => f(crate::scene3d::scene_mut(pr, *i, cmd)?),
            SceneRef::Layer(l) => {
                let mut sc = open(pr, l, cmd)?.scene;
                let out = f(&mut sc)?;
                store(pr, l, &sc, cmd)?;
                Ok(out)
            }
        }
    }
}

fn comp_path(p: &Value, cmd: &str) -> Result<Vec<u64>> {
    match p.get("compPath") {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(v) => serde_json::from_value(v.clone()).map_err(|_| bad(cmd, "compPath must contain nested layer ids")),
    }
}

/// A layer's scene and how composition time maps to scene time.
#[derive(Clone, Debug, PartialEq)]
pub struct Opened {
    pub scene: Scene3d,
    /// The layer's name.
    pub name: String,
    /// (start, stretch %) of every layer from the root comp down to the scene layer.
    chain: Vec<(Tick, f64)>,
}

impl Opened {
    /// Scene (layer) time at root composition time `root` (the reference motion graphics app layer time: start
    /// offset, then stretch; time remapping is not followed).
    pub fn layer_time(&self, root: Tick) -> Tick {
        self.chain.iter().fold(root, |t, (start, stretch)| {
            let d = t - *start;
            let x = d.0 as f64 * 100.0 / stretch;
            if x.is_finite() { Tick(x.clamp(-(Tick::MAX.0 as f64), Tick::MAX.0 as f64) as i64) } else { Tick::ZERO }
        })
    }

    /// Root composition time of scene (layer) time `t`: the inverse of [`Self::layer_time`].
    pub fn root_time(&self, t: Tick) -> Tick {
        self.chain.iter().rev().fold(t, |t, (start, stretch)| {
            let x = t.0 as f64 * stretch / 100.0;
            let x = if x.is_finite() { Tick(x.clamp(-(Tick::MAX.0 as f64), Tick::MAX.0 as f64) as i64) } else { Tick::ZERO };
            Tick(x.0.saturating_add(start.0))
        })
    }
}

/// Decode `l`'s graphic and find the 3D Scene layer (validated scene).
pub fn open(pr: &Project, l: &SceneLayer, cmd: &str) -> Result<Opened> {
    let g = pr.podcast_graphics.get(&l.graphic).ok_or_else(|| bad(cmd, format!("item {} is not a motion graphic", l.graphic.0)))?;
    let project = crate::podcast_composition::decode(&g.project, g.comp)?;
    let (comp, _) = crate::podcast_composition::resolve_path(&project, g.comp, &l.comp_path, Tick::ZERO)?;
    let mut chain = Vec::new();
    let mut at = ec::project::ItemId(g.comp);
    for id in &l.comp_path {
        let layer = project.comp(at).and_then(|c| c.layer(ec::project::LayerId(*id))).ok_or_else(|| bad(cmd, "missing nested composition layer"))?;
        chain.push((Tick(layer.start_time.0), layer.stretch));
        let ec::project::LayerSource::Comp { item } = layer.source else { return Err(bad(cmd, "compPath must follow composition layers")) };
        at = item;
    }
    let c = project.comp(ec::project::ItemId(comp)).ok_or_else(|| bad(cmd, format!("no layer {}", l.layer)))?;
    let layer = c.layer(ec::project::LayerId(l.layer)).ok_or_else(|| bad(cmd, format!("no layer {}", l.layer)))?;
    // A code layer opens as the embedded script scene it runs as (code-layer-2d).
    let scene = match &layer.source {
        ec::project::LayerSource::Scene3d(sl) => scene_of_layer(sl, cmd)?,
        ec::project::LayerSource::Code(code) => super::code_layer::scene_of_layer(code, c, layer).map_err(|e| bad(cmd, format!("code layer: {e}")))?,
        _ => return Err(bad(cmd, format!("layer {} is not a 3D Scene layer", l.layer))),
    };
    chain.push((Tick(layer.start_time.0), layer.stretch));
    Ok(Opened { scene, name: layer.name.clone(), chain })
}

/// Whether a 3D Scene layer holds a scene made with the removed 3D editor (`{"source": {"structured": ...}}`).
fn removed_editable(sl: &ec::project::scene3d::Scene3dLayer) -> bool {
    sl.scene.get("source").is_some_and(|s| s.get("structured").is_some())
}

/// The editing engine scene a 3D Scene layer holds, checked like a project scene.
pub(crate) fn scene_of_layer(sl: &ec::project::scene3d::Scene3dLayer, cmd: &str) -> Result<Scene3d> {
    let mut sc: Scene3d = serde::Deserialize::deserialize(&*sl.scene).map_err(|e| bad(cmd, format!("3D Scene layer: {e}")))?;
    super::code_layer::fill_schema(&mut sc);
    sc.check().map_err(|e| bad(cmd, format!("3D Scene layer: {e}")))?;
    Ok(sc)
}

/// Store `sc` as `l`'s scene (checked), keeping the graphic's metadata.
fn store(pr: &mut Project, l: &SceneLayer, sc: &Scene3d, cmd: &str) -> Result<()> {
    sc.check().map_err(|e| bad(cmd, e))?;
    let doc = serde_json::to_value(sc).map_err(|e| EngineError::Other(e.to_string()))?;
    update(pr, l, cmd, |source| match source {
        ec::project::LayerSource::Scene3d(sl) => {
            sl.scene = std::sync::Arc::new(doc);
            Ok(())
        }
        ec::project::LayerSource::Code(code) => super::code_layer::write(code, sc).map_err(|e| bad(cmd, e)),
        _ => Err(bad(cmd, "not a 3D Scene layer")),
    })
}

/// Change `l`'s layer source with `f` and store the graphic again, keeping its metadata.
pub(crate) fn update(pr: &mut Project, l: &SceneLayer, cmd: &str, f: impl FnOnce(&mut ec::project::LayerSource) -> Result<()>) -> Result<()> {
    let g = pr.podcast_graphics.get(&l.graphic).ok_or_else(|| bad(cmd, "missing motion graphic"))?;
    let mut project = crate::podcast_composition::decode(&g.project, g.comp)?;
    let (comp, _) = crate::podcast_composition::resolve_path(&project, g.comp, &l.comp_path, Tick::ZERO)?;
    let layer = project
        .comp_mut(ec::project::ItemId(comp))
        .and_then(|c| c.layer_mut(ec::project::LayerId(l.layer)))
        .ok_or_else(|| bad(cmd, "missing 3D Scene layer"))?;
    f(&mut layer.source)?;
    let raw = project.to_file_json().map_err(|e| bad(cmd, e.to_string()))?;
    crate::podcast_composition::decode(&raw, g.comp)?;
    let mut g = g.clone();
    g.project = crate::podcast_scene::preserve_metadata(&g, &raw)?.into();
    pr.podcast_graphics.insert(l.graphic, g);
    Ok(())
}

/// The scene a new layer shows: `scene` / `clip` (a copy of a project 3D scene), `code` or
/// `example` (a bundled template, default `flythrough`), sized to the comp (`w` x `h`, `rate`, `frames`).
fn new_scene(s: &Session, p: &Value, w: u32, h: u32, rate: FrameRate, frames: u32) -> Result<(Scene3d, String)> {
    let from = item_p(p, "scene").or_else(|| clip_p(p, "clip").and_then(|c| s.active_sequence()?.find_item(c).map(|(_, it)| it.item)));
    let given = [str_p(p, "code").is_some(), str_p(p, "example").is_some(), from.is_some()];
    if given.iter().filter(|g| **g).count() > 1 {
        return Err(bad(ADD, "give only one of `scene`/`clip`, `code` or `example`"));
    }
    if let Some(id) = from {
        // A copy of a 3D clip's scene keeps its length and frame rate; it fills the comp.
        let mut sc = crate::scene3d::scene_of(&s.project, id).cloned().ok_or_else(|| bad(ADD, format!("item {} is not a 3D scene", id.0)))?;
        (sc.width, sc.height) = (w, h);
        let name = s.project.item(id).map(|i| i.name.clone()).unwrap_or_else(|| "3D Scene".into());
        return Ok((sc, name));
    }
    let (source, assets, name) = if let Some(code) = str_p(p, "code") {
        (SceneSource::Embedded { code: code.to_string() }, String::new(), "3D Scene".to_string())
    } else {
        let ex = str_p(p, "example").unwrap_or("flythrough");
        let (code, assets) = crate::scene3d_chat::example(ADD, ex)?;
        (SceneSource::Embedded { code: code.to_string() }, assets.unwrap_or_default(), ex.to_string())
    };
    Ok((Scene3d::new(source, assets, w, h, rate, frames), name))
}

fn add(s: &mut Session, p: &Value) -> Result<Value> {
    let item = crate::podcast_graphics::target(s, p)?;
    let mut graphic = s.project.podcast_graphics.get(&item).cloned().ok_or_else(|| bad(ADD, "missing graphic"))?;
    let mut work = crate::podcast_graphics::load(&graphic)?;
    let path = comp_path(p, ADD)?;
    let (comp, _) = crate::podcast_composition::resolve_path(&work.project, graphic.comp, &path, Tick::ZERO)?;
    let c = work.project.comp(ec::project::ItemId(comp)).ok_or_else(|| bad(ADD, "missing composition"))?;
    let rate = FrameRate::new(c.frame_rate.num, c.frame_rate.den);
    let frames = u32::try_from(rate.sane().frame_at(Tick(c.duration.0)).max(1)).unwrap_or(1).min(assembly_project::SCENE3D_MAX_FRAMES);
    let comp_seconds = c.duration.seconds();
    let (sc, default_name) = new_scene(s, p, c.width, c.height, rate, frames)?;
    sc.check().map_err(|e| bad(ADD, e))?;
    let name = str_p(p, "name").map(str::trim).filter(|n| !n.is_empty()).unwrap_or(&default_name);
    if name.len() > 240 {
        return Err(bad(ADD, "name is too long"));
    }
    let seconds = sc.rate.sane().tick_of(i64::from(sc.duration_frames)).seconds().min(comp_seconds);
    let doc = serde_json::to_value(&sc).map_err(|e| EngineError::Other(e.to_string()))?;
    work.open_comp(ec::project::ItemId(comp));
    let r = work.execute_checked("layer.newScene3d", json!({"scene": doc, "name": name, "duration": seconds})).map_err(|e| bad(ADD, e.to_string()))?;
    crate::podcast_graphics::save(&mut graphic, &work)?;
    s.edit("New 3D Scene Layer", |project, _| {
        project.podcast_graphics.insert(item, graphic);
        Ok(())
    })?;
    Ok(json!({"item": item.0, "layer": r["layer"], "compPath": path}))
}

pub(super) fn commands() -> Vec<CommandSpec> {
    vec![CommandSpec {
        id: ADD,
        label: "Add 3D Scene Layer",
        menu: &[],
        shortcut: None,
        params: "{item? motion graphic (default selected), compPath? root-to-child layer ids, scene? 3D scene project item | clip? 3D scene clip (a copy of its scene) | example? (flythrough, the default|turntable) | code? (a Three.js clip script, like scene3d.add), name?} adds a comp-sized 3D Scene layer on top of the composition; returns item, layer, compPath. The scene is sealed: change it by rewriting its code",
        enabled: has_seq,
        run: add,
        journal: true,
    }]
}

/// Decode guard: every 3D Scene layer of a graphic holds a valid the editing engine scene, or a scene from
/// the removed 3D editor (kept as data; it draws the failure placeholder).
pub(crate) fn check_layers(p: &ec::project::Project) -> Result<()> {
    for (_, c) in p.comps() {
        for l in &c.layers {
            match &l.source {
                ec::project::LayerSource::Scene3d(sl) if !removed_editable(sl) => {
                    scene_of_layer(sl, "podcast.graphic.command")?;
                }
                ec::project::LayerSource::Code(code) => {
                    super::code_layer::scene_of_layer(code, c, l).map_err(|e| bad("podcast.graphic.command", format!("code layer \"{}\": {e}", l.name)))?;
                }
                _ => {}
            }
        }
    }
    Ok(())
}

/// What the motion timeline and Effect Controls show for a 3D Scene layer (`scene3d` on each
/// layer of `podcast.graphic.inspect`); null for other layers.
pub(crate) fn snapshot(l: &ec::project::Layer) -> Value {
    let ec::project::LayerSource::Scene3d(sl) = &l.source else { return Value::Null };
    let sc: Option<Scene3d> = serde::Deserialize::deserialize(&*sl.scene).ok();
    json!({
        "useCompCamera": sl.use_comp_camera,
        "frames": sc.as_ref().map(|s| s.duration_frames),
        "fps": sc.as_ref().map(|s| s.rate.sane().as_f64()),
    })
}
