//! Use composition camera (lane: camera).

use serde_json::{Value, json};

use super::edit_scene;
use crate::commands::{CommandSpec, b_p, bad, has_layers};
use crate::{Result, Session, cmd};

fn use_comp_camera(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "layer.scene3d.useCompCamera";
    let on = b_p(p, "on").ok_or_else(|| bad(CMD, "`on` must be true or false"))?;
    let label = if on { "Use Composition Camera" } else { "Use Scene Camera" };
    let lid = edit_scene(s, p, CMD, label, |scene| {
        scene.use_comp_camera = on;
        Ok(())
    })?;
    Ok(json!({"layer": lid.0, "useCompCamera": on}))
}

pub(super) fn specs() -> Vec<CommandSpec> {
    vec![cmd!(
        "layer.scene3d.useCompCamera",
        "Use Composition Camera",
        [],
        None,
        "{layer? 3D Scene layer (default selected), on: bool} draw the scene through the comp's active camera (true) or its own shot camera (false)",
        has_layers,
        use_comp_camera
    )]
}
