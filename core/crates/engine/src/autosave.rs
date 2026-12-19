//! Auto-save ring + crash-recovery journal, and the preferences that drive them.
//!
//! **Auto Save** (the reference editor behaviour, Preferences ▸ Auto Save): every *interval* minutes, if the
//! project changed since the last auto-save, a copy is written to the `Auto-Save` folder next to the
//! project as `<name>-YYYY-MM-DD_HH-MM-SS.assembly`, keeping at most *Maximum Project Versions* files.
//! Optionally the project file itself is saved too.
//!
//! **Recovery journal** (Assembly Pro Engine addition): while the project has unsaved changes, a snapshot is
//! written to `<data dir>/Recovery/<session>/snapshot.assembly` shortly after each change (debounced,
//! and at least every *N* seconds while edits keep coming). Each running app holds an OS lock on
//! `<session>/lock`; when the process dies (crash, `kill -9`, power cut) the lock is released, so on
//! the next launch any session directory whose lock can be taken and that holds a snapshot is a
//! recovery candidate ("Recover unsaved changes from <time>?").
//!
//! **Threading.** The UI thread only hands the worker an `Arc<Project>` (the immutable snapshot the
//! engine already keeps for undo) — a pointer copy and a channel send. Serialization and all file
//! I/O happen on the worker thread, so neither ever stalls the UI.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use assembly_format::autosave as names;
use assembly_project::{ItemId, Project};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::settings;

// ------------------------------------------------------------------ preferences

/// Preferences ▸ Auto Save.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AutoSavePrefs {
    /// "Automatically save projects".
    pub enabled: bool,
    /// "Automatically Save Every: N minute(s)".
    pub interval_minutes: u32,
    /// "Maximum Project Versions".
    pub max_versions: u32,
    /// "Auto Save also saves the current project(s)".
    pub save_current_project: bool,
    /// Keep a crash-recovery journal of unsaved changes.
    pub recovery_journal: bool,
    /// Longest time (s) unsaved changes may stay out of the journal while edits keep coming.
    pub recovery_interval_seconds: u32,
}

impl Default for AutoSavePrefs {
    fn default() -> Self {
        Self { enabled: true, interval_minutes: 5, max_versions: 20, save_current_project: false, recovery_journal: true, recovery_interval_seconds: 5 }
    }
}

impl AutoSavePrefs {
    fn clamp(&mut self) {
        self.interval_minutes = self.interval_minutes.clamp(1, 1440);
        self.max_versions = self.max_versions.clamp(1, 1000);
        self.recovery_interval_seconds = self.recovery_interval_seconds.clamp(1, 600);
    }
}

/// Settings ▸ Playback.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PlaybackPrefs {
    /// "Preroll: N seconds" (Play Around, trim-mode loop playback).
    pub preroll_seconds: f64,
    /// "Postroll: N seconds".
    pub postroll_seconds: f64,
    /// "Step forward/back many: N frames" (Shift+Right / Shift+Left).
    pub step_many_frames: u32,
    pub pause_encoder_queue: bool,
    pub enable_transmit: bool,
    pub disable_video_in_background: bool,
    /// Draft decoding while playing at 1/2 resolution or lower: H.264 non-reference pictures
    /// skip deblocking (faster; those frames are approximate). Never used for exports, renders or
    /// a paused frame. Off by default.
    pub draft_decode: bool,
    /// "Hardware decoding": `auto` (default: the system's hardware decoder for streams it
    /// supports, e.g. VideoToolbox H.264 / HEVC on macOS, falling back to Assembly Pro Engine's own decoder)
    /// or `off` (always Assembly Pro Engine's own decoders). Media already open keeps its decoder until it
    /// is reopened.
    pub hardware_decoding: String,
}

impl Default for PlaybackPrefs {
    fn default() -> Self {
        Self {
            preroll_seconds: 3.0,
            postroll_seconds: 2.0,
            step_many_frames: 5,
            pause_encoder_queue: true,
            enable_transmit: false,
            disable_video_in_background: true,
            draft_decode: false,
            hardware_decoding: "auto".into(),
        }
    }
}

/// Settings ▸ Trim.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TrimPrefs {
    /// "Large Trim Offset: N frames" (Trim Forward/Backward Many, the Trim Monitor's ±N buttons).
    pub large_trim_offset: u32,
    /// The audio Large Trim Offset (audio time units).
    pub large_trim_offset_audio: u32,
    /// "Allow Selection tool to choose Roll and Ripple trims without modifier key".
    pub selection_tool_roll_ripple: bool,
    pub tool_changes_trim_type: bool,
    pub shift_overlapping_clips: bool,
    pub ripple_adds_edits: bool,
    /// "Playhead position determines trim monitor loop playback" (else the edit point does).
    pub playhead_determines_loop: bool,
    pub dynamic_ripple_updates: bool,
}

impl Default for TrimPrefs {
    fn default() -> Self {
        Self {
            large_trim_offset: 5,
            large_trim_offset_audio: 100,
            selection_tool_roll_ripple: false,
            tool_changes_trim_type: true,
            shift_overlapping_clips: false,
            ripple_adds_edits: false,
            playhead_determines_loop: false,
            dynamic_ripple_updates: true,
        }
    }
}

