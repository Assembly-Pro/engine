//! Scene alternatives (2026-11-30, lane SCENES): one stretch of a sequence carries two or more alternatives
//! (A, B …) for the user to compare in place; everything outside the stretch is shared.
//!
//! Data model ("swap in place"): the ACTIVE option's clips are the real clips on the timeline (so playback, render,
//! export and every edit command just work); each inactive option is stored here as a snapshot of the stretch: per
//! track, its clips and transitions with times relative to the stretch start. Switching snapshots the live stretch
//! into the active option, clears it, ripples the rest of the sequence by the length difference, and places the
//! other option's clips (fresh clip ids). Keep = switch + forget the group. The engine side is
//! `assembly_engine::scene_alternatives`.

use assembly_time::Tick;
use serde::{Deserialize, Serialize};

use crate::{Caption, ClipId, TrackId, TrackItem, Transition};

/// One option's material on one track, times relative to the group's start.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct OptionTrack {
    pub track: TrackId,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<TrackItem>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub transitions: Vec<Transition>,
}

/// One option's captions on one caption track, times relative to the group's start.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct OptionCaptions {
    pub track: TrackId,
    pub captions: Vec<Caption>,
}

/// One alternative for the stretch.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct SceneOption {
    pub id: u64,
    /// "A", "B", … (or a short name Chat gave it).
    pub label: String,
    /// What this option is ("clouds", "clear sky"), shown on hover and in Chat.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    /// Length of the stretch with this option in it.
    pub duration: Tick,
    /// The option's material. Empty for the active option (its material is on the timeline).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tracks: Vec<OptionTrack>,
    /// The option's captions (cut at the stretch ends like clips). Empty for the active option.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub captions: Vec<OptionCaptions>,
}

/// A stretch of the sequence with alternatives.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct SceneAlternatives {
    pub id: u64,
    pub name: String,
    /// Where the stretch starts (refreshed from `first` when edits before it moved it).
    pub start: Tick,
    pub options: Vec<SceneOption>,
    /// Index into `options` of the option on the timeline.
    pub active: usize,
    /// The first live clip of the stretch and its offset from `start`: follows ripple edits before the stretch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first: Option<(ClipId, Tick)>,
    /// The last-ending live clip of the stretch and the gap from its end to the stretch end: follows ripple edits inside.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last: Option<(ClipId, Tick)>,
}

impl SceneAlternatives {
    pub fn active_option(&self) -> Option<&SceneOption> {
        self.options.get(self.active)
    }
    /// The stretch end with the active option in it (as last stored).
    pub fn end(&self) -> Tick {
        Tick(self.start.0.saturating_add(self.active_option().map_or(0, |o| o.duration.0)))
    }
}
