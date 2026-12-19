//! The Assembly Pro Engine engine façade.
//!
//! Every user-visible action is a command with a stable id (`sequence.addEdit`,
//! `timeline.trim`, `markers.markIn`…) and JSON parameters, dispatched through
//! [`Session::execute`]. The egui UI, the CLI, the control channel and the MCP server all use this
//! one entry point; that is what makes the UI swappable and the whole app agent-drivable.
//!
//! The project is an `Arc<Project>` edited copy-on-write; undo keeps whole-project snapshots (cheap
//! thanks to structural sharing of untouched items).

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable))]

/// Build label for a binary built without git (a source tarball). Builds from a git checkout show the
/// commit they were built from instead (`ASSEMBLY_BUILD`, set by the binaries' build.rs).
pub const ASSEMBLY_BUILD_ID: &str = "source build";

/// A public release build (`ASSEMBLY_PUBLIC_BUILD` set at compile time by the packaging scripts): helper lookups
/// never fall back to the build machine's folders (the source checkout, the cargo target dir), where another account
/// on a shared computer could plant a file. Dev and bench builds keep those fallbacks.
pub const PUBLIC_BUILD: bool = option_env!("ASSEMBLY_PUBLIC_BUILD").is_some();

pub mod aaf_omf;
pub mod analysis_view;
pub mod asset_library;
pub(crate) mod assistant_capabilities_edit;
pub mod assistant_graph;
pub mod assistant_guard;
pub mod assistant_make;
pub(crate) mod assistant_parameters;
pub mod audio_analysis;
mod audio_snap;
pub mod autosave;
pub mod bobblehead;
pub mod caption_edits;
pub mod caption_look;
pub mod caption_match;
pub(crate) mod caption_place;
pub mod caption_speech;
pub mod caption_words;
pub mod captions;
pub mod chat_option;
mod clean_cut;
pub mod clip_ops;
pub mod code_source;
pub mod code_trace;
pub mod color;
pub mod color_pick;
pub mod commands;
pub mod compose3d;
pub mod cut_check;
mod cut_framework;
pub(crate) mod cutout;
pub mod demo;
pub mod demo_check;
mod demo_fixture;
pub mod demo_kit;
pub mod deprecated;
pub mod design_stills;
pub mod dictation;
pub mod edges;
pub mod edit_apply;
mod edit_list;
pub mod edit_versions;
mod effect_lookup;
pub mod enhance;
pub mod essential_sound;
pub mod export_tools;
pub mod footage_overview;
pub mod graphic_code;
pub mod graphic_import;
pub mod graphic_outline;
pub mod graphic_templates;
pub mod graphics;
pub mod green_screen;
mod guides;
pub mod interchange;
mod job_commands;
pub use job_commands::last_layouts;
mod face_cache;
pub mod keyboard;
mod keyframe_clipboard;
pub mod look_check;
pub mod look_gallery;
mod make_short;
pub mod marker_tools;
pub mod masks;
pub(crate) mod master_effects;
pub(crate) mod measure;
pub(crate) mod measure_beats;
pub(crate) mod measure_video;
pub mod media_browser;
pub mod media_import;
pub mod media_pool;
pub mod mixer;
pub mod multicam;
pub mod multicam_auto;
pub mod narration;
pub mod notes;
pub mod old_project;
#[cfg(not(target_arch = "wasm32"))]
pub mod page3d;
pub(crate) mod page_follow;
pub mod page_layout;
pub mod panels;
mod param_check;
pub mod perf;
pub mod plugins;
pub mod podcast_assistant;
pub mod podcast_composition;
pub mod podcast_decisions;
pub mod podcast_episode;
pub mod podcast_graphics;
pub mod podcast_intake;
pub mod podcast_pacing;
pub mod podcast_panel;
pub mod podcast_panel_media;
pub mod podcast_panel_picture;
pub mod podcast_panel_timeline;
pub mod podcast_replay;
pub mod podcast_scene;
pub mod podcast_show_profiles;
pub mod podcast_sources;
pub mod podcast_templates;
pub mod presets;
pub mod previews;
pub mod project_manager;
pub mod project_note;
pub mod project_panel;
pub(crate) mod project_paths;
pub mod project_summary;
pub mod project_tools;
pub mod proxies;
pub mod qc;
pub mod qc_captions;
mod qc_physics;
pub mod relink;
pub mod remix;
pub mod review;
pub mod review_bigchange;
pub mod review_checks;
pub mod review_media;
pub mod review_note_check;
pub mod review_note_visual;
pub mod review_plan;
pub mod review_round;
pub mod review_voice;
pub mod revisions;
mod rough_cut;
pub mod scene3d;
mod scene3d_chat;
mod scene3d_controls;
pub mod scene_alternatives;
pub mod scene_detect;
pub mod scopes;
pub mod sequence_extras;
pub mod sequence_tools;
pub mod settings;
// reads the AI tools' logs on this computer and writes a zip: not in the web build
pub mod readout;
#[cfg(not(target_arch = "wasm32"))]
pub mod share_process;
pub mod shortcut_areas;
pub mod shortcut_presets;
pub mod shortcuts;
pub mod source_facts;
pub mod subjects;
pub mod sync;
mod talk;
pub mod text_edit;
pub mod timeline_stacks;
pub mod tools_library;
pub mod transcribe;
pub mod transcript;
pub(crate) mod transcript_answers;
pub mod trim;
pub mod verbs;
mod version_mix;
pub mod versions;
pub mod voiceover;
pub mod warn;
pub mod workflow;

use std::sync::Arc;

use assembly_edit::EditCtx;
use assembly_project::{ClipId, ItemId, Project, Sequence, TrackId, TrackKind};
use assembly_time::{FrameRate, Tick};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use assembly_export as export;
pub use assembly_format as format;
pub use assembly_project as project;
pub use assembly_render as render;
pub use assembly_time as time;
pub use commands::{CommandSpec, command_specs, find as find_command};
pub use guides::job_names;
pub use media_pool::MediaPool;
pub use param_check::nearest_command;

/// Check one call without running it (scripts checked before they run: `assembly run
/// --check`): `Err` = an unknown command (with the closest id) or params that are not an object;
/// `Ok` = the warnings [`Session::execute`] would attach (unknown keys, off-doc types).
pub fn check_call(id: &str, params: &Value) -> std::result::Result<Vec<String>, String> {
    let spec = commands::find(id).ok_or_else(|| EngineError::UnknownCommand(id.to_string()).to_string())?;
    // a verb checks its own keys: a wrong one is an error carrying the corrected call
    if let Some(v) = verbs::verb(id) {
        return match verbs::corrected(v, params) {
            Some(_) if verbs::read_only_fixed(v, params).is_some() => Ok(Vec::new()),
            Some(msg) => Err(EngineError::BadParams { cmd: id.to_string(), msg }.to_string()),
            None => Ok(Vec::new()),
        };
    }
    param_check::check(spec.params, params)
}

/// The OS temp folder; `/tmp` on wasm32, where `std::env::temp_dir()` panics ("no filesystem on
/// this platform"). Use this instead of `std::env::temp_dir()` in any code the web build runs.
pub fn temp_dir() -> std::path::PathBuf {
    if cfg!(target_arch = "wasm32") { std::path::PathBuf::from("/tmp") } else { std::env::temp_dir() }
}