/// User preferences (persisted as JSON in the per-user data directory). Keys are dotted camelCase
/// paths: `autoSave.enabled`, `autoSave.intervalMinutes`, `playback.prerollSeconds`, …
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Preferences {
    /// File layout version ([`crate::settings::PREFS_VERSION`]); older files are migrated on load.
    pub version: u32,
    pub general: settings::GeneralPrefs,
    pub appearance: settings::AppearancePrefs,
    pub audio: AudioPrefs,
    pub audio_hardware: settings::AudioHardwarePrefs,
    pub auto_save: AutoSavePrefs,
    pub color: settings::ColorPrefs,
    pub graphics: settings::GraphicsPrefs,
    pub labels: settings::LabelPrefs,
    pub media: MediaPrefs,
    pub media_analysis: settings::MediaAnalysisPrefs,
    pub media_cache: settings::MediaCachePrefs,
    pub memory: settings::MemoryPrefs,
    pub playback: PlaybackPrefs,
    pub plugins: settings::PluginPrefs,
    pub timeline: settings::TimelinePrefs,
    pub trim: TrimPrefs,
    pub essential_sound: EssentialSoundPrefs,
    pub guides: GuidePrefs,
    /// Voice-Over Record Settings (timeline track header ▸ right-click the microphone).
    pub voice_over: crate::voiceover::VoiceOverPrefs,
    /// Project panel: view, List view columns and sort, view presets, Freeform options.
    pub project_panel: crate::project_panel::ProjectPanelPrefs,
    /// Media Browser: Favorites, recent directories, file types, view, columns.
    pub media_browser: crate::media_browser::MediaBrowserPrefs,
    /// Settings ▸ AI: Anthropic credentials and model for in-app AI authoring.
    pub ai: AiPrefs,
    /// Settings ▸ Updates & Crash Reports (the desktop app's updater: apps/assembly-pro/src/update.rs).
    pub updates: settings::UpdatePrefs,
    /// New Sequence ▸ Save Preset: the user's own sequence presets (EXP-087).
    pub sequence_presets: Vec<UserSequencePreset>,
    /// New Sequence: the preset (built-in or own) picked last time; the dialog opens on it
    /// (the reference editor). Empty = the first built-in preset.
    pub last_sequence_preset: String,
    /// Create Proxies ▸ Save Preset: the user's own proxy presets (PRJ-022).
    pub proxy_presets: Vec<UserProxyPreset>,
    /// Window ▸ Workspaces: saved panel layouts by workspace name (the UI's dock tree as JSON),
    /// and the user's own workspaces in creation order.
    pub workspace_layouts: std::collections::BTreeMap<String, serde_json::Value>,
    pub custom_workspaces: Vec<String>,
    /// The workspace and panel arrangement at the last quit (saved or not), restored at launch
    /// when the app opens in that workspace (EXP-063).
    pub last_layout: Option<(String, serde_json::Value)>,
    /// Each workspace's live arrangement (the reference editor keeps a workspace's unsaved changes while you
    /// switch away and back, and across relaunch; only Reset to Saved Layout drops them).
    pub live_layouts: std::collections::BTreeMap<String, serde_json::Value>,
    /// Edit Workspaces: the order of the header's workspace list (names not listed follow in
    /// their default order) and the workspaces it hides ("Do Not Show"; Window ▸ still lists them).
    pub workspace_order: Vec<String>,
    pub hidden_workspaces: Vec<String>,
    /// The header's workspace switcher (PNL-WS-002): "label" (the current name beside the
    /// Workspaces icon), "tabs" (a tab per shown workspace) or "icon" (the icon alone).
    pub workspace_header: String,
    /// The Program monitor's comment column is collapsed (ui-egui panels/revisions.rs).
    pub comments_collapsed: bool,
    /// Sketch boards (ui-egui review_panel.rs): the board's shape, `sequence` (the open sequence's, the default),
    /// `16:9`, `9:16`, `1:1` or `4:5`; and whether the board opens expanded over the editor (else over the Program).
    pub sketch_aspect: String,
    pub sketch_expanded: bool,
    /// View ▸ LARP Mode: replay assistant edits as a cosmetic show on the timeline (ui-egui larp.rs).
    /// Off = false; on = Silent, or Loud when [`Self::larp_loud`] is set too.
    pub larp_mode: bool,
    /// View ▸ LARP Mode ▸ Loud: the replay plays its interface sounds (ui-egui larp_sound.rs). Only
    /// meaningful with `larp_mode` on; older preference files without it load as Silent.
    pub larp_loud: bool,
    /// How fast the LARP replay plays, as a multiple of Slow (Settings ▸ General ▸ LARP speed; View ▸ LARP Mode ▸
    /// Slow / Normal / Fast / Faster / Slower): 1.0, the default, plays every action at a pace a viewer can follow;
    /// [`LARP_SPEED_MIN`]–[`LARP_SPEED_MAX`]. Files from before it (`larpSpeed`: "slow" / "normal" / "fast") migrate to
    /// the presets ([`larp_speed_preset`], settings::migrate); hostile values clamp ([`larp_speed_x`]).
    pub larp_speed_x: f32,
}

/// The LARP speed range (`larpSpeedX`) and its presets: Slow 1×, Normal 2×, Fast [`LARP_SPEED_FAST`]× (the multiplier
/// at which a typical edit's show is as long as the original 6–16 s Fast show; ui-egui larp_ghost.rs).
pub const LARP_SPEED_MIN: f32 = 0.25;
pub const LARP_SPEED_MAX: f32 = 100.0;
pub const LARP_SPEED_SLOW: f32 = 1.0;
pub const LARP_SPEED_NORMAL: f32 = 2.0;
pub const LARP_SPEED_FAST: f32 = 4.0;

/// A LARP speed multiplier made safe: NaN is Slow, anything else clamps into [`LARP_SPEED_MIN`]–[`LARP_SPEED_MAX`]
/// (zero and negatives to the slowest, infinities and huge values to the fastest).
pub fn larp_speed_x(x: f32) -> f32 {
    if x.is_nan() { LARP_SPEED_SLOW } else { x.clamp(LARP_SPEED_MIN, LARP_SPEED_MAX) }
}

/// The multiplier an old `larpSpeed` preset name stands for ("slow", "normal", "fast"; any case); None for anything else.
pub fn larp_speed_preset(name: &str) -> Option<f32> {
    match name.trim().to_ascii_lowercase().as_str() {
        "slow" => Some(LARP_SPEED_SLOW),
        "normal" => Some(LARP_SPEED_NORMAL),
        "fast" => Some(LARP_SPEED_FAST),
        _ => None,
    }
}

/// A user sequence preset: name, description, the settings and the track counts.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UserSequencePreset {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub settings: assembly_project::SequenceSettings,
    pub video: u32,
    pub audio: u32,
}

/// A user proxy preset: a built-in format/size preset plus the custom width and watermark.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UserProxyPreset {
    pub name: String,
    pub preset: String,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub watermark: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            version: settings::PREFS_VERSION,
            general: Default::default(),
            appearance: Default::default(),
            audio: Default::default(),
            audio_hardware: Default::default(),
            auto_save: Default::default(),
            color: Default::default(),
            graphics: Default::default(),
            labels: Default::default(),
            media: Default::default(),
            media_analysis: Default::default(),
            media_cache: Default::default(),
            memory: Default::default(),
            playback: Default::default(),
            plugins: Default::default(),
            timeline: Default::default(),
            trim: Default::default(),
            essential_sound: Default::default(),
            guides: Default::default(),
            voice_over: Default::default(),
            project_panel: Default::default(),
            media_browser: Default::default(),
            ai: Default::default(),
            updates: Default::default(),
            sequence_presets: Vec::new(),
            last_sequence_preset: String::new(),
            proxy_presets: Vec::new(),
            workspace_layouts: Default::default(),
            custom_workspaces: Vec::new(),
            last_layout: None,
            live_layouts: Default::default(),
            workspace_order: Vec::new(),
            hidden_workspaces: Vec::new(),
            workspace_header: "label".into(),
            comments_collapsed: false,
            sketch_aspect: "sequence".into(),
            sketch_expanded: false,
            larp_mode: false,
            larp_loud: false,
            larp_speed_x: LARP_SPEED_SLOW,
        }
    }
}

