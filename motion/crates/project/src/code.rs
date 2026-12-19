//! Code layers: a script the host renders every frame (in Assembly Pro: Assembly Pro Engine's sandboxed
//! script helper, a Canvas-2D or Three.js clip script, `CLIP-CONTRACT.md`). Like a 3D Scene
//! layer (see [`crate::scene3d`]) the motion engine never runs the script: it keeps the text, the
//! controls the host reported and the user's values, and asks the host for pixels. A code layer
//! is comp-sized and transparent; layer time 0 = script frame 0.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Shortest `why` a new code layer takes: a few words naming what the layers and effects can't do.
pub const MIN_WHY_CHARS: usize = 12;

/// What a code layer shows (the payload of `LayerSource::Code`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct CodeLayer {
    /// The script (an ES module).
    pub code: String,
    /// The script's declared controls as last reported by the host (name -> spec; null = unknown).
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub controls_schema: serde_json::Value,
    /// Control values set by the user, in the host's format (Assembly Pro Engine `SceneControl`:
    /// `{value, keys?: [[frame, value]], ease?}`, frames = layer frames at the comp's rate).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub controls: BTreeMap<String, serde_json::Value>,
    /// Why this is code and not regular layers (the engine-first rule: code only for what the
    /// motion graphics tools can't do). Shown in Properties; empty on layers made before the rule.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub why: String,
    /// Absolute folder the script may read files from (fonts, images: `fetch`, `FontFace` urls,
    /// `assets.read`); empty = none. The host checks it like footage paths.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub assets: String,
}

impl CodeLayer {
    pub fn new(code: impl Into<String>) -> Self {
        CodeLayer { code: code.into(), controls_schema: serde_json::Value::Null, controls: BTreeMap::new(), why: String::new(), assets: String::new() }
    }
}