/// `s` cut to its first `max` characters (an error that echoes a caller's value stays readable at any length).
pub fn clip_text(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((at, _)) => format!("{}… ({} characters)", &s[..at], s.chars().count()),
        None => s.to_string(),
    }
}

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("unknown command `{}`{hint}", clip_text(.0, 200), hint = param_check::unknown_command_hint(.0))]
    UnknownCommand(String),
    #[error("command `{0}` is not available right now: {1}")]
    Disabled(String, String),
    #[error("invalid parameters for `{cmd}`: {msg}")]
    BadParams { cmd: String, msg: String },
    #[error("no active sequence")]
    NoSequence,
    #[error("edit failed: {0}")]
    Edit(#[from] assembly_edit::EditError),
    #[error("media: {0}")]
    Media(#[from] assembly_media::MediaError),
    #[error("{0}")]
    Other(String),
}

pub type Result<T> = std::result::Result<T, EngineError>;

/// Host services (file access, clipboard…) injected by the frontend.
pub trait Services: Send + Sync {
    fn read_file(&self, path: &str) -> std::io::Result<Vec<u8>>;
    fn write_file(&self, path: &str, data: &[u8]) -> std::io::Result<()>;
    /// Size of a file in bytes (an error when it is missing). Hosts should override this: the
    /// default reads the whole file.
    fn file_size(&self, path: &str) -> std::io::Result<u64> {
        self.read_file(path).map(|b| b.len() as u64)
    }
    /// Up to `len` bytes of a file starting at `offset` (fewer at the end of the file).
    fn read_range(&self, path: &str, offset: u64, len: usize) -> std::io::Result<Vec<u8>> {
        let b = self.read_file(path)?;
        let a = (offset as usize).min(b.len());
        Ok(b[a..(a + len).min(b.len())].to_vec())
    }
    /// A random-access reader for a media file, so containers are opened without reading the
    /// whole file (web: `Blob` range reads). `None`: the host has none; media are read whole.
    fn reader(&self, _path: &str) -> Option<std::io::Result<assembly_media::SharedReader>> {
        None
    }
    /// File names in a directory (image sequence detection). `None`: the host cannot list
    /// directories; sequences are then found by probing consecutive frame numbers.
    fn list_dir(&self, _dir: &str) -> Option<std::io::Result<Vec<String>>> {
        None
    }
    /// A loader the media pool keeps for reading files later (image sequence frames on demand).
    /// `None`: the frames are read when the sequence is opened.
    fn file_loader(&self) -> Option<assembly_media::sequence::FrameLoader> {
        None
    }
    /// Exports are encoded in memory and handed to [`Services::write_file`] (hosts without a
    /// filesystem, e.g. the web: the file is then offered as a download). Otherwise they stream
    /// to the output path.
    fn export_in_memory(&self) -> bool {
        false
    }
    /// Entries of a directory with their kind, size and date (the Media Browser). The default
    /// derives them from [`Services::list_dir`] (every name a file).
    fn list_entries(&self, dir: &str) -> Option<std::io::Result<Vec<media_browser::DirEntry>>> {
        self.list_dir(dir).map(|r| r.map(|names| names.into_iter().map(|name| media_browser::DirEntry { name, ..Default::default() }).collect()))
    }
    /// Drives and network locations (Media Browser ▸ Local Drives / Network).
    fn volumes(&self) -> Vec<media_browser::Volume> {
        Vec::new()
    }
    /// The user's home directory (where the Media Browser starts).
    fn home_dir(&self) -> Option<String> {
        None
    }
    /// GET `url` for the asset library (catalogs and asset files), at most `max` bytes.
    /// `None`: this host has no network ([`asset_library`]).
    fn http_get(&self, _url: &str, _max: u64) -> Option<std::result::Result<Vec<u8>, String>> {
        None
    }
    /// The asset library's cache folder (catalogs, downloaded files, manifests). `None`: no cache.
    fn asset_library_dir(&self) -> Option<std::path::PathBuf> {
        None
    }
}

/// Largest file [`FsServices`] reads whole into memory (project files, stills, files of no known media format).
const MAX_WHOLE_READ: u64 = 1 << 30;

/// Native filesystem services.
pub struct FsServices;
impl Services for FsServices {
    #[cfg(any(unix, windows))]
    fn reader(&self, path: &str) -> Option<std::io::Result<assembly_media::SharedReader>> {
        Some(assembly_media::reader::FileReader::open(std::path::Path::new(path)).map(|r| Arc::new(r) as assembly_media::SharedReader))
    }
    fn read_file(&self, path: &str) -> std::io::Result<Vec<u8>> {
        // never a FIFO or device (reading one waits or never ends), never gigabytes into memory
        let m = std::fs::metadata(path)?;
        if !m.is_file() {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("{path} is not a file")));
        }
        if m.len() > MAX_WHOLE_READ {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("{path} is {} MB: too large to read whole (at most {} MB; media files open through their index)", m.len() >> 20, MAX_WHOLE_READ >> 20),
            ));
        }
        std::fs::read(path)
    }
    fn write_file(&self, path: &str, data: &[u8]) -> std::io::Result<()> {
        // Atomic + durable: temp file in the same directory, fsync, rename, fsync the directory.
        assembly_format::atomic_write(std::path::Path::new(path), data)
    }
    fn file_size(&self, path: &str) -> std::io::Result<u64> {
        let m = std::fs::metadata(path)?;
        if m.is_file() { Ok(m.len()) } else { Err(std::io::Error::new(std::io::ErrorKind::NotFound, format!("{path} is not a file"))) }
    }
    fn list_dir(&self, dir: &str) -> Option<std::io::Result<Vec<String>>> {
        let dir = if dir.is_empty() { "." } else { dir };
        Some(std::fs::read_dir(dir).map(|rd| rd.flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect()))
    }
    fn file_loader(&self) -> Option<assembly_media::sequence::FrameLoader> {
        Some(std::sync::Arc::new(|p: &str| std::fs::read(p)))
    }
    fn list_entries(&self, dir: &str) -> Option<std::io::Result<Vec<media_browser::DirEntry>>> {
        Some(media_browser::std_list_entries(dir))
    }
    fn volumes(&self) -> Vec<media_browser::Volume> {
        media_browser::std_volumes()
    }
    fn home_dir(&self) -> Option<String> {
        media_browser::std_home_dir()
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn http_get(&self, url: &str, max: u64) -> Option<std::result::Result<Vec<u8>, String>> {
        Some(asset_library::http_get(url, max))
    }
    fn asset_library_dir(&self) -> Option<std::path::PathBuf> {
        autosave::assembly_pro_dir().map(|d| d.join("Asset Library"))
    }
    fn read_range(&self, path: &str, offset: u64, len: usize) -> std::io::Result<Vec<u8>> {
        use std::io::{Read, Seek, SeekFrom};
        let mut f = std::fs::File::open(path)?;
        f.seek(SeekFrom::Start(offset))?;
        let mut out = Vec::with_capacity(len);
        f.take(len as u64).read_to_end(&mut out)?;
        Ok(out)
    }
}

/// A sequence an edit did not touch: still the very object `old` holds (sequences are shared
/// between undo steps). The after-edit tidy-up skips it, which keeps it shared: reaching it
/// mutably would copy it, and on a project with many long sequences that copied every sequence
/// on every edit (gigabytes over a session).
fn untouched_sequence(item: &assembly_project::ProjectItem, old: &Project, id: ItemId) -> bool {
    match (&item.kind, old.item(id).map(|o| &o.kind)) {
        (assembly_project::ItemKind::Sequence(a), Some(assembly_project::ItemKind::Sequence(b))) => a.is_same(b),
        _ => false,
    }
}

/// Most undo states a session keeps (the History States preference may ask for fewer).
pub const HISTORY_LIMIT: usize = 200;

/// Undo history of whole-project snapshots.
#[derive(Clone, Default)]
pub struct History {
    pub undo: Vec<(String, Arc<Project>)>,
    pub redo: Vec<(String, Arc<Project>)>,
    /// Labels of all applied states, oldest first (History panel).
    pub limit: usize,
    /// Key of the last [`Session::edit_merged`] step: a continuous gesture (a fader drag) with the
    /// same key folds into that one undo step.
    pub merge_key: Option<String>,
    /// Set by the frontend while a continuous gesture runs (scrubbing a number field): every
    /// edit meanwhile is merged under this key, so the whole drag is one undo step.
    pub gesture: Option<String>,
}

impl History {
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
    /// Fold the newest `count` undo steps into one step named `label` (an assistant turn undoes
    /// as one step). The caller counts the steps it pushed itself, so a user's step is never
    /// folded in. False when `count` is 0 or more than the history holds.
    pub fn squash_last(&mut self, count: usize, label: &str) -> bool {
        let Some(index) = self.undo.len().checked_sub(count).filter(|_| count > 0) else {
            return false;
        };
        self.undo.truncate(index.saturating_add(1));
        if let Some(step) = self.undo.get_mut(index) {
            step.0 = label.to_string();
        }
        self.merge_key = None;
        true
    }
}

/// Source patching / track targeting (the track header "V1/A1" source buttons + target toggles).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Targeting {
    /// Timeline tracks targeted for navigation / paste / match frame.
    pub targeted: Vec<TrackId>,
    /// Destination track for the source's video (source patch), None = unpatched.
    pub video_dest: Option<TrackId>,
    pub audio_dest: Option<TrackId>,
    /// SRC-012: destinations of a multi-clip source's 2nd, 3rd… audio clip (Modify ▸ Audio
    /// Channels), `None` = that channel is unpatched. Missing entries follow on the tracks below
    /// `audio_dest`. See `commands::audio_channel_dests`.
    #[serde(default)]
    pub audio_channel_dests: Vec<Option<TrackId>>,
}