/// Settings ▸ AI: credentials and model used by in-app AI authoring (the Anthropic API).
/// The `ANTHROPIC_API_KEY` environment variable overrides `anthropic_api_key` at call time.
/// `Debug` deliberately redacts the keys so they can never leak through a `{:?}` of the preferences.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AiPrefs {
    /// Who answers AI requests: `claude` / `codex` (the signed-in CLI on this Mac — the dev
    /// path until real sign-in lands) or `api` (the Anthropic API key below).
    pub provider: String,
    pub anthropic_api_key: String,
    /// Settings ▸ AI ▸ Transcription (Deepgram) key: the user's own key for turning review voice
    /// commentary into notes (`review.voice.notes`). `DEEPGRAM_API_KEY` overrides it at call time.
    pub deepgram_api_key: String,
    pub model: String,
    pub max_tokens: u32,
    /// When the assistant asks before acting: `each` step, `big` changes (default) or `auto` ("Just do it").
    /// Exports and deletions always ask regardless (the gate in `ui-egui` workflows_preview/assistant_guard.rs).
    pub approval: String,
    /// The assistant switches to the workspace that matches a sequence's shape when a project opens or the
    /// sequence changes kind (ui-egui workflows_preview/assistant-workspaces.js). On by default.
    pub auto_workspace: bool,
}

impl Default for AiPrefs {
    fn default() -> Self {
        Self {
            provider: "claude".into(),
            anthropic_api_key: String::new(),
            deepgram_api_key: String::new(),
            model: "claude-opus-5-5".into(),
            max_tokens: 32000,
            approval: "big".into(),
            auto_workspace: true,
        }
    }
}

/// How a command answer shows an API key that is set ([`Preferences::shown`]).
pub const SHOWN_KEY: &str = "<set>";

impl std::fmt::Debug for AiPrefs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AiPrefs")
            .field("provider", &self.provider)
            .field("anthropicApiKey", &if self.anthropic_api_key.is_empty() { "<unset>" } else { "<redacted>" })
            .field("deepgramApiKey", &if self.deepgram_api_key.is_empty() { "<unset>" } else { "<redacted>" })
            .field("model", &self.model)
            .field("maxTokens", &self.max_tokens)
            .field("approval", &self.approval)
            .field("autoWorkspace", &self.auto_workspace)
            .finish()
    }
}

/// View ▸ Guide Templates: guide sets saved from the Program Monitor.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GuidePrefs {
    pub templates: Vec<GuideTemplate>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct GuideTemplate {
    pub name: String,
    pub guides: Vec<Guide>,
}

/// A monitor guide: a vertical line at x = `position` or a horizontal line at y = `position`
/// (frame pixels).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Guide {
    pub vertical: bool,
    pub position: f64,
}

/// Settings ▸ Media.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MediaPrefs {
    /// "Indeterminate Media Timebase": the frame rate of stills (`29.97df`, `25`, …).
    pub indeterminate_timebase: String,
    /// "Timecode": `useMediaSource` | `generate`.
    pub timecode: String,
    /// "Frame Count": `startAt0` | `startAt1` | `timecodeConversion`.
    pub frame_count: String,
    /// "Default Media Scaling": `none` | `scaleToFrameSize` | `setToFrameSize`.
    pub default_media_scaling: String,
    pub write_xmp_id: bool,
    pub validate_content_credentials: bool,
    pub write_clip_markers_to_xmp: bool,
    pub enable_xmp_linking: bool,
    pub include_captions_on_import: bool,
    /// "Enable proxies": playback and monitors read attached proxies (the monitors' Toggle
    /// Proxies button). Export always uses full-resolution media.
    pub enable_proxies: bool,
    /// "Make proxies on import" (smart import, `crate::proxies::smart_import`): `auto` (footage
    /// that won't play smoothly on this machine), `always` (every video) or `off` (the default:
    /// proxies are never automatic, Chat suggests them for heavy footage; product decision, 2026-11-28).
    pub proxy_mode: String,
    pub allow_duplicate_media: bool,
    pub create_folder_for_imported_projects: bool,
    pub auto_hide_dependent_clips: bool,
    pub import_image_sequences: bool,
    pub refresh_growing_files: bool,
    pub resume_growing_playback: bool,
    pub growing_refresh_seconds: u32,
    pub hardware_decoding: bool,
    pub prores_hardware_encoding: bool,
    /// Folders the Assistant and workflow steps may import media from (`media.importApproved`).
    /// The open project's own folder is approved without being listed.
    pub approved_import_folders: Vec<String>,
}

impl Default for MediaPrefs {
    fn default() -> Self {
        Self {
            indeterminate_timebase: "29.97df".into(),
            timecode: "useMediaSource".into(),
            frame_count: "startAt0".into(),
            default_media_scaling: "none".into(),
            write_xmp_id: false,
            validate_content_credentials: true,
            write_clip_markers_to_xmp: false,
            enable_xmp_linking: false,
            include_captions_on_import: true,
            enable_proxies: false,
            proxy_mode: "off".into(),
            allow_duplicate_media: false,
            create_folder_for_imported_projects: false,
            auto_hide_dependent_clips: false,
            import_image_sequences: false,
            refresh_growing_files: true,
            resume_growing_playback: false,
            growing_refresh_seconds: 60,
            hardware_decoding: true,
            prores_hardware_encoding: true,
            approved_import_folders: Vec::new(),
        }
    }
}

/// Sound cleanup: user presets saved from the panel (built-in presets live in
/// `assembly_project::essential`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EssentialSoundPrefs {
    pub user_presets: Vec<UserSoundPreset>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UserSoundPreset {
    pub name: String,
    pub settings: assembly_project::SoundCleanup,
}

/// Preferences ▸ Audio (the mixer-automation part) and the Track Mixer panel-menu toggle.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AudioPrefs {
    /// "Automatch Time" (s): how long Touch takes to return to the existing automation.
    pub automatch_time: f64,
    /// "Large Volume Adjustment" (dB) for the Increase/Decrease Clip Volume Many commands.
    pub large_volume_adjustment: f64,
    /// Automation Keyframe Optimization: "Linear keyframe thinning".
    pub linear_keyframe_thinning: bool,
    /// "Minimum time interval thinning".
    pub minimum_time_interval_thinning: bool,
    /// "Minimum time" (ms).
    pub minimum_time_ms: u32,
    /// Track Mixer ▸ "Switch to Touch after Write".
    pub switch_to_touch_after_write: bool,
    /// "5.1 Mixdown Type": `front` | `frontRear` | `frontLfe` | `frontRearLfe`.
    pub mixdown_type: String,
    pub sum_to_mono_in_source: bool,
    pub scrub_audio: bool,
    pub maintain_pitch_shuttling: bool,
    pub mute_input_during_recording: bool,
    pub generate_waveforms_on_import: bool,
    pub multithreaded_waveforms: bool,
    pub render_audio_with_video: bool,
    pub auto_tag_audio_types: bool,
    pub always_override_audio_tags: bool,
    /// "Render Edit in Audition files to": `scratch` | `nextToMedia`.
    pub edit_in_audition_location: String,
    /// Sound cleanup Loudness Auto-Match targets (integrated LUFS) per audio type.
    pub dialogue_target_lufs: f64,
    pub music_target_lufs: f64,
    pub sfx_target_lufs: f64,
    pub ambience_target_lufs: f64,
}

