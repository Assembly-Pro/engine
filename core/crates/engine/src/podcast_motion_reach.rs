//! Motion commands opened to the embedded graphic wrapper (and so to Assistant proposals) on top of
//! the original `ALLOWED` audit. Same rules: project edits only, no files, scripts, renders or
//! detached undo; each runs in the wrapper's one-Undo batch and its native `params` contract
//! (unknown keys rejected by `execute_checked`).
//!
//! Left out on purpose: template import/export and render/frame saves (files), caret-level text
//! editing (`layer.setText` ranges cover it), vertex selection moves (no explicit lock target),
//! camera solve (analysis jobs), 3D models and primitives (focus links are in `ALLOWED`, `camera` lock-checked),
//! roto, paint and puppet (drawing; graphics stay deterministic).
pub(crate) const MOTION_REACH: &[&str] = &[
    // Keyframes and properties
    "keys.easyEaseIn",
    "keys.easyEaseOut",
    "keys.setSpatialTangents",
    "keys.selectAll",
    "keys.wiggle",
    "keys.smooth",
    "prop.convertExpressionToKeyframes",
    "layer.setTransform",
    // Property groups (masks, effects, styles, shape items, text animators)
    "prop.renameGroup",
    "prop.setGroupEnabled",
    "prop.removeGroup",
    "prop.duplicateGroup",
    "prop.moveGroup",
    // Text
    "layer.applyTextPreset",
    "text.removeAllAnimators",
    // Layer styles
    "layer.style.add",
    "layer.style.remove",
    "layer.style.removeAll",
    "layer.style.innerShadow",
    "layer.style.outerGlow",
    "layer.style.innerGlow",
    "layer.style.bevelEmboss",
    "layer.style.satin",
    "layer.style.colorOverlay",
    "layer.style.gradientOverlay",
    "layer.style.stroke",
    "layer.style.globalLight",
    // Shape strokes
    "shape.dashes.add",
    "shape.dashes.remove",
    "shape.stroke.taper",
    "shape.stroke.wave",
    // Masks
    "mask.addVertex",
    "mask.setVertex",
    "mask.insertVertex",
    "mask.convertVertex",
    "mask.setClosed",
    "mask.remove",
    "mask.removeAll",
    "mask.featherPoint.add",
    "mask.featherPoint.set",
    "mask.featherPoint.remove",
    "layer.mask.shape",
    "layer.mask.set",
    "layer.mask.mode",
    "layer.mask.invert",
    "layer.mask.reset",
    "layer.mask.motionBlur",
    "layer.mask.featherFalloff",
    // Template controls (no template files)
    "essential.setPrimary",
    "essential.setName",
    "essential.addProperty",
    "essential.addMirror",
    "essential.linkProperty",
    "essential.unlinkProperty",
    "essential.addMedia",
    "essential.addGroup",
    "essential.addComment",
    "essential.rename",
    "essential.remove",
    "essential.move",
    "essential.set",
    "essential.pushToComp",
    "essential.revert",
    // Camera and 3D basics
    "camera.orbit",
    "camera.pan",
    "camera.dolly",
    "camera.orbitNull",
    "layer.autoOrient",
    // Markers
    "comp.addMarker",
    "layer.addMarker",
];