/// Editing state that commands depend on (not project data, but headless-relevant).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct EditorState {
    pub active_sequence: Option<ItemId>,
    /// Playhead per sequence.
    pub playheads: std::collections::BTreeMap<ItemId, Tick>,
    /// Item loaded in the Source monitor and its playhead (media time).
    pub source_item: Option<ItemId>,
    pub source_playhead: Tick,
    /// SRC-045: the timeline clip opened in Source (double-click); its marks are the clip's In/Out.
    #[serde(default)]
    pub source_clip: Option<ClipId>,
    /// SRC-042: recently opened Source clips, newest first, with the playhead each was left at
    /// (the Source monitor's history drop-down).
    #[serde(default)]
    pub source_history: Vec<(ItemId, Tick)>,
    /// Selected timeline items.
    pub selection: Vec<ClipId>,
    /// Selected project panel items.
    pub project_selection: Vec<ItemId>,
    pub targeting: std::collections::BTreeMap<ItemId, Targeting>,
    pub snapping: bool,
    pub linked_selection: bool,
    /// Open sequences (timeline tabs), in tab order.
    pub open_sequences: Vec<ItemId>,
    /// Timeline clipboard (serialized track items with their relative track index).
    #[serde(skip)]
    pub clipboard: Vec<(TrackKind, usize, assembly_project::TrackItem)>,
    /// Effects copied in Effect Controls, with the clip they came from (for keyframe retiming).
    #[serde(skip)]
    pub effect_clipboard: Option<(assembly_project::TrackItem, Vec<assembly_project::EffectInstance>)>,
    /// Keyframes copied in Effect Controls: (effect id, param id, keyframe with time relative to
    /// the earliest copied one).
    #[serde(skip)]
    pub keyframe_clipboard: Vec<(String, String, assembly_project::Keyframe)>,
    /// A transition copied from the timeline (Edit ▸ Copy with a transition selected). Copying
    /// clips clears it and copying a transition clears `clipboard`: one clipboard, as in the reference editor.
    #[serde(skip)]
    pub transition_clipboard: Option<(TrackKind, assembly_project::Transition)>,
    pub default_video_transition: String,
    pub default_audio_transition: String,
    /// Selected edit points (trim mode).
    #[serde(default)]
    pub edit_points: Vec<trim::EditPoint>,
    /// Trim Monitor Out/In shift counters for the selected edit point.
    #[serde(default)]
    pub trim_shift: trim::TrimShift,
    /// Selected captions (caption tracks / Captions panel).
    #[serde(default)]
    pub caption_selection: Vec<ClipId>,
    /// The transition selected in the timeline (shown in Effect Controls; Clear deletes it).
    #[serde(default)]
    pub selected_transition: Option<assembly_project::TransitionId>,
    /// Further transitions Shift-clicked into the selection (Set Transition Duration, Clear).
    #[serde(default)]
    pub more_transitions: Vec<assembly_project::TransitionId>,
    /// The mask being edited on the Program monitor (Effect Controls selection).
    #[serde(default)]
    pub selected_mask: Option<masks::MaskSel>,
    /// Multi-Camera Audio Follows Video: switching a multi-camera clip's angle switches its linked
    /// audio clips too.
    #[serde(default)]
    pub multicam_audio_follows_video: bool,
    /// Multi-Camera view settings: grid layout and page, selection order, preview monitor,
    /// playback quality, transmit.
    #[serde(default)]
    pub multicam_view: multicam::MulticamView,
    /// Audio Clip Mixer automation mode per audio track (track id → mode; missing = Read):
    /// Latch / Touch / Write record the clip Volume and Panner moves as clip keyframes.
    #[serde(default)]
    pub clip_mixer_modes: std::collections::BTreeMap<u64, assembly_project::AutomationMode>,
    /// Sequence ▸ Selection Follows Playhead: moving the playhead selects the clips under it on
    /// targeted tracks.
    #[serde(default)]
    pub selection_follows_playhead: bool,
    /// Sequence ▸ Show Through Edits: the timeline marks cuts between continuous pieces of a clip.
    #[serde(default)]
    pub show_through_edits: bool,
    /// Timeline toolbar "Insert and overwrite sequences as nests or individual clips" switched
    /// off (MC-019): editing a sequence in places its clips instead of one nested clip.
    #[serde(default)]
    pub sequences_as_clips: bool,
    /// Markers ▸ Ripple Sequence Markers: ripple edits move (and delete) sequence markers too.
    #[serde(default)]
    pub ripple_sequence_markers: bool,
    /// Markers ▸ Copy Paste Includes Sequence Markers.
    #[serde(default)]
    pub copy_paste_sequence_markers: bool,
    /// Marker colours hidden in the Markers panel (Show All Marker Colors clears this).
    #[serde(default)]
    pub hidden_marker_colors: Vec<assembly_project::Label>,
    /// Analysis panel groups whose markers the timeline hides (`analysis.show`; analysis_view.rs). View only.
    #[serde(default)]
    pub hidden_analysis_groups: Vec<String>,
    /// Sequence markers copied with the clipboard clips (start relative to the copied range).
    #[serde(skip)]
    pub clipboard_markers: Vec<assembly_project::Marker>,
    /// The last Edit ▸ Find… (Find Next continues it).
    #[serde(default)]
    pub find: Option<project_tools::FindState>,
}

/// Events for frontends (drained each frame).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub enum Event {
    ProjectChanged {
        revision: u64,
    },
    Toast {
        message: String,
        error: bool,
    },
    OpenSequence(ItemId),
    OpenSource(ItemId),
    /// Play the open sequence from `from` and stop at `to` (scene alternatives: an option with pre/post-roll).
    PlayRange {
        from: Tick,
        to: Tick,
    },
}

fn assistant_session_identity() -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let started = web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).unwrap_or_default().as_nanos();
    format!("{started}-{}", NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
}

pub struct Session {
    /// Ephemeral Assistant identity; rejects proposals from another native session.
    pub assistant_session_id: String,
    /// Changes when a project is replaced, including reopening the same saved path.
    pub assistant_project_epoch: u64,
    /// Session-only receipts prevent repeated assistant confirmation clicks from exporting twice.
    pub assistant_exports: workflow::assistant_deliverables::ExportRequests,
    /// Host feature policy; not serialized, so disabling markers never deletes saved data.
    pub markers_enabled: bool,
    /// Host policy: a caption size / height change (`style.set`, `captions.setStyle`) answers where the captions now
    /// sit (`report`), measured against faces on about a frame per second: on headless (the CLI), off in the editor.
    pub caption_lines: bool,
    pub project: Arc<Project>,
    pub history: History,
    pub revision: u64,
    pub saved_revision: u64,
    pub path: Option<String>,
    pub state: EditorState,
    pub media: Arc<MediaPool>,
    pub services: Arc<dyn Services>,
    pub events: Vec<Event>,
    /// Commands executed (for macros/debugging): (id, params).
    pub journal: Vec<(String, Value)>,
    /// Background jobs (exports, render previews…).
    pub jobs: Vec<Job>,
    /// User preferences (`prefs.*` commands) and where they persist (None = not persisted).
    pub prefs: autosave::Preferences,
    pub prefs_path: Option<std::path::PathBuf>,
    /// Auto-save ring + crash-recovery journal (native frontends start it; None = off).
    pub persistence: Option<autosave::Persistence>,
    /// The app data folder (set with auto-save). Copies of the session for previews and workflow candidates keep it,
    /// so they read the same show library (style kit) as the live session.
    pub data_dir: Option<std::path::PathBuf>,
    /// Schema version of the file at `path` as found on disk (older = upgraded on load; the first
    /// save over it keeps a backup of the original).
    pub loaded_schema: u32,
    /// Render preview files + render-bar segments (shared with the frontend's frame workers).
    pub previews: Arc<previews::PreviewStore>,
    /// Audio Track Mixer automation pass in progress.
    pub mixrec: mixer::Recorder,
    /// Multi-camera live switching pass in progress.
    pub mcrec: multicam::Recorder,
    /// Voice-over recording: the input device and the take in progress.
    pub voiceover: voiceover::VoiceOver,
    /// Review voice: rolling commentary takes, their playhead journals and transcripts.
    pub review_voice: review_voice::ReviewVoice,
    /// Dictation: press, talk, read the text (`voice.dictate.*`).
    pub dictation: dictation::Dictation,
    /// The AI connection the review checks use (set by the app; None: an Anthropic API key or nothing).
    pub checks_ai: Option<review_checks::ChecksAi>,
    /// Dynamic (J/K/L) trimming and trim-mode loop playback in progress.
    pub trim_play: trim::TrimPlayback,
    /// Keyboard shortcuts (active bindings, presets; `shortcuts.*` commands).
    pub shortcuts: shortcuts::Shortcuts,
    /// Missing / offline media found by the last scan (Link Media dialog).
    pub offline: relink::OfflineState,
    /// Proxy / ingest / project-manager jobs whose results still have to be applied to the project.
    pub media_jobs: Vec<proxies::PendingJob>,
    /// Mask tracking jobs whose keyframes are still being written.
    pub mask_jobs: Vec<masks::PendingTrack>,
    /// (project revision, analysis generation) of the last Stabilizer save check.
    stabilizer_sync: (u64, u64),
    /// Scene Edit Detection jobs whose results are applied when they finish.
    pub scene_jobs: Vec<scene_detect::PendingScene>,
    /// Bobblehead cutouts under way (`bobblehead.make`), applied by [`bobblehead::poll`].
    pub bobblehead_jobs: Vec<bobblehead::PendingBobblehead>,
    /// Enhance jobs under way (`enhance.run`), applied by [`enhance::poll`].
    pub enhance_jobs: Vec<enhance::PendingEnhance>,
    /// Analysis panel runs under way (`analysis.run`), applied by [`analysis_view::poll`].
    pub analysis_jobs: Vec<analysis_view::PendingAnalysis>,
    /// 3D scene helper runs started with `wait: false` (the app's), applied when they finish.
    pub scene3d_jobs: Vec<scene3d::PendingRun>,
    /// Effect presets (built-in + the user's, persisted in the data directory).
    pub presets: presets::PresetLibrary,
    /// Export presets (built-in + the user's, persisted in the data directory) and favourites.
    pub export_presets: export_tools::ExportPresetLibrary,
    /// The export queue (session state, not saved with the project).
    pub export_queue: export_tools::ExportQueue,
    /// Exports run a batch at a time by [`Session::pump_jobs`] (hosts without threads: web).
    pub stepped: Vec<SteppedJob>,
    /// Export ▸ Import into project: (job id, output path) imported when the job succeeds.
    pub export_imports: Vec<(u64, String)>,
    /// The Events panel log: failed commands, job results, auto-save errors, messages.
    pub log: panels::EventLog,
    /// Media Browser navigation (directory, back / forward history, selected files).
    pub browser: media_browser::BrowserState,
    /// Nesting depth of [`Session::execute`] (commands that run other commands).
    exec_depth: u32,
    /// Demo lessons: hints shown so far, per lesson (`demo.hint`; session only, not saved).
    pub demo_hints: [u8; 10],
    /// Review mode: the session under way (`review.*`; session only, not saved).
    pub review: review::ReviewState,
    /// Work to run while the next waited `file.exportMedia` encodes (the CLI's picture checks), taken by
    /// [`export_tools::export_media`] only when it can't change what the work sees; left here otherwise.
    pub while_exporting: Option<Box<dyn FnOnce(&mut Session) + Send>>,
}