impl Default for AudioPrefs {
    fn default() -> Self {
        Self {
            automatch_time: 1.0,
            large_volume_adjustment: 6.0,
            linear_keyframe_thinning: true,
            minimum_time_interval_thinning: false,
            minimum_time_ms: 20,
            switch_to_touch_after_write: true,
            mixdown_type: "frontRear".into(),
            sum_to_mono_in_source: true,
            scrub_audio: true,
            maintain_pitch_shuttling: true,
            mute_input_during_recording: false,
            generate_waveforms_on_import: true,
            multithreaded_waveforms: false,
            render_audio_with_video: false,
            auto_tag_audio_types: true,
            always_override_audio_tags: false,
            edit_in_audition_location: "nextToMedia".into(),
            dialogue_target_lufs: -23.0,
            music_target_lufs: -25.0,
            sfx_target_lufs: -21.0,
            ambience_target_lufs: -30.0,
        }
    }
}

impl AudioPrefs {
    /// Auto-Match target for an audio type.
    pub fn loudness_target(&self, t: assembly_project::AudioType) -> f64 {
        match t {
            assembly_project::AudioType::Dialogue => self.dialogue_target_lufs,
            assembly_project::AudioType::Music => self.music_target_lufs,
            assembly_project::AudioType::Sfx => self.sfx_target_lufs,
            assembly_project::AudioType::Ambience => self.ambience_target_lufs,
        }
    }
    fn clamp(&mut self) {
        self.automatch_time = if self.automatch_time.is_finite() { self.automatch_time.clamp(0.0, 30.0) } else { 1.0 };
        self.large_volume_adjustment = if self.large_volume_adjustment.is_finite() { self.large_volume_adjustment.clamp(0.0, 96.0) } else { 6.0 };
        self.minimum_time_ms = self.minimum_time_ms.clamp(1, 10_000);
        for (v, d) in [
            (&mut self.dialogue_target_lufs, -23.0),
            (&mut self.music_target_lufs, -25.0),
            (&mut self.sfx_target_lufs, -21.0),
            (&mut self.ambience_target_lufs, -30.0),
        ] {
            *v = if v.is_finite() { v.clamp(-60.0, 0.0) } else { d };
        }
    }
}

impl Preferences {
    fn clamp(&mut self) {
        self.auto_save.clamp();
        self.audio.clamp();
        let secs = |v: f64| if v.is_finite() { v.clamp(0.0, 60.0) } else { 0.0 };
        self.playback.preroll_seconds = secs(self.playback.preroll_seconds);
        self.playback.postroll_seconds = secs(self.playback.postroll_seconds);
        self.trim.large_trim_offset = self.trim.large_trim_offset.clamp(1, 1000);
        self.labels.sanitize_labels();
        self.larp_speed_x = larp_speed_x(self.larp_speed_x);
        self.version = settings::PREFS_VERSION;
    }

    /// Parse a preferences document: migrate older layouts, repair values against the schema.
    pub fn from_value(mut v: Value) -> Self {
        settings::migrate(&mut v);
        settings::sanitize(&mut v, &Self::default().to_value());
        let mut p: Preferences = serde_json::from_value(v).unwrap_or_default();
        p.clamp();
        p
    }

    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or_default()
    }

    /// All leaf keys (`autoSave.enabled`, …).
    pub fn keys(&self) -> Vec<String> {
        fn walk(prefix: &str, v: &Value, out: &mut Vec<String>) {
            match v {
                Value::Object(m) => {
                    for (k, c) in m {
                        walk(&if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") }, c, out);
                    }
                }
                _ => out.push(prefix.to_string()),
            }
        }
        let mut out = Vec::new();
        walk("", &self.to_value(), &mut out);
        out
    }

    /// The preferences as command answers show them: the two API keys only say whether they are set
    /// (`"<set>"` / `""`), never the key itself.
    pub fn shown(&self) -> Self {
        let mut p = self.clone();
        for k in [&mut p.ai.anthropic_api_key, &mut p.ai.deepgram_api_key] {
            if !k.is_empty() {
                *k = SHOWN_KEY.into();
            }
        }
        p
    }

    pub fn get(&self, key: &str) -> Option<Value> {
        let v = self.to_value();
        key.split('.').try_fold(&v, |v, k| v.get(k)).cloned()
    }

    /// Set one key (type-checked against the schema, values clamped to their ranges).
    pub fn set(&mut self, key: &str, value: Value) -> Result<(), String> {
        // an answer's "<set>" sent back (prefs.get then prefs.set values=...) keeps the key as it is
        if matches!(key, "ai.anthropicApiKey" | "ai.deepgramApiKey") && value == SHOWN_KEY {
            return Ok(());
        }
        let mut v = self.to_value();
        let mut slot = &mut v;
        for k in key.split('.') {
            slot = slot.get_mut(k).ok_or_else(|| format!("unknown preference `{key}`"))?;
        }
        if slot.is_object() {
            return Err(format!("`{key}` is a group; set one of its keys"));
        }
        settings::validate(key, &value)?;
        let value = match (&*slot, value) {
            // Numeric choices (buffer size, sample rate) arrive as strings from the dialog.
            (Value::Number(_), Value::String(t)) if t.parse::<u64>().is_ok() => Value::from(t.parse::<u64>().unwrap_or_default()),
            // Accept 5.0 for integer prefs (agents often send floats).
            (Value::Number(n), Value::Number(m)) if n.is_u64() && !m.is_u64() => {
                Value::from(m.as_f64().filter(|f| f.is_finite() && *f >= 0.0).ok_or_else(|| format!("`{key}` must be a non-negative number"))?.round() as u64)
            }
            (_, v) => v,
        };
        *slot = value;
        let _: Preferences = serde_json::from_value(v.clone()).map_err(|e| format!("`{key}`: {e}"))?;
        settings::sanitize(&mut v, &Self::default().to_value());
        let mut p: Preferences = serde_json::from_value(v).map_err(|e| format!("`{key}`: {e}"))?;
        p.clamp();
        *self = p;
        Ok(())
    }

    pub fn load(path: &Path) -> Self {
        fs::read(path).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).map(Self::from_value).unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(d) = path.parent() {
            fs::create_dir_all(d)?;
        }
        assembly_format::atomic_write(path, &serde_json::to_vec_pretty(self).unwrap_or_default())
    }
}

/// The per-user data directory (`ASSEMBLY_DATA_DIR` overrides; the old `FILMCRAFT_DATA_DIR` still works): // rename-keep
/// macOS `~/Library/Application Support/Assembly Pro Engine`, Windows `%APPDATA%\Assembly Pro Engine`,
/// elsewhere `$XDG_DATA_HOME/assembly-pro-engine` or `~/.local/share/assembly-pro-engine`.
/// Builds before the rename used a folder named after the old engine name; while the new folder does not
/// exist and the old one does, the old one is used as is (never moved or deleted).
pub fn default_data_dir() -> Option<PathBuf> {
    data_dir_for(std::env::consts::OS, |k| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from), |p| p.is_dir())
}

