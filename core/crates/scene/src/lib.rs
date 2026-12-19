//! 3D scene clips, app side (pure Rust; never links V8).
//!
//! - [`helper`]: the client of `appa-scene-helper`, the separate process that runs Three.js
//!   scripts in V8 + WebGPU (`crates/script-engine`). Locate it with [`HelperConfig::locate`],
//!   start it with [`SceneHelper::start`], then `load` / `frame` / `outline` / `set_overrides`.
//! - [`SceneOutline`] / [`Overrides`]: typed scene introspection and property overrides, shared
//!   with the helper.
//!
//! Contracts: `docs/scene3d.md`. (Editable structured scenes were removed with the 3D editor;
//! V2, code on the `archive/editable-3d-20261114` tag.)

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable))]

pub mod helper;
mod scene;
pub mod status;

pub use helper::{
    Frame, FreeCamera, HelperConfig, Overlay, PROTOCOL, Pass, PickHit, RawVideo, SceneError, SceneHelper, SceneLoad, SelfTest, VERSION, embedded_script,
    helper_exe, self_test, vendor_dir,
};
pub use scene::{
    CameraInfo, Ease, LabelInfo, LightInfo, MaterialInfo, ObjectKind, Override, Overrides, Property, Resolved, SceneObject, SceneOutline, Value, ViewMatrices,
};
