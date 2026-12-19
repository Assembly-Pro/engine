//! Scene introspection and property overrides for Three.js scripts.
//!
//! Spec (with examples): `crates/script-engine/docs/scene-introspection.md`. The JS half is `vendor/appa/scene.js`,
//! which the host installs after setup when the script draws through the `webgpu` canvas. It wraps
//! `Renderer.prototype.render`, so scripts need no changes.
//!
//! **Shot camera:** the camera passed to the script's last `renderer.render(scene, camera)` call
//! in a frame (calls whose first argument is not a `THREE.Scene`, e.g. post-processing quads,
//! are ignored).
//!
//! **Outline** (`Engine::scene_outline`, JSON shape of [`SceneOutline`]):
//! ```json
//! { "shot_camera": "<id>",
//!   "objects": [ { "id": "<id>", "name": "Box", "kind": "mesh", "three_type": "Mesh",
//!     "parent": "<id>|null", "children": ["<id>"],
//!     "position": [x,y,z], "rotation": [x,y,z], "scale": [x,y,z], "visible": true,
//!     "materials": [ { "three_type": "MeshStandardMaterial", "color": "#3366ff",
//!       "roughness": 0.5, "metalness": 0.1, "opacity": 1, "emissive": "#000000", "has_map": false } ],
//!     "light": null, "camera": null } ] }
//! ```
//! HTML labels (`CSS2DObject` / `CSS3DObject`) also carry `"label": {"renderer": "css2d",
//! "text": "...", "class_name": "..."}` (see [`LabelInfo`]).
//! Objects are listed depth-first from the scene root; the shot camera is appended when it is
//! not part of the scene graph. Values are the script's own values for that frame (overrides
//! are not reflected). Rotation is Euler radians in the object's rotation order; colors are
//! sRGB `#rrggbb`.
//!
//! **Overrides** (`Engine::set_overrides`, JSON shape of [`Overrides`]):
//! ```json
//! { "overrides": [
//!   { "id": "<id>", "property": "material.color", "value": "#ff0000" },
//!   { "id": "<id>", "property": "position", "keys": [[0, [0,0,0]], [30, [1,0,0]]], "ease": "ease_in_out" } ] }
//! ```
//! Each override has exactly one of `value` (constant) or `keys` (`[frame, value]` pairs, frames
//! strictly increasing). Before the first key the first value holds, after the last key the last.
//! `ease` is `linear` (default) or `ease_in_out` (smoothstep `3t^2 - 2t^3`). Colors interpolate
//! per sRGB channel; `visible` steps (holds the earlier key). Overrides are applied inside each
//! `renderer.render` call, after the script's `render(frame)` ran, and undone right after the
//! draw, so the scene object graph never keeps them and rendering stays a function of the frame.

use deno_core::{OpState, op2};
use deno_error::JsErrorBox;

pub use assembly_scene::{CameraInfo, Ease, LabelInfo, LightInfo, MaterialInfo, ObjectKind, Override, Overrides, Property, SceneObject, SceneOutline, Value};
pub use assembly_scene::{FreeCamera, Overlay, PickHit};

use crate::Engine;

// ---------------------------------------------------------------- engine API + ops

struct OutlineOut(String);

impl Engine {
    /// Run the script's `render(frame)` without drawing and describe the scene it rendered.
    pub fn scene_outline(&mut self, frame: u32) -> Result<SceneOutline, String> {
        let what = format!("scene outline at frame {frame}");
        self.describe_frame(frame, |run| format!("__appaHost.outline({frame}, {run})"), &what)?;
        let json = self.rt.op_state().borrow_mut().try_take::<OutlineOut>().map(|o| o.0).ok_or_else(|| format!("{what}: no outline produced"))?;
        serde_json::from_str(&json).map_err(|e| format!("{what}: bad outline: {e}"))
    }

    /// The camera depth of frame `frame` (+ `sub`, as [`Self::render_at`]) for the composition
    /// camera's depth of field: one little-endian `f32` per pixel in the frame's bytes, the distance
    /// in front of the drawing camera along its view axis in scene units, 0 where nothing was drawn.
    pub fn render_depth(&mut self, frame: u32, sub: f64) -> Result<crate::Frame, String> {
        if frame >= self.cfg.duration_frames {
            return Err(format!("failed at frame {frame}: frame is outside the clip (0..{})", self.cfg.duration_frames));
        }
        let what = format!("depth at frame {frame}");
        let sub = if self.is_sequential() || !sub.is_finite() { 0.0 } else { sub.clamp(0.0, 0.999_999) };
        self.describe_frame(frame, |run| format!("__appaHost.depth({frame}, {sub}, {run})"), &what)?;
        let out = self.rt.op_state().borrow_mut().try_take::<crate::FrameOut>();
        out.and_then(|f| f.0).ok_or_else(|| format!("{what}: no depth produced"))
    }

    /// Draw through the editor's free camera (None = the shot camera).
    pub fn set_view(&mut self, view: Option<FreeCamera>) -> Result<(), String> {
        let json = serde_json::to_string(&view).map_err(|e| e.to_string())?;
        self.run(format!("__appaHost.setView({json:?})"), self.cfg.frame_limit, "failed to set the view camera")
    }

    /// The front-most object under (`x`, `y`) (fractions from the top-left) at `frame`.
    pub fn pick(&mut self, frame: u32, x: f64, y: f64) -> Result<Option<PickHit>, String> {
        let what = format!("pick at frame {frame}");
        self.describe_frame(frame, |run| format!("__appaHost.pick({frame}, {x}, {y}, {run})"), &what)?;
        let json = self.rt.op_state().borrow_mut().try_take::<OutlineOut>().map(|o| o.0).ok_or_else(|| format!("{what}: no result"))?;
        serde_json::from_str(&json).map_err(|e| format!("{what}: bad result: {e}"))
    }

    /// Frame `n` as data (`vendor/appa/scene.js` snapshot): every object's animatable values, and
    /// with `scene` the whole scene as `ObjectLoader` JSON. For converting code scenes.
    pub fn scene_snapshot(&mut self, frame: u32, scene: bool) -> Result<serde_json::Value, String> {
        let what = format!("scene snapshot at frame {frame}");
        self.describe_frame(frame, |run| format!("__appaHost.snapshot({frame}, {scene}, {run})"), &what)?;
        let json = self.rt.op_state().borrow_mut().try_take::<OutlineOut>().map(|o| o.0).ok_or_else(|| format!("{what}: no result"))?;
        serde_json::from_str(&json).map_err(|e| format!("{what}: bad result: {e}"))
    }

    /// Replace all overrides. They apply from the next rendered frame on.
    pub fn set_overrides(&mut self, overrides: Overrides) -> Result<(), String> {
        overrides.validate()?;
        self.rt.op_state().borrow_mut().put(overrides);
        Ok(())
    }
}

#[op2]
#[string]
pub(crate) fn op_appa_scene_overrides(state: &mut OpState, frame: u32) -> Result<String, JsErrorBox> {
    let list = state.try_borrow::<Overrides>().map(|o| o.resolve(frame)).unwrap_or_default();
    serde_json::to_string(&list).map_err(|e| JsErrorBox::generic(format!("overrides: {e}")))
}

#[op2(fast)]
pub(crate) fn op_appa_scene_put(state: &mut OpState, #[string] json: String) {
    state.put(OutlineOut(json));
}