fn data_dir_for(os: &str, env: impl Fn(&str) -> Option<PathBuf>, exists: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    if let Some(d) = env("ASSEMBLY_DATA_DIR").or_else(|| env(LEGACY_DATA_DIR_ENV)) {
        return Some(d);
    }
    let (new, old) = match os {
        "macos" => {
            let base = env("HOME")?.join("Library/Application Support");
            (base.join("Assembly Pro Engine"), base.join(LEGACY_DATA_DIR_NAME))
        }
        "windows" => {
            let base = env("APPDATA")?;
            (base.join("Assembly Pro Engine"), base.join(LEGACY_DATA_DIR_NAME))
        }
        _ => {
            let base = env("XDG_DATA_HOME").or_else(|| env("HOME").map(|h| h.join(".local/share")))?;
            (base.join("assembly-pro-engine"), base.join(LEGACY_DATA_DIR_NAME.to_ascii_lowercase()))
        }
    };
    Some(if !exists(&new) && exists(&old) { old } else { new })
}

/// The data folder's name before the rename (still read when the new folder is absent).
const LEGACY_DATA_DIR_NAME: &str = "FilmCraft"; // rename-keep
/// The data folder override's name before the rename (still honoured; `ASSEMBLY_DATA_DIR` wins).
const LEGACY_DATA_DIR_ENV: &str = "FILMCRAFT_DATA_DIR"; // rename-keep

/// The Assembly Pro per-user folder (skills, helpers, models): macOS
/// `~/Library/Application Support/Assembly Pro`, Windows `%APPDATA%\Assembly Pro`,
/// elsewhere `$XDG_DATA_HOME/assembly-pro` or `~/.local/share/assembly-pro`.
pub fn assembly_pro_dir() -> Option<PathBuf> {
    assembly_pro_dir_for(std::env::consts::OS, |k| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from))
}

fn assembly_pro_dir_for(os: &str, env: impl Fn(&str) -> Option<PathBuf>) -> Option<PathBuf> {
    match os {
        "macos" => env("HOME").map(|h| h.join("Library/Application Support/Assembly Pro")),
        "windows" => env("APPDATA").map(|d| d.join("Assembly Pro")),
        _ => env("XDG_DATA_HOME").map(|d| d.join("assembly-pro")).or_else(|| env("HOME").map(|h| h.join(".local/share/assembly-pro"))),
    }
}

pub fn unix_now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

// ------------------------------------------------------------------ recovery candidates

/// Snapshot meta written next to `snapshot.assembly`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct JournalMeta {
    pub pid: u32,
    pub started_unix: i64,
    pub saved_unix: i64,
    pub revision: u64,
    pub project_name: String,
    pub project_path: Option<String>,
    pub generator: String,
    pub bytes: usize,
    /// True when the app was closed normally while changes were unsaved (no crash).
    pub clean_exit: bool,
}

/// Unsaved changes left behind by a session that is no longer running.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryCandidate {
    /// Session directory name (pass to `file.recover {id}`).
    pub id: String,
    #[serde(skip)]
    pub dir: PathBuf,
    #[serde(flatten)]
    pub meta: JournalMeta,
}

const SNAPSHOT: &str = "snapshot.assembly";
const META: &str = "session.json";
const LOCK: &str = "lock";

pub fn recovery_root(data_dir: &Path) -> PathBuf {
    data_dir.join("Recovery")
}

/// Is the session directory's lock free (owner gone)?
fn lock_is_stale(dir: &Path) -> bool {
    let Ok(f) = File::options().read(true).write(true).open(dir.join(LOCK)) else { return true };
    match f.try_lock() {
        Ok(()) => true,
        Err(fs::TryLockError::WouldBlock) => false,
        // Locking unsupported on this file system: fall back to the meta's pid being gone is not
        // knowable portably, so treat as stale (the snapshot is offered, never deleted silently).
        Err(fs::TryLockError::Error(_)) => true,
    }
}

/// Find snapshots of sessions that are no longer running. Stale session directories without a
/// snapshot (nothing unsaved) are removed. A committed snapshot can outlive an interrupted metadata
/// write; keep it as a candidate without guessing the original save path. Snapshot validation happens
/// when recovery is requested, so scanning does not load potentially large projects at startup.
/// `skip` is the caller's own session directory.
pub fn scan_candidates(data_dir: &Path, skip: Option<&Path>) -> Vec<RecoveryCandidate> {
    let Ok(rd) = fs::read_dir(recovery_root(data_dir)) else { return Vec::new() };
    let mut out = Vec::new();
    for e in rd.filter_map(|e| e.ok()) {
        let dir = e.path();
        if !dir.is_dir() || Some(dir.as_path()) == skip || !lock_is_stale(&dir) {
            continue;
        }
        let snapshot = dir.join(SNAPSHOT);
        let info = match fs::metadata(&snapshot) {
            Ok(info) if info.is_file() => info,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let _ = fs::remove_dir_all(&dir);
                continue;
            }
            // An inaccessible or unexpected snapshot must not be mistaken for an empty session.
            _ => continue,
        };
        let meta = fs::read(dir.join(META)).ok().and_then(|b| serde_json::from_slice::<JournalMeta>(&b).ok()).unwrap_or_else(|| JournalMeta {
            saved_unix: info.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).unwrap_or(0),
            project_name: "Recovered project".into(),
            bytes: info.len().try_into().unwrap_or_default(),
            ..Default::default()
        });
        out.push(RecoveryCandidate { id: e.file_name().to_string_lossy().into_owned(), dir, meta });
    }
    out.sort_by(|a, b| b.meta.saved_unix.cmp(&a.meta.saved_unix).then(b.id.cmp(&a.id)));
    out
}

/// Load a candidate's snapshot.
pub fn load_candidate(c: &RecoveryCandidate) -> Result<assembly_format::Loaded, String> {
    let b = fs::read(c.dir.join(SNAPSHOT)).map_err(|e| format!("{}: {e}", c.dir.display()))?;
    assembly_format::decode(&b).map_err(|e| e.to_string())
}

pub fn discard_candidate(c: &RecoveryCandidate) -> io::Result<()> {
    fs::remove_dir_all(&c.dir)
}

// ------------------------------------------------------------------ worker

/// Host configuration for [`Persistence::start`].
#[derive(Clone)]
pub struct AutosaveConfig {
    pub data_dir: PathBuf,
    /// Local UTC offset (seconds) at a unix time — used for auto-save file names and display.
    pub local_offset: fn(i64) -> i32,
    /// Quiet period after a change before the journal is written.
    pub journal_debounce: Duration,
}

