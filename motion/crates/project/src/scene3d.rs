//! 3D Scene layers (lane: layer-model; contracts in Assembly Pro Engine's `docs/compose-3d.md`).
//!
//! A [`LayerSource::Scene3d`](crate::LayerSource::Scene3d) layer shows a 3D scene rendered by the
//! host (in Assembly Pro: Assembly Pro Engine's Three.js scene helper). The motion engine never interprets the
//! scene itself: [`Scene3dLayer::scene`] is the host's scene document, kept as opaque JSON (in
//! Assembly Pro Engine it is a serialized `assembly_project::Scene3d`, the same data a timeline 3D clip
//! holds). Time offset and trim are the layer's own `start_time`, `in_point` and `out_point`,
//! like any other layer (layer time 0 = scene frame 0).
//!
//! V1 keeps 3D code clips only: labels attached to 3D parts and compositions as material
//! textures were removed with the editable 3D editor (V2; code on the
//! `archive/editable-3d-20261114` tag). Files that still hold `attach` / `textures` open; those
//! fields are ignored but kept unchanged on save (like structured scenes in Assembly Pro Engine).

use std::sync::Arc;

use serde::{Deserialize, Serialize};

/// What a 3D Scene layer shows (the payload of `LayerSource::Scene3d`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Scene3dLayer {
    /// The host's scene document (opaque here). Shared so undo snapshots don't copy it.
    pub scene: Arc<serde_json::Value>,
    /// Draw through the comp's active camera instead of the scene's own shot camera, so
    /// industry-standard 3D layers and the scene move as one world. Layers still stack in
    /// layer order (no per-pixel depth mixing in v1).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub use_comp_camera: bool,
    /// Compositions used as material textures (editable-3D era, V2): kept unchanged as data and
    /// ignored in V1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub textures: Option<serde_json::Value>,
}

impl Scene3dLayer {
    pub fn new(scene: serde_json::Value) -> Self {
        Scene3dLayer { scene: Arc::new(scene), use_comp_camera: false, textures: None }
    }
}
