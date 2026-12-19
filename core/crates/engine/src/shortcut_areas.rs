//! Per-area key styles (Settings ▸ Keyboard). The keyboard has two areas: **Editing** (timeline,
//! monitors, project; no graphic layer selected) and **Motion graphics** (a graphic layer
//! selected). Each area uses one style:
//!
//! - **Standard Editing**: the editing keys (the active shortcut set's ordinary bindings).
//! - **Motion Graphics**: the graphic-layer keys (`motion.*` bindings). In the Editing area only
//!   the motion keys with an editing meaning apply ([`MOTION_IN_EDITING`]); every other key keeps
//!   its Standard Editing meaning.
//! - **Mix**: the area's default style, with single keys taken from the other style.
//!
//! Defaults are today's behaviour: Editing = Standard Editing, Motion graphics = Motion Graphics.
//! The styles are saved with the shortcut set (`active.json` and every custom preset), so a
//! named profile carries its area styles along with its remaps.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum KeyArea {
    Editing,
    Motion,
}

impl KeyArea {
    pub fn from_name(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().replace([' ', '_', '-'], "").as_str() {
            "editing" => Some(KeyArea::Editing),
            "motion" | "motiongraphics" => Some(KeyArea::Motion),
            _ => None,
        }
    }
    /// The style this area starts with.
    pub fn default_style(self) -> KeyStyle {
        match self {
            KeyArea::Editing => KeyStyle::Standard,
            KeyArea::Motion => KeyStyle::Motion,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum KeyStyle {
    #[default]
    Standard,
    Motion,
    Mix,
}

impl KeyStyle {
    pub fn from_name(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().replace([' ', '_', '-'], "").as_str() {
            "standard" | "standardediting" => Some(KeyStyle::Standard),
            "motion" | "motiongraphics" => Some(KeyStyle::Motion),
            "mix" => Some(KeyStyle::Mix),
            _ => None,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            KeyStyle::Standard => "Standard Editing",
            KeyStyle::Motion => "Motion Graphics",
            KeyStyle::Mix => "Mix",
        }
    }
}

/// The area styles of a shortcut set. Missing in older files: today's behaviour.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AreaStyles {
    pub editing: KeyStyle,
    pub motion: KeyStyle,
    /// Mix: keys (canonical chords) the Editing area takes from Motion Graphics.
    pub editing_mix: Vec<String>,
    /// Mix: keys the Motion graphics area takes from Standard Editing.
    pub motion_mix: Vec<String>,
}

impl Default for AreaStyles {
    fn default() -> Self {
        AreaStyles { editing: KeyStyle::Standard, motion: KeyStyle::Motion, editing_mix: Vec::new(), motion_mix: Vec::new() }
    }
}

impl AreaStyles {
    pub fn style(&self, a: KeyArea) -> KeyStyle {
        match a {
            KeyArea::Editing => self.editing,
            KeyArea::Motion => self.motion,
        }
    }
    pub fn style_mut(&mut self, a: KeyArea) -> &mut KeyStyle {
        match a {
            KeyArea::Editing => &mut self.editing,
            KeyArea::Motion => &mut self.motion,
        }
    }
    /// Keys a Mix area takes from the other style.
    pub fn mix(&self, a: KeyArea) -> &Vec<String> {
        match a {
            KeyArea::Editing => &self.editing_mix,
            KeyArea::Motion => &self.motion_mix,
        }
    }
    pub fn mix_mut(&mut self, a: KeyArea) -> &mut Vec<String> {
        match a {
            KeyArea::Editing => &mut self.editing_mix,
            KeyArea::Motion => &mut self.motion_mix,
        }
    }
    /// Whether the key (canonical chord) has its Motion Graphics meaning in area `a`.
    pub fn motion_meaning(&self, a: KeyArea, keys: &str) -> bool {
        let borrowed = self.mix(a).iter().any(|k| k == keys);
        match (self.style(a), a) {
            (KeyStyle::Standard, _) => false,
            (KeyStyle::Motion, _) => true,
            (KeyStyle::Mix, KeyArea::Editing) => borrowed,
            (KeyStyle::Mix, KeyArea::Motion) => !borrowed,
        }
    }
}

/// Motion Graphics keys that have a meaning in editing: graphic-layer command → the editing
/// command it becomes with no layer selected (time navigation, In/Out, split, select, nudge).
/// Motion keys not listed (layer transforms, keyframes, tools…) keep the Standard Editing meaning.
pub const MOTION_IN_EDITING: &[(&str, &str)] = &[
    ("motion.compStart", "playhead.start"),
    ("motion.compEnd", "playhead.end"),
    ("motion.previousFrame", "playhead.stepBack"),
    ("motion.nextFrame", "playhead.stepForward"),
    ("motion.previousFrameArrow", "playhead.stepBack"),
    ("motion.nextFrameArrow", "playhead.stepForward"),
    ("motion.goIn", "playhead.selectedClipStart"),
    ("motion.goOut", "playhead.selectedClipEnd"),
    ("motion.workAreaStart", "markers.markIn"),
    ("motion.workAreaEnd", "markers.markOut"),
    ("motion.workAreaBegin", "markers.goToIn"),
    ("motion.workAreaLastFrame", "markers.goToOut"),
    ("motion.previousKey", "playhead.prevEdit"),
    ("motion.nextKey", "playhead.nextEdit"),
    ("motion.split", "sequence.addEdit"),
    ("motion.deselectLayers", "edit.deselectAll"),
    ("motion.selectPreviousLayer", "timeline.selectPrevClip"),
    ("motion.selectNextLayer", "timeline.selectNextClip"),
    ("motion.moveEarlier", "timeline.nudgeLeft"),
    ("motion.moveLater", "timeline.nudgeRight"),
];

/// The editing command a Motion Graphics key runs in the Editing area.
pub fn editing_equivalent(motion_command: &str) -> Option<&'static str> {
    MOTION_IN_EDITING.iter().find(|(m, _)| *m == motion_command).map(|(_, e)| *e)
}