impl AutosaveConfig {
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self { data_dir: data_dir.into(), local_offset: |_| 0, journal_debounce: Duration::from_millis(1000) }
    }
}

/// What the session last told the worker.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Sent {
    pub revision: u64,
    pub saved_revision: u64,
    pub path: Option<String>,
    pub active_sequence: Option<ItemId>,
}

struct Snapshot {
    project: Arc<Project>,
    revision: u64,
    path: Option<String>,
}

enum Msg {
    /// The project has unsaved changes at this revision.
    Dirty(Snapshot),
    /// Nothing unsaved (just saved / opened): drop the journal.
    Clean,
    Prefs(AutoSavePrefs),
    AutoSaveNow(Sender<Result<PathBuf, String>>),
    Flush(Sender<()>),
    PersistChecked {
        revision: u64,
        active_sequence: Option<ItemId>,
        reply: Sender<Result<(), String>>,
    },
    Stop,
}

/// Worker → session notifications.
#[derive(Clone, Debug)]
pub enum WorkerEvent {
    Journaled {
        revision: u64,
        unix: i64,
        serialize_ms: f64,
        write_ms: f64,
        bytes: usize,
    },
    AutoSaved {
        path: PathBuf,
        revision: u64,
        unix: i64,
        serialize_ms: f64,
        write_ms: f64,
        bytes: usize,
    },
    /// "Auto Save also saves the current project" wrote the project file at this revision.
    SavedProject {
        path: String,
        revision: u64,
    },
    Error(String),
}

/// Last activity, for `file.autoSaveStatus` and the UI.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub last_auto_save: Option<String>,
    pub last_auto_save_unix: Option<i64>,
    pub auto_saves_written: u64,
    pub last_journal_unix: Option<i64>,
    pub journaled_revision: u64,
    pub journals_written: u64,
    /// Worker-side cost of the last write (serialize = JSON encode of the snapshot).
    pub last_serialize_ms: f64,
    pub last_write_ms: f64,
    pub last_bytes: usize,
    pub last_error: Option<String>,
}

/// The running auto-save/recovery machinery of one session.
pub struct Persistence {
    pub data_dir: PathBuf,
    pub session_dir: PathBuf,
    pub local_offset: fn(i64) -> i32,
    pub candidates: Vec<RecoveryCandidate>,
    pub status: Status,
    pub(crate) last_sent: Option<Sent>,
    lock: Option<File>,
    tx: Sender<Msg>,
    events: Receiver<WorkerEvent>,
    thread: Option<JoinHandle<()>>,
}

impl Persistence {
    /// Create this session's journal directory (holding its lock), find recovery candidates left by
    /// dead sessions, and start the worker thread.
    pub fn start(cfg: &AutosaveConfig, prefs: AutoSavePrefs) -> io::Result<Self> {
        let root = recovery_root(&cfg.data_dir);
        fs::create_dir_all(&root)?;
        let started = unix_now();
        let pid = std::process::id();
        // Unique even for several sessions in one process within a second (tests, future multi-window).
        static SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let session_dir = root.join(if seq == 0 { format!("{started}-{pid}") } else { format!("{started}-{pid}-{seq}") });
        fs::create_dir_all(&session_dir)?;
        let lock = File::options().create(true).truncate(false).read(true).write(true).open(session_dir.join(LOCK))?;
        // Unsupported locking only weakens stale detection; it must not stop the app.
        let _ = lock.try_lock();
        let candidates = scan_candidates(&cfg.data_dir, Some(&session_dir));
        let (tx, rx) = channel();
        let (etx, events) = channel();
        let mut w = Worker {
            data_dir: cfg.data_dir.clone(),
            session_dir: session_dir.clone(),
            local_offset: cfg.local_offset,
            debounce: cfg.journal_debounce,
            prefs,
            events: etx,
            latest: None,
            journaled: 0,
            journaled_active_sequence: None,
            autosaved: 0,
            autosaved_active_sequence: None,
            first_pending: None,
            last_change: Instant::now(),
            next_autosave: Instant::now(),
            meta: JournalMeta { pid, started_unix: started, generator: assembly_format::generator(), ..Default::default() },
        };
        w.next_autosave = Instant::now() + w.autosave_interval();
        let thread = std::thread::Builder::new().name("assembly-autosave".into()).spawn(move || w.run(rx))?;
        Ok(Self {
            data_dir: cfg.data_dir.clone(),
            session_dir,
            local_offset: cfg.local_offset,
            candidates,
            status: Status::default(),
            last_sent: None,
            lock: Some(lock),
            tx,
            events,
            thread: Some(thread),
        })
    }

    pub(crate) fn send_dirty(&self, project: Arc<Project>, revision: u64, path: Option<String>) {
        let _ = self.tx.send(Msg::Dirty(Snapshot { project, revision, path }));
    }

    pub(crate) fn send_clean(&self) {
        let _ = self.tx.send(Msg::Clean);
    }

    pub fn set_prefs(&self, p: AutoSavePrefs) {
        let _ = self.tx.send(Msg::Prefs(p));
    }

    /// Write any pending journal now and wait for it.
    pub fn flush(&self) {
        let (tx, rx) = channel();
        if self.tx.send(Msg::Flush(tx)).is_ok() {
            let _ = rx.recv_timeout(Duration::from_secs(30));
        }
    }

    /// Confirm a fresh journal write of this exact recovered state, not just worker receipt.
    pub(crate) fn persist_checked(&self, revision: u64, active_sequence: Option<ItemId>) -> Result<(), String> {
        let (reply, rx) = channel();
        self.tx.send(Msg::PersistChecked { revision, active_sequence, reply }).map_err(|_| "recovery worker stopped".to_string())?;
        rx.recv_timeout(Duration::from_secs(30)).map_err(|e| format!("recovery journal acknowledgement failed: {e}"))?
    }

    /// Write an auto-save now (if there are unsaved changes) and wait for the result.
    pub fn auto_save_now(&self) -> Result<Option<PathBuf>, String> {
        let (tx, rx) = channel();
        self.tx.send(Msg::AutoSaveNow(tx)).map_err(|_| "auto-save worker stopped".to_string())?;
        match rx.recv_timeout(Duration::from_secs(60)) {
            Ok(Ok(p)) => Ok(Some(p)),
            Ok(Err(e)) if e.is_empty() => Ok(None),
            Ok(Err(e)) => Err(e),
            Err(_) => Err("auto-save timed out".into()),
        }
    }