/// An export advanced a batch at a time on the host's thread ([`Session::pump_jobs`]).
pub struct SteppedJob {
    pub job: u64,
    pub exporter: assembly_export::Exporter,
    pub provider: media_pool::PoolProvider,
    pub progress: Arc<assembly_export::Progress>,
    pub result: Arc<std::sync::Mutex<Option<std::result::Result<assembly_export::Report, String>>>>,
}

/// A background job with shared progress.
#[derive(Clone)]
pub struct Job {
    pub id: u64,
    pub label: String,
    pub progress: Arc<assembly_export::Progress>,
    pub result: Arc<std::sync::Mutex<Option<std::result::Result<assembly_export::Report, String>>>>,
}

impl Job {
    pub fn to_json(&self) -> Value {
        use std::sync::atomic::Ordering;
        let res = self.result.lock().unwrap_or_else(|e| e.into_inner()).clone();
        serde_json::json!({
            "id": self.id,
            "label": self.label,
            "progress": self.progress.fraction(),
            "done": self.progress.done.load(Ordering::Relaxed),
            "total": self.progress.total.load(Ordering::Relaxed),
            "status": self.progress.status.lock().unwrap_or_else(|e| e.into_inner()).clone(),
            "finished": res.is_some(),
            "result": match res { Some(Ok(r)) => serde_json::to_value(r).unwrap_or_default(), Some(Err(e)) => serde_json::json!({"error": e}), None => Value::Null },
        })
    }
}

impl Default for Session {
    fn default() -> Self {
        Self::new(Arc::new(FsServices))
    }
}

impl Session {
    pub fn new(services: Arc<dyn Services>) -> Self {
        podcast_scene::register_caption_fonts();
        graphics::register_bundled_fonts();
        Self {
            assistant_session_id: assistant_session_identity(),
            assistant_project_epoch: 0,
            assistant_exports: Default::default(),
            markers_enabled: true,
            caption_lines: false,
            project: Arc::new(Project::new("Untitled")),
            history: History { limit: HISTORY_LIMIT, ..Default::default() },
            revision: 1,
            saved_revision: 1,
            path: None,
            state: EditorState {
                snapping: true,
                linked_selection: true,
                default_video_transition: "cross_dissolve".into(),
                default_audio_transition: "constant_power".into(),
                ..Default::default()
            },
            media: Arc::new(MediaPool::default()),
            services,
            events: Vec::new(),
            journal: Vec::new(),
            jobs: Vec::new(),
            prefs: Default::default(),
            prefs_path: None,
            persistence: None,
            data_dir: None,
            loaded_schema: assembly_format::SCHEMA_VERSION,
            previews: Arc::new(previews::PreviewStore::temp()),
            mixrec: Default::default(),
            mcrec: Default::default(),
            voiceover: Default::default(),
            review_voice: Default::default(),
            dictation: Default::default(),
            checks_ai: None,
            trim_play: Default::default(),
            shortcuts: shortcuts::Shortcuts::new(),
            offline: Default::default(),
            media_jobs: Vec::new(),
            mask_jobs: Vec::new(),
            stabilizer_sync: (u64::MAX, 0),
            scene_jobs: Vec::new(),
            bobblehead_jobs: Vec::new(),
            enhance_jobs: Vec::new(),
            analysis_jobs: Vec::new(),
            scene3d_jobs: Vec::new(),
            presets: Default::default(),
            export_presets: Default::default(),
            export_queue: Default::default(),
            stepped: Vec::new(),
            export_imports: Vec::new(),
            log: Default::default(),
            browser: Default::default(),
            exec_depth: 0,
            demo_hints: [0; 10],
            review: Default::default(),
            while_exporting: None,
        }
    }

    /// Advance stepped jobs ([`SteppedJob`]) for up to `budget` (at least one step). Returns
    /// whether jobs remain. A job whose media is still loading waits for the next call.
    pub fn pump_jobs(&mut self, budget: std::time::Duration) -> bool {
        export_tools::pump_queue(self, false);
        let t0 = web_time::Instant::now();
        while let Some(j) = self.stepped.first_mut() {
            match j.exporter.step(&j.provider, &j.progress) {
                Ok(assembly_export::Step::Progress) => {}
                Ok(assembly_export::Step::Pending) => return true,
                Ok(assembly_export::Step::Done(r)) => {
                    *j.result.lock().unwrap_or_else(|e| e.into_inner()) = Some(Ok(r));
                    self.stepped.remove(0);
                }
                Err(e) => {
                    let e = e.to_string();
                    *j.progress.error.lock().unwrap_or_else(|x| x.into_inner()) = Some(e.clone());
                    j.progress.finished.store(true, std::sync::atomic::Ordering::Relaxed);
                    *j.result.lock().unwrap_or_else(|x| x.into_inner()) = Some(Err(e));
                    self.stepped.remove(0);
                }
            }
            if t0.elapsed() >= budget {
                break;
            }
        }
        !self.stepped.is_empty() || self.export_queue.is_active()
    }

    /// Start auto-save and the crash-recovery journal (native frontends). Loads preferences from
    /// the data directory and finds unsaved changes left by sessions that died
    /// ([`Session::recovery_candidates`]).
    pub fn start_autosave(&mut self, cfg: autosave::AutosaveConfig) -> std::io::Result<()> {
        let prefs_path = cfg.data_dir.join("preferences.json");
        self.prefs = autosave::Preferences::load(&prefs_path);
        self.prefs.apply_hardware_decoding();
        self.media.set_use_proxies(self.prefs.media.enable_proxies);
        self.shortcuts.set_dir(&cfg.data_dir);
        self.presets.set_dir(&cfg.data_dir);
        self.export_presets.set_dir(&cfg.data_dir);
        self.prefs_path = Some(prefs_path);
        self.data_dir = Some(cfg.data_dir.clone());
        export_tools::load_queue(self, cfg.data_dir.join("export-queue.json"));
        self.apply_media_cache();
        self.persistence = Some(autosave::Persistence::start(&cfg, self.prefs.auto_save.clone())?);
        self.sync_persistence();
        Ok(())
    }

    /// Clean shutdown: flush and stop the worker. Unsaved changes stay in the journal (offered on
    /// the next launch); otherwise the session's journal directory is removed.
    pub fn shutdown(&mut self) {
        export_tools::save_queue_if_changed(self);
        self.sync_persistence();
        if let Some(p) = self.persistence.take() {
            p.close();
        }
    }

    pub fn recovery_candidates(&self) -> &[autosave::RecoveryCandidate] {
        self.persistence.as_ref().map(|p| p.candidates.as_slice()).unwrap_or(&[])
    }

    /// Tell the worker about the current project state if it changed (cheap: an `Arc` clone and a
    /// channel send; serialization happens on the worker). Called after every command.
    pub fn sync_persistence(&mut self) {
        let dirty = self.is_dirty();
        let active = self.state.active_sequence.filter(|id| self.project.sequence(*id).is_some());
        let Some(p) = self.persistence.as_mut() else { return };
        let cur = autosave::Sent {
            revision: self.revision,
            saved_revision: self.saved_revision,
            path: self.path.clone(),
            active_sequence: if dirty { active } else { None },
        };
        if p.last_sent.as_ref() == Some(&cur) {
            return;
        }
        if dirty {
            if self.project.last_active_sequence != active {
                std::sync::Arc::make_mut(&mut self.project).last_active_sequence = active;
            }
            p.send_dirty(self.project.clone(), self.revision, self.path.clone());
        } else {
            p.send_clean();
        }
        p.last_sent = Some(cur);
    }

    /// Apply worker notifications (call regularly, e.g. once per UI frame). Also applies the
    /// results of finished proxy / ingest jobs.
    pub fn poll_persistence(&mut self) {
        proxies::poll(self);
        masks::poll(self);
        self.sync_stabilizer();
        scene_detect::poll(self);
        bobblehead::poll(self);
        enhance::poll(self);
        analysis_view::poll(self);
        scene3d::poll(self);
        scene3d_controls::poll(self);
        export_tools::pump_queue(self, false);
        export_tools::import_finished_exports(self);
        export_tools::save_queue_if_changed(self);
        panels::log_jobs(self);
        let Some(p) = self.persistence.as_mut() else { return };
        for ev in p.drain_events() {
            match ev {
                autosave::WorkerEvent::SavedProject { path, revision }
                    if self.path.as_deref() == Some(path.as_str()) && revision > self.saved_revision && revision <= self.revision =>
                {
                    self.saved_revision = revision;
                }
                autosave::WorkerEvent::Error(m) => {
                    self.log.push(panels::Level::Error, "autosave", m.clone());
                    self.events.push(Event::Toast { message: m, error: true });
                }
                _ => {}
            }
        }
        self.sync_persistence();
    }

    /// Replace preferences (persisting them and updating the worker).
    pub fn set_prefs(&mut self, p: autosave::Preferences) -> std::io::Result<()> {
        if let Some(path) = &self.prefs_path {
            p.save(path)?;
        }
        let cache_changed = self.prefs.media_cache != p.media_cache;
        self.prefs = p;
        self.prefs.apply_hardware_decoding();
        if cache_changed {
            self.apply_media_cache();
        }
        if self.media.use_proxies() != self.prefs.media.enable_proxies {
            self.media.set_use_proxies(self.prefs.media.enable_proxies);
            self.bump_view();
        }
        if let Some(w) = &self.persistence {
            w.set_prefs(self.prefs.auto_save.clone());
        }
        Ok(())
    }

