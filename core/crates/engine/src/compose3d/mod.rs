//! 3D Scene layers inside motion graphics compositions (`docs/compose-3d.md`). One file per lane:
//! [`layer`] (layer-model), [`render_bridge`] (render-bridge), [`shorthand`] (timeline 3D clip →
//! composition), [`code_layer`] (2D code layers), [`code_effects`] (their guide, examples and audio input). The comp camera edit is a motion engine command
//! run through `podcast.graphic.command` (see `ALLOWED` in `podcast_composition.rs`). Labels
//! attached to 3D parts, comp textures and the 3D composition guide were removed with the
//! editable 3D editor (V2; code on the `archive/editable-3d-20261114` tag).

pub(crate) mod code_effects;
pub(crate) mod code_layer;
pub mod layer;
pub(crate) mod render_bridge;
pub(crate) mod shorthand;

use crate::commands::CommandSpec;

pub fn commands() -> Vec<CommandSpec> {
    let mut v = layer::commands();
    v.extend(shorthand::commands());
    v.extend(code_layer::commands());
    v.extend(code_effects::commands());
    v
}

#[cfg(test)]
mod camera_tests;
#[cfg(all(test, unix))]
mod finish_tests;
#[cfg(test)]
mod tests;