    pub fn drain_events(&mut self) -> Vec<WorkerEvent> {
        let ev: Vec<_> = self.events.try_iter().collect();
        for e in &ev {
            match e {
                WorkerEvent::Journaled { revision, unix, serialize_ms, write_ms, bytes } => {
                    self.status.last_journal_unix = Some(*unix);
                    self.status.journaled_revision = *revision;
                    self.status.journals_written += 1;
                    (self.status.last_serialize_ms, self.status.last_write_ms, self.status.last_bytes) = (*serialize_ms, *write_ms, *bytes);
                }
                WorkerEvent::AutoSaved { path, unix, serialize_ms, write_ms, bytes, .. } => {
                    self.status.last_auto_save = Some(path.to_string_lossy().into_owned());
                    self.status.last_auto_save_unix = Some(*unix);
                    self.status.auto_saves_written += 1;
                    (self.status.last_serialize_ms, self.status.last_write_ms, self.status.last_bytes) = (*serialize_ms, *write_ms, *bytes);
                }
                WorkerEvent::SavedProject { .. } => {}
                WorkerEvent::Error(m) => self.status.last_error = Some(m.clone()),
            }
        }
        ev
    }

    /// Stop the worker. A session that still has a journal (closed with unsaved changes) keeps its
    /// directory — marked as a clean exit — so the changes are offered next time; otherwise the
    /// directory is removed.
    pub fn close(mut self) {
        self.flush();
        self.stop_worker();
        let snap = self.session_dir.join(SNAPSHOT);
        self.lock.take();
        if snap.is_file() {
            if let Some(mut m) = fs::read(self.session_dir.join(META)).ok().and_then(|b| serde_json::from_slice::<JournalMeta>(&b).ok()) {
                m.clean_exit = true;
                let _ = assembly_format::atomic_write(&self.session_dir.join(META), &serde_json::to_vec_pretty(&m).unwrap_or_default());
            }
        } else {
            let _ = fs::remove_dir_all(&self.session_dir);
        }
    }

    /// Stop the worker and release the lock *without* cleaning up — what a crash leaves behind.
    #[doc(hidden)]
    pub fn simulate_crash(mut self) {
        self.flush();
        self.stop_worker();
        self.lock.take();
    }

    fn stop_worker(&mut self) {
        let _ = self.tx.send(Msg::Stop);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }

    /// Display form of a unix time in local time.
    pub fn local_time(&self, unix: i64) -> String {
        names::display_time(unix, (self.local_offset)(unix))
    }

    pub fn candidates_json(&self) -> Value {
        Value::Array(
            self.candidates
                .iter()
                .map(|c| {
                    let mut v = serde_json::to_value(c).unwrap_or_default();
                    v["savedAt"] = json!(self.local_time(c.meta.saved_unix));
                    v
                })
                .collect(),
        )
    }
}

impl Drop for Persistence {
    fn drop(&mut self) {
        self.stop_worker();
    }
}

struct Worker {
    data_dir: PathBuf,
    session_dir: PathBuf,
    local_offset: fn(i64) -> i32,
    debounce: Duration,
    prefs: AutoSavePrefs,
    events: Sender<WorkerEvent>,
    /// Newest unsaved state (None = clean).
    latest: Option<Snapshot>,
    /// Revision currently in the journal (0 = none) / last auto-saved revision.
    journaled: u64,
    journaled_active_sequence: Option<ItemId>,
    autosaved: u64,
    autosaved_active_sequence: Option<ItemId>,
    first_pending: Option<Instant>,
    last_change: Instant,
    next_autosave: Instant,
    meta: JournalMeta,
}

impl Worker {
    fn autosave_interval(&self) -> Duration {
        Duration::from_secs(self.prefs.interval_minutes as u64 * 60)
    }

    fn journal_due(&self) -> Option<Instant> {
        let s = self.latest.as_ref()?;
        if !self.prefs.recovery_journal || (s.revision == self.journaled && s.project.last_active_sequence == self.journaled_active_sequence) {
            return None;
        }
        let max = self.first_pending.unwrap_or(self.last_change) + Duration::from_secs(self.prefs.recovery_interval_seconds as u64);
        Some((self.last_change + self.debounce).min(max))
    }

    fn run(mut self, rx: Receiver<Msg>) {
        loop {
            let due = [self.journal_due(), self.prefs.enabled.then_some(self.next_autosave)].into_iter().flatten().min();
            let msg = match due {
                Some(d) => match rx.recv_timeout(d.saturating_duration_since(Instant::now())) {
                    Ok(m) => Some(m),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return,
                },
                None => match rx.recv() {
                    Ok(m) => Some(m),
                    Err(_) => return,
                },
            };
            match msg {
                Some(Msg::Dirty(s)) => {
                    let now = Instant::now();
                    self.first_pending.get_or_insert(now);
                    self.last_change = now;
                    self.latest = Some(s);
                }
                Some(Msg::Clean) => {
                    self.latest = None;
                    self.first_pending = None;
                    self.clear_journal();
                }
                Some(Msg::Prefs(p)) => {
                    let was = self.autosave_interval();
                    let journal_was = self.prefs.recovery_journal;
                    self.prefs = p;
                    if self.autosave_interval() != was {
                        self.next_autosave = Instant::now() + self.autosave_interval();
                    }
                    if journal_was && !self.prefs.recovery_journal {
                        self.clear_journal();
                    }
                }
                Some(Msg::AutoSaveNow(reply)) => {
                    let r = if self.latest.is_some() { self.auto_save() } else { Err(String::new()) };
                    let _ = reply.send(r);
                }
                Some(Msg::Flush(ack)) => {
                    if self.journal_due().is_some() {
                        let _ = self.write_journal();
                    }
                    let _ = ack.send(());
                }
                Some(Msg::PersistChecked { revision, active_sequence, reply }) => {
                    let result = if !self.prefs.recovery_journal {
                        Err("recovery journaling is disabled".into())
                    } else if !self.latest.as_ref().is_some_and(|s| s.revision == revision && s.project.last_active_sequence == active_sequence) {
                        Err("recovery journal state does not match the recovered project".into())
                    } else {
                        self.write_journal()
                    };
                    let _ = reply.send(result);
                }
                Some(Msg::Stop) => return,
                None => {}
            }
            let now = Instant::now();
            if self.journal_due().is_some_and(|d| d <= now) {
                let _ = self.write_journal();
            }
            if self.prefs.enabled && self.next_autosave <= now {
                if self.latest.as_ref().is_some_and(|s| s.revision != self.autosaved || s.project.last_active_sequence != self.autosaved_active_sequence) {
                    let _ = self.auto_save();
                }
                self.next_autosave = now + self.autosave_interval();
            }
        }
    }

    fn error(&self, e: String) {
        log::warn!("auto-save: {e}");
        let _ = self.events.send(WorkerEvent::Error(e));
    }