    /// Keep render previews next to the saved project (moves an unsaved project's previews).
    pub fn previews_follow_path(&mut self) {
        if let Some(p) = &self.path
            && !cfg!(target_arch = "wasm32")
        {
            self.previews.move_to(project_tools::previews_dir(self).unwrap_or_else(|| previews::dir_for_project(p)));
        }
    }

    /// A change of what the project *looks like* that isn't an edit (proxies toggled): bumps the
    /// revision so frame caches refresh, without marking a clean project as modified.
    pub fn bump_view(&mut self) {
        let clean = !self.is_dirty();
        self.bump();
        if clean {
            self.saved_revision = self.revision;
        }
    }

    /// FX-038: keep the project's saved Stabilizer analyses in step with the clips (finished
    /// analyses saved, analyses of removed clips dropped). Not an undo step; marks the project
    /// changed. Cheap when nothing changed (called every frame from [`Session::poll_persistence`]).
    pub fn sync_stabilizer(&mut self) {
        let now = (self.revision, assembly_render::vfx::stabilizer_generation());
        if now == self.stabilizer_sync {
            return;
        }
        let want = assembly_render::vfx::stabilizer_analyses(&self.project);
        if want != self.project.stabilizer {
            Arc::make_mut(&mut self.project).stabilizer = want;
            self.bump();
        }
        self.stabilizer_sync = (self.revision, assembly_render::vfx::stabilizer_generation());
    }

    pub fn is_dirty(&self) -> bool {
        self.revision != self.saved_revision
    }

    /// Run a command by id.
    /// A selection-driven command (Clear, Speed/Duration, Ripple Delete…) called with explicit
    /// `clips: [id]` or `clip: id` acts on those clips: they are selected first, exactly as a
    /// `timeline.select {clips}` call before it would. A key the command does not document is
    /// consumed here; commands that do not depend on the selection are left alone.
    fn select_explicit_clips(&mut self, spec: &commands::CommandSpec, params: Value) -> Result<Value> {
        let params = self.select_explicit_items(spec, params)?;
        self.select_explicit_timeline_clips(spec, params)
    }

    /// The same for Project panel commands (multicam, sequence from clip): explicit `items: [id]`
    /// are selected first, as `project.select {items}` would.
    fn select_explicit_items(&mut self, spec: &commands::CommandSpec, params: Value) -> Result<Value> {
        let ids: Vec<u64> = match params.get("items") {
            Some(Value::Array(a)) => a.iter().filter_map(Value::as_u64).collect(),
            _ => return Ok(params),
        };
        if ids.is_empty() || spec.id == "project.select" {
            return Ok(params);
        }
        let saved = std::mem::take(&mut self.state.project_selection);
        let without = (spec.enabled)(self).is_ok();
        self.state.project_selection = ids.iter().map(|i| ItemId(*i)).collect();
        let with = (spec.enabled)(self).is_ok();
        self.state.project_selection = saved;
        if with && !without {
            self.execute("project.select", serde_json::json!({ "items": ids }))?;
        }
        Ok(params)
    }

    fn select_explicit_timeline_clips(&mut self, spec: &commands::CommandSpec, mut params: Value) -> Result<Value> {
        let ids: Vec<u64> = match (params.get("clips"), params.get("clip")) {
            (Some(Value::Array(a)), _) => a.iter().filter_map(Value::as_u64).collect(),
            (None, Some(c)) => c.as_u64().into_iter().collect(),
            _ => return Ok(params),
        };
        if ids.is_empty() || spec.id == "timeline.select" {
            return Ok(params);
        }
        let documented = param_check::documents(spec.params, "clips") || param_check::documents(spec.params, "clip");
        // does the command depend on the selection? (runnable with it, not without)
        let saved = (std::mem::take(&mut self.state.selection), std::mem::take(&mut self.state.caption_selection));
        let without = (spec.enabled)(self).is_ok();
        self.state.selection = ids.iter().map(|c| assembly_project::ClipId(*c)).collect();
        let with = (spec.enabled)(self).is_ok();
        (self.state.selection, self.state.caption_selection) = saved;
        if !with || without {
            return Ok(params);
        }
        self.execute("timeline.select", serde_json::json!({ "clips": ids }))?;
        if !documented && let Some(o) = params.as_object_mut() {
            o.remove("clips");
            o.remove("clip");
        }
        Ok(params)
    }

