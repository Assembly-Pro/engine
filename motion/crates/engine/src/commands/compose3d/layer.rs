//! Layer ▸ New ▸ 3D Scene (lane: layer-model).

use assembly_motion_project::LayerSource;
use assembly_motion_project::build;
use assembly_motion_project::scene3d::Scene3dLayer;
use serde_json::{Value, json};

use crate::commands::layer::insert_layer;
use crate::commands::{CommandSpec, bad, comp_id, f_p, has_comp, str_p};
use crate::{EngineError, Result, Session, cmd};

/// Largest scene document accepted (serialized bytes).
const MAX_SCENE_BYTES: usize = 16_000_000;

fn new_scene3d(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "layer.newScene3d";
    let cid = comp_id(s, p)?;
    let scene = p.get("scene").filter(|v| v.is_object()).ok_or_else(|| bad(CMD, "`scene` must be the host's scene document (an object)"))?;
    if serde_json::to_string(scene).map_or(true, |t| t.len() > MAX_SCENE_BYTES) {
        return Err(bad(CMD, "scene exceeds 16 MB"));
    }
    let comp = s.project.comp(cid).ok_or(EngineError::NoComp)?.clone();
    let name = str_p(p, "name").unwrap_or("3D Scene").to_string();
    // The scene's own length (a scene copied from a longer or shorter 3D clip); default and
    // longest: the comp's.
    let duration = match p.get("duration") {
        None | Some(Value::Null) => None,
        Some(_) => Some(
            f_p(p, "duration")
                .filter(|d| d.is_finite() && *d > 0.0 && *d <= comp.duration.seconds())
                .map(assembly_motion_time::Tick::from_seconds_f64)
                .ok_or_else(|| bad(CMD, "`duration` is seconds, more than 0 and at most the comp's length"))?,
        ),
    };
    let source = LayerSource::Scene3d(Box::new(Scene3dLayer::new(scene.clone())));
    let id = s.edit("New 3D Scene Layer", None, |proj, st| {
        let l = build::layer(proj, &comp, &name, source, (comp.width, comp.height), duration);
        insert_layer(proj, st, cid, l)
    })?;
    Ok(json!({"layer": id.0}))
}

pub(super) fn specs() -> Vec<CommandSpec> {
    vec![cmd!(
        "layer.newScene3d",
        "3D Scene Layer",
        [],
        None,
        "{scene: the host's scene document (in Assembly Pro a 3D clip's scene; use compose3d.addSceneLayer there), name?, duration? seconds (default: the comp's), comp?} a comp-sized layer showing the scene; returns layer",
        has_comp,
        new_scene3d
    )]
}