    fn write_journal(&mut self) -> Result<(), String> {
        let Some(s) = &self.latest else { return Err("nothing to journal".into()) };
        let t0 = Instant::now();
        let bytes = match assembly_format::encode(&s.project, false) {
            Ok(b) => b,
            Err(e) => {
                // Same back-off as a failed write: the last good snapshot stays on disk.
                self.first_pending = Some(Instant::now());
                self.last_change = Instant::now();
                let message = format!("recovery journal: {e}");
                self.error(message.clone());
                return Err(message);
            }
        };
        let serialize_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let t1 = Instant::now();
        let unix = unix_now();
        let mut meta = self.meta.clone();
        meta.saved_unix = unix;
        meta.revision = s.revision;
        meta.project_name = s.project.name.clone();
        meta.project_path = s.path.clone();
        meta.bytes = bytes.len();
        // Snapshot first, then the meta that makes it a candidate.
        let r = assembly_format::atomic_write(&self.session_dir.join(SNAPSHOT), &bytes)
            .and_then(|_| assembly_format::atomic_write(&self.session_dir.join(META), &serde_json::to_vec_pretty(&meta).unwrap_or_default()));
        let write_ms = t1.elapsed().as_secs_f64() * 1000.0;
        match r {
            Ok(()) => {
                self.journaled = s.revision;
                self.journaled_active_sequence = s.project.last_active_sequence;
                self.first_pending = None;
                let _ = self.events.send(WorkerEvent::Journaled { revision: s.revision, unix, serialize_ms, write_ms, bytes: bytes.len() });
                Ok(())
            }
            Err(e) => {
                // Try again at the next interval rather than spinning.
                self.first_pending = Some(Instant::now());
                self.last_change = Instant::now();
                let message = format!("recovery journal: {e}");
                self.error(message.clone());
                Err(message)
            }
        }
    }

    fn clear_journal(&mut self) {
        let _ = fs::remove_file(self.session_dir.join(META));
        let _ = fs::remove_file(self.session_dir.join(SNAPSHOT));
        self.journaled = 0;
        self.journaled_active_sequence = None;
    }

    fn auto_save(&mut self) -> Result<PathBuf, String> {
        let Some(s) = &self.latest else { return Err("nothing to save".into()) };
        let scratch = s.project.settings.scratch.auto_save.clone().filter(|d| !d.is_empty());
        let (dir, name) = match &s.path {
            // Project Settings ▸ Scratch Disks ▸ Project Auto Save
            Some(p) if scratch.is_some() => {
                let p = Path::new(p);
                (
                    PathBuf::from(scratch.clone().unwrap_or_default()),
                    p.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| s.project.name.clone()),
                )
            }
            Some(p) => {
                let p = Path::new(p);
                (names::auto_save_dir(p), p.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| s.project.name.clone()))
            }
            None => (self.data_dir.join(names::AUTO_SAVE_DIR), s.project.name.clone()),
        };
        let t0 = Instant::now();
        let bytes = match assembly_format::encode(&s.project, false) {
            Ok(b) => b,
            Err(e) => {
                let m = format!("auto-save: {e}");
                self.error(m.clone());
                return Err(m);
            }
        };
        let serialize_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let t1 = Instant::now();
        let unix = unix_now();
        let r = names::write_auto_save(&dir, &name, unix, (self.local_offset)(unix), &bytes, self.prefs.max_versions as usize);
        let write_ms = t1.elapsed().as_secs_f64() * 1000.0;
        match r {
            Ok(path) => {
                self.autosaved = s.revision;
                self.autosaved_active_sequence = s.project.last_active_sequence;
                let _ = self.events.send(WorkerEvent::AutoSaved { path: path.clone(), revision: s.revision, unix, serialize_ms, write_ms, bytes: bytes.len() });
                if self.prefs.save_current_project
                    && let Some(p) = &s.path
                {
                    match assembly_format::atomic_write(Path::new(p), &bytes) {
                        Ok(()) => {
                            let _ = self.events.send(WorkerEvent::SavedProject { path: p.clone(), revision: s.revision });
                        }
                        Err(e) => self.error(format!("saving {p}: {e}")),
                    }
                }
                Ok(path)
            }
            Err(e) => {
                let m = format!("auto-save to {}: {e}", dir.display());
                self.error(m.clone());
                Err(m)
            }
        }
    }
}

#[cfg(test)]
mod dir_tests {
    use super::*;

    #[test]
    fn assembly_pro_dir_per_platform() {
        let env = |k: &str| match k {
            "HOME" => Some(PathBuf::from("/home/u")),
            "APPDATA" => Some(PathBuf::from(r"C:\Users\u\AppData\Roaming")),
            _ => None,
        };
        assert_eq!(assembly_pro_dir_for("macos", env), Some(PathBuf::from("/home/u/Library/Application Support/Assembly Pro")));
        assert_eq!(assembly_pro_dir_for("windows", env), Some(PathBuf::from(r"C:\Users\u\AppData\Roaming").join("Assembly Pro")));
        assert_eq!(assembly_pro_dir_for("linux", env), Some(PathBuf::from("/home/u/.local/share/assembly-pro")));
        assert_eq!(assembly_pro_dir_for("windows", |_| None), None);
    }

    /// Rename compatibility: the new data folder wins; the old one is used only while the new one is absent;
    /// the old env var still overrides (new name first).
    #[test]
    fn data_dir_reads_the_old_folder_and_env_var_until_the_new_folder_exists() {
        let home = |k: &str| match k {
            "HOME" => Some(PathBuf::from("/Users/u")),
            "APPDATA" => Some(PathBuf::from(r"C:\Users\u\AppData\Roaming")),
            _ => None,
        };
        let mac = PathBuf::from("/Users/u/Library/Application Support");
        let none = |_: &Path| false;
        assert_eq!(data_dir_for("macos", home, none), Some(mac.join("Assembly Pro Engine")));
        let only_old = |p: &Path| p.ends_with(LEGACY_DATA_DIR_NAME) || p.ends_with("filmcraft");
        assert_eq!(data_dir_for("macos", home, only_old), Some(mac.join(LEGACY_DATA_DIR_NAME)));
        assert_eq!(data_dir_for("windows", home, only_old), Some(PathBuf::from(r"C:\Users\u\AppData\Roaming").join(LEGACY_DATA_DIR_NAME)));
        assert_eq!(data_dir_for("linux", home, only_old), Some(PathBuf::from("/Users/u/.local/share/filmcraft"))); // rename-keep
        let both = |_: &Path| true;
        assert_eq!(data_dir_for("macos", home, both), Some(mac.join("Assembly Pro Engine")));
        assert_eq!(data_dir_for("linux", home, none), Some(PathBuf::from("/Users/u/.local/share/assembly-pro-engine")));
        // env overrides: the new name wins over the old one
        let env = |k: &str| match k {
            "ASSEMBLY_DATA_DIR" => Some(PathBuf::from("/new")),
            "FILMCRAFT_DATA_DIR" => Some(PathBuf::from("/old")), // rename-keep
            _ => home(k),
        };
        assert_eq!(data_dir_for("macos", env, none), Some(PathBuf::from("/new")));
        let old_env = |k: &str| if k == "FILMCRAFT_DATA_DIR" { Some(PathBuf::from("/old")) } else { home(k) }; // rename-keep
        assert_eq!(data_dir_for("macos", old_env, none), Some(PathBuf::from("/old")));
    }
}
