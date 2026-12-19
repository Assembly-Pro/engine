//! 3D Scene layers in compositions: commands. One file per lane (Assembly Pro Engine `docs/compose-3d.md`):
//! [`layer`] (layer-model), [`camera`]. (Attach to 3D part and comp textures were removed in V1
//! with the editable 3D editor; code on the `archive/editable-3d-20261114` tag.)

mod camera;
mod code;
mod finish;
mod layer;

use assembly_motion_project::scene3d::Scene3dLayer;
use assembly_motion_project::{ItemId, LayerId, LayerSource};
use serde_json::Value;

use super::{CommandSpec, bad, layer_mut, layer_p};
use crate::{Result, Session};

pub fn specs() -> Vec<CommandSpec> {
    let mut v = layer::specs();
    v.extend(camera::specs());
    v.extend(finish::specs());
    v.extend(code::specs());
    v
}

/// The 3D Scene layer named by `layer` (or the selection) and its comp.
fn scene_layer_p(s: &Session, p: &Value, cmd: &str) -> Result<(ItemId, LayerId)> {
    let (cid, lid) = layer_p(s, p, cmd)?;
    let is_scene = s.project.comp(cid).and_then(|c| c.layer(lid)).is_some_and(|l| matches!(l.source, LayerSource::Scene3d(_)));
    if !is_scene {
        return Err(bad(cmd, "not a 3D Scene layer"));
    }
    Ok((cid, lid))
}

/// Edit a 3D Scene layer's settings (one undo step).
fn edit_scene(s: &mut Session, p: &Value, cmd: &str, label: &str, f: impl FnOnce(&mut Scene3dLayer) -> Result<()>) -> Result<LayerId> {
    let (cid, lid) = scene_layer_p(s, p, cmd)?;
    s.edit(label, None, |proj, _| {
        let LayerSource::Scene3d(scene) = &mut layer_mut(proj, cid, lid)?.source else { return Err(bad(cmd, "not a 3D Scene layer")) };
        f(scene)
    })?;
    Ok(lid)
}