    pub fn execute(&mut self, id: &str, params: Value) -> Result<Value> {
        let guessed = id;
        let id = deprecated::alias(id).unwrap_or(id);
        // a rename guess (`sequence.rename sequence=ID`) names the item to rename, not a sequence to open
        let mut params = params;
        if id == "clip.rename"
            && guessed != id
            && let Some(o) = params.as_object_mut()
            && !o.contains_key("item")
            && let Some(v) = o.remove("sequence").or_else(|| o.remove("id"))
        {
            o.insert("item".into(), v);
        }
        if !self.markers_enabled && commands::is_annotation_marker_command(id) {
            return Err(EngineError::Disabled(id.into(), "Markers are temporarily disabled in Assembly Pro".into()));
        }
        let spec = commands::find(id).ok_or_else(|| EngineError::UnknownCommand(id.to_string()))?;
        // `on=@Short 2` on a command id (verbs take it themselves): the command runs on that sequence (its quotes
        // and times are that sequence's), then the sequence open before is open again
        if self.exec_depth == 0
            && !verbs::is_verb(id)
            && !param_check::documents(spec.params, "on")
            && let Some(on) = params.as_object_mut().and_then(|o| o.remove("on"))
        {
            let seq = ItemId(verbs::item_ref(self, &on, "on")?);
            if self.project.sequence(seq).is_none() {
                return Err(EngineError::Other(format!("on: `{on}` is not a sequence (`on=@Short 2` names one)")));
            }
            let back = self.state.active_sequence.filter(|b| *b != seq);
            if self.state.active_sequence != Some(seq) {
                self.execute("sequence.open", serde_json::json!({ "item": seq.0 }))?;
            }
            let r = self.execute(id, params);
            if let Some(b) = back.filter(|b| self.project.sequence(*b).is_some()) {
                self.execute("sequence.open", serde_json::json!({ "item": b.0 }))?;
            }
            return r;
        }
        // sequences to delete by name (`items=["@Short 5"]`, or a guess: `sequence.delete sequence=@Short 5`). A name
        // or a sequence guess deletes sequences only, never media
        if id == "project.delete"
            && let Some(o) = params.as_object_mut()
        {
            if !o.contains_key("items")
                && let Some(v) = ["sequence", "sequences", "item", "id"].iter().find_map(|k| o.remove(*k))
            {
                o.insert("items".into(), if v.is_array() { v } else { serde_json::json!([v]) });
            }
            for v in o.get_mut("items").and_then(Value::as_array_mut).into_iter().flatten() {
                if v.is_string() || guessed.starts_with("sequence.") {
                    let n = verbs::item_ref(self, v, "items")?;
                    if self.project.sequence(ItemId(n)).is_none() {
                        return Err(EngineError::Other(format!("items: {v} is not a sequence (by name, only sequences are deleted)")));
                    }
                    *v = serde_json::json!(n);
                }
            }
        }
        // `sequence=ID` on a command of the open sequence that takes no `sequence`: that sequence is opened first
        // (one call instead of sequence.open + the command)
        if self.exec_depth == 0
            && !param_check::documents(spec.params, "sequence")
            && let Some(q) = params.get("sequence").cloned()
            && let Ok(seq) = verbs::item_ref(self, &q, "sequence")
            && self.project.sequence(ItemId(seq)).is_some()
        {
            self.execute("sequence.open", serde_json::json!({ "item": seq }))?;
            if let Some(o) = params.as_object_mut() {
                o.remove("sequence");
            }
        }
        // clips named in the call are selected for the command; the user's own selection comes back after it
        let user_selection = (self.exec_depth == 0).then(|| self.state.selection.clone());
        let params = if self.exec_depth == 0 { self.select_explicit_clips(spec, params)? } else { params };
        let restore_selection = user_selection.filter(|s0| *s0 != self.state.selection);
        if self.exec_depth == 0 && spec.journal && self.trim_play.active() {
            self.settle_trim_playback(id);
        }
        if let Err(why) = (spec.enabled)(self) {
            let e = EngineError::Disabled(id.to_string(), why);
            if self.exec_depth == 0 {
                self.log.push(panels::Level::Warning, id, e.to_string());
            }
            return Err(e);
        }
        // L10: `at` / `until` as seconds or "marker:<ref>" become the command's own time params
        let mut params = params;
        let cue_link = narration::resolve_cue_params(self, id, &mut params)?;
        // cut commands snap their cuts to clean points (`"snap": false` turns it off; the commands never see the flag)
        let (snap_flag, snap_before) = if self.exec_depth == 0 { audio_snap::before(self, id, &mut params) } else { (None, None) };
        // Shared param checks for calls from outside (UI, CLI, control channel, MCP): params must be
        // an object; off-doc types, ranges and unknown keys become warnings. Nested calls are the
        // engine's own.
        let warnings = if self.exec_depth == 0 {
            match param_check::check(spec.params, &params) {
                Ok(mut w) => {
                    param_check::point_to_commands(id, &mut w);
                    w
                }
                Err(msg) => {
                    let e = EngineError::BadParams { cmd: id.to_string(), msg };
                    self.log.push(panels::Level::Error, id, e.to_string());
                    return Err(e);
                }
            }
        } else {
            Vec::new()
        };
        // A failed command leaves no undo step behind: an edit it committed before failing is rolled
        // back. (Commands that replace the project without an undo step, such as recovering a
        // journal whose rewrite then fails, keep what they did and report the failure.)
        let outer = self.exec_depth == 0;
        let before = outer.then(|| (self.project.clone(), self.history.clone(), self.is_dirty()));
        self.exec_depth += 1;
        // Last-resort guard: a panic in a command (a bug that escaped the never-crash rules)
        // becomes an error for the caller (UI, CLI, control channel, MCP) instead of taking the
        // session and its unsaved project down. The panic hook has logged where it happened.
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (spec.run)(self, &params)))
            .unwrap_or_else(|_| Err(EngineError::Other(format!("internal error in `{id}` (see the crash log); the command did not complete"))));
        self.exec_depth -= 1;
        let mut r = r;
        if let Some(s0) = restore_selection {
            self.state.selection = s0;
        }
        // a command that left the project as it was (a dry run) made no cuts to snap: snapping then
        // changed the timeline outside any undo step
        let unchanged = before.as_ref().is_some_and(|(p, _, _)| Arc::ptr_eq(p, &self.project));
        if let (Ok(v), Some(b), false) = (&mut r, snap_before, unchanged) {
            self.exec_depth += 1;
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| audio_snap::after(self, b, &params, v)));
            self.exec_depth -= 1;
        }
        // crossfades move with their joins, whatever moved the clips (speed, insert, ripple, trim)
        if r.is_ok()
            && let Some((p0, _, _)) = &before
            && !Arc::ptr_eq(p0, &self.project)
        {
            cut_framework::transitions_follow(p0, self);
        }
        if snap_flag == Some(false)
            && let Some(o) = params.as_object_mut()
        {
            o.insert("snap".into(), Value::Bool(false));
        }
        if let (Ok(v), Some(link)) = (&r, cue_link) {
            narration::record_link(self, v, link);
        }
        // A short edited on its own (ripple delete, tighten, caption edits...) and nested on a review timeline: the
        // nest follows its new length and the review's copy of the shorts' captions is made again (as shorts.make does
        // when it rebuilds a short). Part of the command's own undo step.
        if r.is_ok()
            && let Some((before, _, _)) = &before
            && !id.starts_with("shorts.")
            && !matches!(id, "edit.undo" | "edit.redo")
            && !id.starts_with("history.")
            && !id.starts_with("file.")
            && let Some(seq) = self.state.active_sequence
            && let (Some(old), Some(new)) = (before.sequence(seq), self.project.sequence(seq))
            && (old.duration() != new.duration() || old.caption_tracks != new.caption_tracks)
        {
            let old_len = old.duration();
            let lines = job_commands::follow_short_edit(self, seq, old_len);
            if let (Ok(Value::Object(m)), false) = (&mut r, lines.is_empty()) {
                let mut all: Vec<String> =
                    m.get("relay").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
                all.extend(lines);
                job_commands::last_layouts(&mut all);
                m.insert("relay".into(), serde_json::json!(all));
            }
        }
        if r.is_ok()
            && let Some((_, history, dirty)) = &before
        {
            self.one_step_per_command(id, history, *dirty);
        }
        if r.is_err()
            && let Some((project, history, dirty)) = before
            && self.history.undo.last().is_some_and(|(_, p)| !history.undo.iter().any(|(_, q)| Arc::ptr_eq(p, q)))
        {
            self.project = project;
            self.history = history;
            self.bump();
            if !dirty {
                self.saved_revision = self.revision;
            }
        }
        if self.exec_depth == 0 {
            scene3d::free_helpers(&self.project);
        }
        // what helps the caller fix the call: unknown keys, and on failure ids that name nothing
        let notes = |msg: &str| {
            // a note about a param the error already names adds nothing
            let mut n: Vec<String> = warnings.iter().filter(|w| w.split('`').nth(1).is_none_or(|k| !msg.contains(&format!("`{k}`")))).cloned().collect();
            if outer {
                n.extend(param_check::unknown_ids(self, &params));
                // an `@name` the script could not resolve reached the command as text: say it names nothing, and why
                let names = params.as_object().into_iter().flat_map(|o| o.values()).flat_map(|v| match v {
                    Value::Array(a) => a.iter().collect::<Vec<_>>(),
                    other => vec![other],
                });
                for t in names.filter_map(Value::as_str).filter(|t| t.starts_with('@') && !msg.contains(*t)) {
                    if let Err(e) = verbs::item_ref(self, &Value::String(t.to_string()), "") {
                        n.push(e.to_string().trim_start_matches(": ").to_string());
                    }
                }
            }
            n.join("; ")
        };
        let r = match r {
            // a command that answers nothing still says what it ignored
            Ok(Value::Null) if !warnings.is_empty() => Ok(serde_json::json!({"paramWarnings": warnings})),
            Ok(Value::Object(mut m)) if !warnings.is_empty() => {
                // the command's own warnings (keys inside its params) stay next to the unknown-key ones
                let mut warnings = warnings.clone();
                if let Some(Value::Array(own)) = m.remove("paramWarnings") {
                    warnings.extend(own.into_iter().filter_map(|w| w.as_str().map(str::to_string)));
                }
                m.insert("paramWarnings".into(), serde_json::json!(warnings));
                Ok(Value::Object(m))
            }
            Err(EngineError::BadParams { cmd, msg }) => match notes(&msg) {
                n if n.is_empty() => Err(EngineError::BadParams { cmd, msg }),
                n => Err(EngineError::BadParams { cmd, msg: format!("{msg} ({n})") }),
            },
            Err(EngineError::Other(msg)) => match notes(&msg) {
                n if n.is_empty() => Err(EngineError::Other(msg)),
                n => Err(EngineError::Other(format!("{msg} ({n})"))),
            },
            r => r,
        };
        if self.exec_depth == 0
            && let Err(e) = &r
        {
            self.log.push(panels::Level::Error, id, e.to_string());
        }
        self.sync_persistence();
        // playback reads the newest snapshot (mixer moves, mutes… are heard while playing)
        self.previews.live.publish_project(self.project.clone());
        if r.is_ok() && spec.journal {
            self.journal.push((id.to_string(), params));
            if self.journal.len() > 10_000 {
                self.journal.drain(..1000);
            }
        }
        r
    }

    /// One command, one undo step (checked by `tests/undo_fuzz.rs`): the steps a command left
    /// through the commands it ran itself (Color Grade applied first, a caption track made
    /// first) fold into one step, and a step that changed nothing (Clear In with no In set) is
    /// dropped, with the Redo list it cleared, so Undo never seems to do nothing.
    fn one_step_per_command(&mut self, id: &str, history: &History, dirty: bool) {
        // Undo / Redo / History move through the steps; a dynamic trim keeps a temporary window
        if matches!(id, "edit.undo" | "edit.redo") || id.starts_with("history.") || self.history.limit == usize::MAX {
            return;
        }
        // the new steps are the ones above the step that was on top (the oldest may have been
        // evicted at the History States cap)
        let pushed = match history.undo.last() {
            None => self.history.undo.len(),
            Some((_, top)) => match self.history.undo.iter().rposition(|(_, p)| Arc::ptr_eq(p, top)) {
                Some(i) => self.history.undo.len() - 1 - i,
                None => return,
            },
        };
        if pushed == 0 {
            return;
        }
        // the steps changed nothing when the project is the one the oldest new step keeps (not the
        // one this command started from: committing a dynamic trim adds the step for a change
        // made live before it)
        let Some(base) = self.history.undo.len().checked_sub(pushed).and_then(|i| self.history.undo.get(i)).map(|u| u.1.clone()) else { return };
        if *self.project == *base {
            self.history = history.clone();
            if !dirty {
                self.saved_revision = self.revision;
            }
        } else if pushed > 1 {
            let label = self.history.undo.last().map(|u| u.0.clone()).unwrap_or_default();
            self.history.squash_last(pushed, &label);
        }
    }

    /// Another command arrives while trim-mode playback runs: a dynamic trim is committed first
    /// (so e.g. Undo undoes it as one step); loop playback stops unless it is a trim command.
    fn settle_trim_playback(&mut self, id: &str) {
        const LIVE: [&str; 6] = ["trim.shuttle", "trim.drag", "trim.tick", "trim.shuttleStop", "trim.cancelDynamic", "trim.playAround"];
        if LIVE.contains(&id) {
            return;
        }
        if self.trim_play.dynamic.is_some() {
            trim::commit(self);
        }
        if !id.starts_with("trim.") {
            self.trim_play.around = None;
        }
    }

    pub fn is_enabled(&self, id: &str) -> bool {
        (self.markers_enabled || !commands::is_annotation_marker_command(id)) && commands::find(id).is_some_and(|c| (c.enabled)(self).is_ok())
    }

    /// Apply an undoable project edit. The closure gets a mutable copy; on error nothing changes.
    /// Sequences the edit left alone stay shared with the undo step (see [`untouched_sequence`]).
    pub fn edit<R>(&mut self, label: &str, f: impl FnOnce(&mut Project, &mut EditorState) -> Result<R>) -> Result<R> {
        match self.history.gesture.clone() {
            Some(key) => self.edit_merged(label, &key, f),
            None => self.push_edit(label, f),
        }
    }

    fn push_edit<R>(&mut self, label: &str, f: impl FnOnce(&mut Project, &mut EditorState) -> Result<R>) -> Result<R> {
        let mut p = (*self.project).clone();
        let mut st = self.state.clone();
        let r = f(&mut p, &mut st)?;
        self.commit_edit(label, p, st);
        Ok(r)
    }

    /// The undo step of [`Session::push_edit`] for a project already edited elsewhere (a scratch
    /// session's result, see `podcast_sources::atomic`): no copy of the project is made.
    pub(crate) fn commit_edit(&mut self, label: &str, mut p: Project, st: EditorState) {
        for (id, item) in p.items.iter_mut() {
            if untouched_sequence(item, &self.project, *id) {
                continue;
            }
            if let Some(sequence) = item.as_sequence_mut() {
                if let Some(old) = self.project.sequence(*id) {
                    clip_ops::refit_time_remap(sequence, old);
                }
                sequence.prune_stacks();
            }
        }
        let old = std::mem::replace(&mut self.project, Arc::new(p));
        self.history.undo.push((label.to_string(), old));
        // the History States preference trims further, below the session's cap (a cap of
        // usize::MAX is a dynamic trim's temporary window: nothing is evicted then)
        let states = (self.prefs.general.history_states as usize).clamp(1, HISTORY_LIMIT);
        let cap = if self.history.limit == usize::MAX { usize::MAX } else { self.history.limit.min(states) };
        let excess = self.history.undo.len().saturating_sub(cap);
        self.history.undo.drain(..excess);
        self.history.redo.clear();
        self.history.merge_key = None;
        self.state = st;
        self.bump();
    }

    /// Like [`Session::edit`], but consecutive calls with the same `key` (and no other edit in
    /// between) share one undo step: dragging a control is one undoable change.
    pub fn edit_merged<R>(&mut self, label: &str, key: &str, f: impl FnOnce(&mut Project, &mut EditorState) -> Result<R>) -> Result<R> {
        // a running gesture outranks the caller's key: one drag, one step
        let key = self.history.gesture.clone().unwrap_or_else(|| key.to_string());
        let merge = self.history.merge_key.as_deref() == Some(key.as_str()) && self.history.undo.last().is_some_and(|u| u.0 == label);
        if !merge {
            let r = self.push_edit(label, f)?;
            self.history.merge_key = Some(key);
            return Ok(r);
        }
        let mut p = (*self.project).clone();
        let mut st = self.state.clone();
        let r = f(&mut p, &mut st)?;
        // Time Remapping lengths are refit against the state before the gesture, so a long drag
        // does not accumulate frame rounding
        let before = self.history.undo.last().map(|u| u.1.clone()).unwrap_or_else(|| self.project.clone());
        for (id, item) in p.items.iter_mut() {
            if untouched_sequence(item, &self.project, *id) {
                continue;
            }
            if let Some(sequence) = item.as_sequence_mut() {
                if let Some(old) = before.sequence(*id) {
                    clip_ops::refit_time_remap(sequence, old);
                }
                sequence.prune_stacks();
            }
        }
        self.project = Arc::new(p);
        self.state = st;
        self.bump();
        Ok(r)
    }

    /// Edit the active sequence with the edit-algebra context.
    pub fn edit_sequence<R>(&mut self, label: &str, f: impl FnOnce(&mut Sequence, &mut EditCtx, &mut EditorState) -> Result<R>) -> Result<R> {
        self.edit_sequence_with(label, false, f)
    }

    /// [`Session::edit_sequence`] for edits that make copies of clips (razor, paste, Alt-drag):
    /// a new clip of a native graphic gets its own composition in the same undo step, so editing
    /// one copy never changes the other (see `podcast_graphics::unshare_new_clips`).
    pub(crate) fn edit_sequence_copies<R>(&mut self, label: &str, f: impl FnOnce(&mut Sequence, &mut EditCtx, &mut EditorState) -> Result<R>) -> Result<R> {
        self.edit_sequence_with(label, true, f)
    }

    fn edit_sequence_with<R>(&mut self, label: &str, copies: bool, f: impl FnOnce(&mut Sequence, &mut EditCtx, &mut EditorState) -> Result<R>) -> Result<R> {
        let seq_id = self.state.active_sequence.ok_or(EngineError::NoSequence)?;
        let media = self.media.clone();
        // media lengths and starts are read from the project as it was before the edit (the same
        // content as `p` here): sharing it instead of copying the whole project for every edit
        let project_snapshot = self.project.clone();
        self.edit(label, move |p, st| {
            let snap = project_snapshot.clone();
            let durations = move |id: ItemId| -> Option<Tick> { media_duration(&project_snapshot, &media, id) };
            let starts = move |id: ItemId| media_start(&snap, id);
            let min = p.sequence(seq_id).map(|s| s.settings.frame_rate.frame_duration()).unwrap_or(Tick(1));
            let mut next = p.next_id;
            let before: std::collections::HashSet<ClipId> = if copies {
                p.sequence(seq_id).into_iter().flat_map(|q| q.all_tracks()).flat_map(|t| &t.items).map(|c| c.id).collect()
            } else {
                Default::default()
            };
            let r = {
                let seq = p.sequence_mut(seq_id).ok_or(EngineError::NoSequence)?;
                let mut ctx = EditCtx { next_id: &mut next, media_duration: &durations, media_start: &starts, min_duration: min };
                let result = f(seq, &mut ctx, st)?;
                seq.prune_stacks();
                result
            };
            p.next_id = next;
            if copies {
                crate::podcast_graphics::unshare_new_clips(p, seq_id, &before);
            }
            if let Some(s) = p.sequence(seq_id) {
                s.check().map_err(EngineError::Other)?;
            }
            Ok(r)
        })
    }

    /// Run an edit on a copy of the active sequence (nothing changes, no undo step): live drag
    /// previews show exactly what the command will do on release. None when there is no sequence
    /// or the edit fails.
    pub fn preview_sequence<R>(&self, f: impl FnOnce(&mut Sequence, &mut EditCtx) -> Result<R>) -> Option<(Sequence, R)> {
        let seq = self.active_sequence()?;
        let mut work = seq.clone();
        let durations = |id: ItemId| media_duration(&self.project, &self.media, id);
        let starts = |id: ItemId| media_start(&self.project, id);
        let mut next = self.project.next_id;
        let mut ctx = EditCtx { next_id: &mut next, media_duration: &durations, media_start: &starts, min_duration: seq.settings.frame_rate.frame_duration() };
        let r = f(&mut work, &mut ctx).ok()?;
        Some((work, r))
    }

    pub fn undo(&mut self) -> Option<String> {
        let (label, prev) = self.history.undo.pop()?;
        self.history.merge_key = None;
        let cur = std::mem::replace(&mut self.project, prev);
        self.back_to_parent_versions(&cur);
        self.history.redo.push((label.clone(), cur));
        self.fix_state();
        self.bump();
        Some(label)
    }

    /// After an undo: a version the undone step made (`revision.apply`, `bobblehead.make`) is gone, so its tab shows
    /// the version it was made from again (`appa.versionParent` of the same edit, found in `undone`).
    fn back_to_parent_versions(&mut self, undone: &assembly_project::Project) {
        let parent_of = |id: ItemId| -> Option<ItemId> {
            let meta = &undone.item(id)?.metadata;
            let (edit, parent) = (meta.get("appa.edit")?, meta.get("appa.versionParent")?);
            undone.items.values().find(|it| it.metadata.get("appa.edit") == Some(edit) && it.metadata.get("appa.version") == Some(parent)).map(|it| it.id)
        };
        for k in 0..self.state.open_sequences.len() {
            let id = self.state.open_sequences[k];
            let Some(parent) = parent_of(id).filter(|p| self.project.sequence(id).is_none() && self.project.sequence(*p).is_some()) else { continue };
            if self.state.open_sequences.contains(&parent) {
                continue;
            }
            self.state.open_sequences[k] = parent;
            if self.state.active_sequence == Some(id) {
                self.state.active_sequence = Some(parent);
            }
        }
        if let Some(parent) = self.state.active_sequence.filter(|id| self.project.sequence(*id).is_none()).and_then(parent_of)
            && self.project.sequence(parent).is_some()
        {
            self.state.active_sequence = Some(parent);
        }
    }

    pub fn redo(&mut self) -> Option<String> {
        let (label, next) = self.history.redo.pop()?;
        self.history.merge_key = None;
        let restored_sequence = next.sequences().find(|item| self.project.sequence(item.id).is_none()).map(|item| item.id);
        let cur = std::mem::replace(&mut self.project, next);
        self.history.undo.push((label.clone(), cur));
        self.fix_state();
        if let Some(sequence) = restored_sequence {
            self.state.active_sequence = Some(sequence);
            if !self.state.open_sequences.contains(&sequence) {
                self.state.open_sequences.push(sequence);
            }
        }
        self.bump();
        Some(label)
    }

    /// Drop dangling references after undo/redo/delete.
    pub fn fix_state(&mut self) {
        let p = self.project.clone();
        if let Some(m) = self.state.selected_mask {
            let ok =
                self.active_sequence().and_then(|q| q.find_item(m.clip)).and_then(|(_, it)| it.effects.get(m.effect)).is_some_and(|e| m.mask < e.masks.len());
            if !ok {
                self.state.selected_mask = None;
            }
        }
        if let Some(s) = self.state.active_sequence
            && p.sequence(s).is_none()
        {
            self.state.active_sequence = p.sequences().next().map(|i| i.id);
        }
        self.state.open_sequences.retain(|s| p.sequence(*s).is_some());
        if let Some(s) = self.state.source_item
            && p.item(s).is_none()
        {
            self.state.source_item = None;
        }
        if let Some(seq) = self.state.active_sequence.and_then(|s| p.sequence(s)) {
            self.state.selection.retain(|c| seq.find_item(*c).is_some());
            self.state.caption_selection.retain(|c| seq.find_caption(*c).is_some());
        } else {
            self.state.selection.clear();
            self.state.caption_selection.clear();
        }
        self.state.project_selection.retain(|i| p.item(*i).is_some());
    }

    fn bump(&mut self) {
        self.revision += 1;
        self.events.push(Event::ProjectChanged { revision: self.revision });
    }

    pub fn toast(&mut self, msg: impl Into<String>) {
        let message = msg.into();
        self.log.push(panels::Level::Info, "app", message.clone());
        self.events.push(Event::Toast { message, error: false });
    }

    /// An error message for the user (a toast, and an Events panel entry from `source`).
    pub fn error_toast(&mut self, source: &str, msg: impl Into<String>) {
        let message = msg.into();
        self.log.push(panels::Level::Error, source, message.clone());
        self.events.push(Event::Toast { message, error: true });
    }

    pub fn drain_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.events)
    }

    // ---- accessors ----

    pub fn active_sequence(&self) -> Option<&Sequence> {
        self.state.active_sequence.and_then(|s| self.project.sequence(s))
    }

    pub fn playhead(&self) -> Tick {
        self.state.active_sequence.and_then(|s| self.state.playheads.get(&s).copied()).unwrap_or_default()
    }

    pub fn set_playhead(&mut self, t: Tick) {
        let rate = self.active_sequence().map(|s| s.settings.frame_rate).unwrap_or_default();
        self.place_playhead(rate.snap(t.max(Tick::ZERO)));
    }

    /// AUD-079: the playhead on the audio sample grid (Show Audio Time Units), between frames.
    /// Edits keep working in exact `Tick`s; frame steps from here go to frame boundaries again.
    pub fn set_playhead_sample(&mut self, t: Tick) {
        let sr = self.active_sequence().map_or(48_000, |s| s.settings.sample_rate.max(1)) as i64;
        self.place_playhead(Tick::from_units(t.max(Tick::ZERO).to_units_floor(sr), sr));
    }

    fn place_playhead(&mut self, t: Tick) {
        if let Some(s) = self.state.active_sequence {
            self.state.playheads.insert(s, t);
            if self.state.selection_follows_playhead {
                sequence_tools::select_under_playhead(self);
            }
        }
    }

    pub fn sequence_rate(&self) -> FrameRate {
        self.active_sequence().map(|s| s.settings.frame_rate).unwrap_or_default()
    }

    pub fn targeting(&self) -> Targeting {
        let Some(sid) = self.state.active_sequence else { return Targeting::default() };
        if let Some(t) = self.state.targeting.get(&sid) {
            return t.clone();
        }
        // Default: V1/A1 patched and all tracks targeted.
        let seq = self.active_sequence();
        Targeting {
            targeted: seq.map(|s| s.all_tracks().map(|t| t.id).collect()).unwrap_or_default(),
            video_dest: seq.and_then(|s| s.video_tracks.first().map(|t| t.id)),
            audio_dest: seq.and_then(|s| s.audio_tracks.first().map(|t| t.id)),
            audio_channel_dests: Vec::new(),
        }
    }

    /// The media source for an item (creating it on first use).
    pub fn source(&self, item: ItemId) -> Option<assembly_media::SharedSource> {
        self.media.source_for(&self.project, item, &*self.services)
    }

    /// The pool a job reads media from: a private one ([`MediaPool::private_pool`]) when it runs
    /// in the background, so it never seeks the decoders (or moves the audio state) the monitors
    /// and playback read (docs/perf-lanes/decoders.md); the shared one when the caller waits for
    /// it (`{"wait": true}`, headless runs, the web build: nothing plays meanwhile).
    pub(crate) fn job_media(&self, wait: bool) -> Arc<MediaPool> {
        if wait || cfg!(target_arch = "wasm32") { self.media.clone() } else { self.media.private_pool() }
    }

    /// Render the active sequence at the playhead in its working colour space (HDR values kept;
    /// for scopes and analysis).
    pub fn render_program_working(&self, scale: f32) -> Option<assembly_render::Image> {
        let seq = self.state.active_sequence?;
        let scale = render_scale(scale);
        let provider = self.media.provider(self.project.clone(), self.services.clone());
        let opts = assembly_render::RenderOptions { scale, working_output: true, ..Default::default() };
        Some(assembly_render::render_sequence(&self.project, seq, self.playhead(), opts, &provider))
    }

    /// Render the active sequence at the playhead (CPU reference path).
    pub fn render_program(&self, scale: f32) -> Option<assembly_render::Image> {
        let seq = self.state.active_sequence?;
        let scale = render_scale(scale);
        let provider = self.media.provider(self.project.clone(), self.services.clone());
        let opts = assembly_render::RenderOptions { scale, captions: true, ..Default::default() };
        Some(assembly_render::render_sequence(&self.project, seq, self.playhead(), opts, &provider))
    }
}

/// A render scale from a caller (CLI `--scale`, MCP): non-finite or non-positive means full size;
/// at most 4x, at least 1%.
fn render_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 { scale.clamp(0.01, 4.0) } else { 1.0 }
}

/// The earliest media time clips of an item may show: a subclip that restricts trims starts at its
/// In point, everything else at 0.
pub fn media_start(p: &Project, id: ItemId) -> Tick {
    match p.item(id).map(|i| &i.kind) {
        Some(assembly_project::ItemKind::Subclip { range, restrict_trims: true, .. }) => range.start,
        _ => Tick::ZERO,
    }
}

/// Media duration of an item (None for stills/adjustment layers = unlimited handles).
pub fn media_duration(p: &Project, _pool: &MediaPool, id: ItemId) -> Option<Tick> {
    let it = p.item(id)?;
    match &it.kind {
        assembly_project::ItemKind::Media(m) => match m.info.kind {
            assembly_media::MediaKind::Still | assembly_media::MediaKind::Synthetic => None,
            _ => Some(m.duration()),
        },
        assembly_project::ItemKind::Sequence(s) => Some(s.duration()),
        // a subclip that restricts trims ends at its Out point; otherwise its parent's media is the limit
        assembly_project::ItemKind::Subclip { range, restrict_trims: true, .. } => Some(range.end()),
        assembly_project::ItemKind::Subclip { parent, .. } => media_duration(p, _pool, *parent),
        assembly_project::ItemKind::AdjustmentLayer { .. } | assembly_project::ItemKind::Graphic { .. } => None,
        assembly_project::ItemKind::Scene3d(sc) => Some(sc.duration()),
    }
}

#[cfg(test)]
mod aaf_omf_tests;
#[cfg(test)]
mod audio_effects_tests;
#[cfg(test)]
mod autosave_tests;
#[cfg(test)]
mod background_readers_tests;
#[cfg(test)]
mod clip_ops_tests;
#[cfg(test)]
mod color_tests;
#[cfg(test)]
mod edit_apply_tests;
#[cfg(test)]
mod edit_fixes_tests;
#[cfg(test)]
mod essential_sound_tests;
#[cfg(test)]
mod export_tests;
#[cfg(test)]
mod file_tests;
#[cfg(test)]
mod forgiving_calls_tests;
#[cfg(test)]
mod image_sequence_tests;
#[cfg(test)]
mod interchange_tests;
#[cfg(test)]
mod job_commands_tests;
#[cfg(test)]
mod keyboard_tests;
#[cfg(test)]
mod marker_tools_tests;
#[cfg(test)]
mod masks_tests;
#[cfg(test)]
mod measure_tests;
#[cfg(test)]
mod media_browser_tests;
#[cfg(test)]
mod media_test_util;
#[cfg(test)]
mod mixer_tests;
#[cfg(test)]
mod multicam_tests;
#[cfg(test)]
mod narration_tests;
#[cfg(test)]
mod nested_captions_tests;
#[cfg(test)]
mod notes_tests;
#[cfg(test)]
mod panels_tests;
#[cfg(test)]
mod plugins_tests;
#[cfg(test)]
mod presets_tests;
#[cfg(test)]
mod previews_tests;
#[cfg(test)]
mod project_manager_tests;
#[cfg(test)]
mod project_panel_tests;
#[cfg(test)]
mod proxies_tests;
#[cfg(test)]
mod qc_captions_tests;
#[cfg(test)]
mod qc_tests;
#[cfg(test)]
mod relink_tests;
#[cfg(test)]
mod remix_tests;
#[cfg(test)]
mod renamed_tests;
#[cfg(test)]
mod review_bigchange_tests;
#[cfg(test)]
mod review_plan_tests;
#[cfg(test)]
mod revisions_tests;
#[cfg(test)]
mod scopes_tests;
#[cfg(test)]
mod sequence_tools_tests;
#[cfg(test)]
mod settings_tests;
#[cfg(test)]
mod shortcuts_tests;
#[cfg(test)]
mod stills_depth_tests;
#[cfg(test)]
mod subjects_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod text_edit_tests;
#[cfg(test)]
mod transcript_answers_tests;
#[cfg(test)]
mod transcript_tests;
#[cfg(test)]
mod trim_tests;
#[cfg(test)]
mod version_mix_tests;
#[cfg(test)]
mod vfx_tests;
#[cfg(test)]
mod voiceover_tests;
#[cfg(test)]
mod w3_edit_tests;
