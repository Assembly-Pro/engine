//! Export mode for every client: export presets (built-in + the user's), building
//! [`ExportSettings`] from a preset plus overrides, the export queue and Quick Export.
//!
//! - **Presets.** Built-ins come from [`assembly_export::presets`]; user presets and favourites
//!   persist in `<data dir>/export-presets.json`
//!   (`{"format": "assembly.export-presets", "version": 1, "presets": […], "favorites": […]}`); the
//!   same format is used to import / export preset files. A user preset shadows a built-in of the
//!   same name. Names compare case- and punctuation-insensitively.
//! - **Settings.** Every export command takes `preset` (a name), `settings` (an
//!   [`ExportSettings`] JSON object in camelCase, merged over the preset) and a few flat
//!   overrides (`format`, `width`/`height`, `fps`, `bitrateKbps`, …), plus `path`, `sequence` and
//!   `range` (`entire` | `inOut` | `workArea` | `custom` with `start…` / `end…` times).
//! - **Queue** (not saved with the project; kept across quit in `<data dir>/export-queue.json`,
//!   items encoding at quit come back Ready and the queue comes back stopped).
//!   `export.queue.add` snapshots the project and resolves the settings; `export.queue.start` encodes the ready items one after
//!   another as ordinary background jobs ([`crate::Job`], visible in `jobs.list`); the frontend's
//!   per-frame [`Session::poll_persistence`] (or `export.queue.list`) advances it.
//! - **Quick Export** (`export.quick`): the active sequence with a preset (the last one used,
//!   initially Match Source – Adaptive High Bitrate) to a default path next to the project.
//!
//! Commands: `export.presets.{list,get,save,delete,favorite,import,export}`, `export.formats`,
//! `export.resolve`, `export.queue.{add,list,start,stop,cancel,retry,remove,move,clear,pause,duplicate}`,
//! `export.quick`; `file.exportMedia` uses the same settings builder.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use assembly_export::presets::{DEFAULT_PRESET, preset_key};
use assembly_export::{ExportPreset, ExportSettings, Format};
use assembly_project::{ItemId, Project};
use assembly_time::{FrameRate, Tick, TimeRange};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, always, bad, bool_p, f64_p, has_seq, str_p, u64_p};
use crate::{EngineError, Event, Result, Session};

pub const FILE_FORMAT: &str = "assembly.export-presets";
/// The tag preset files carried before the rename; still read.
const OLD_FILE_FORMAT: &str = "filmcraft.export-presets"; // rename-keep
const LIBRARY_FILE: &str = "export-presets.json";

// ---------------------------------------------------------------------------------------------
// preset library
// ---------------------------------------------------------------------------------------------

#[derive(Default, Serialize, Deserialize)]
struct PresetFile {
    format: String,
    version: u32,
    #[serde(default)]
    presets: Vec<ExportPreset>,
    #[serde(default)]
    favorites: Vec<String>,
}

/// User export presets and favourites (+ where they persist).
#[derive(Clone, Default)]
pub struct ExportPresetLibrary {
    pub user: Vec<ExportPreset>,
    /// Favourite preset names (built-in or user).
    pub favorites: Vec<String>,
    dir: Option<PathBuf>,
    load_error: Option<String>,
}

impl ExportPresetLibrary {
    /// Persist in `data_dir` (and load what is there).
    pub fn set_dir(&mut self, data_dir: &Path) {
        self.dir = Some(data_dir.to_path_buf());
        let path = data_dir.join(LIBRARY_FILE);
        let loaded = match std::fs::read(&path) {
            Ok(bytes) => parse_file(&bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                self.load_error = None;
                return;
            }
            Err(e) => Err(e.to_string()),
        };
        match loaded {
            Ok(f) => {
                self.user = f.presets;
                self.favorites = f.favorites;
                self.load_error = None;
            }
            Err(e) => {
                let message = format!("{}: {e}", path.display());
                log::warn!("{message}");
                self.load_error = Some(message);
            }
        }
    }

    pub fn dir(&self) -> Option<&Path> {
        self.dir.as_deref()
    }

    fn persist(&self) -> std::result::Result<(), String> {
        if let Some(e) = &self.load_error {
            return Err(format!("preset library was not loaded: {e}; repair it and restart the app"));
        }
        let Some(d) = &self.dir else { return Ok(()) };
        let _ = std::fs::create_dir_all(d);
        assembly_format::atomic_write(&d.join(LIBRARY_FILE), &file_bytes(&self.user, &self.favorites)).map_err(|e| e.to_string())
    }

    /// Built-in and user presets (user presets shadow built-ins of the same name).
    pub fn all(&self) -> Vec<ExportPreset> {
        let mut v: Vec<ExportPreset> =
            assembly_export::builtin_presets().into_iter().filter(|b| !self.user.iter().any(|u| preset_key(&u.name) == preset_key(&b.name))).collect();
        v.extend(self.user.iter().cloned());
        v
    }

    pub fn find(&self, name: &str) -> Option<ExportPreset> {
        let k = preset_key(name);
        self.user.iter().find(|p| preset_key(&p.name) == k).cloned().or_else(|| assembly_export::presets::find_builtin(name))
    }

    pub fn is_favorite(&self, name: &str) -> bool {
        let k = preset_key(name);
        self.favorites.iter().any(|f| preset_key(f) == k)
    }
}

fn file_bytes(presets: &[ExportPreset], favorites: &[String]) -> Vec<u8> {
    let f = PresetFile { format: FILE_FORMAT.into(), version: 1, presets: presets.to_vec(), favorites: favorites.to_vec() };
    serde_json::to_vec_pretty(&f).unwrap_or_default()
}

fn parse_file(bytes: &[u8]) -> std::result::Result<PresetFile, String> {
    let f: PresetFile = serde_json::from_slice(bytes).map_err(|e| format!("not an export preset file: {e}"))?;
    if f.format != FILE_FORMAT && f.format != OLD_FILE_FORMAT {
        return Err(format!("not an export preset file (format `{}`)", f.format));
    }
    if f.version > 1 {
        return Err(format!("export preset file version {} is newer than this build reads (1)", f.version));
    }
    if let Some(p) = f.presets.iter().find(|p| p.name.trim().is_empty()) {
        return Err(format!("a preset has no name ({:?})", p.category));
    }
    Ok(f)
}

// ---------------------------------------------------------------------------------------------
// settings
// ---------------------------------------------------------------------------------------------

/// Deep-merge `patch` into `base` (objects merge, everything else replaces).
fn merge(base: &mut Value, patch: &Value) {
    match (base, patch) {
        (Value::Object(b), Value::Object(p)) => {
            for (k, v) in p {
                merge(b.entry(k.clone()).or_insert(Value::Null), v);
            }
        }
        (b, p) => *b = p.clone(),
    }
}

/// A frame rate from a number of frames per second (29.97 → 30000/1001) or "num/den".
pub fn parse_rate(v: &Value) -> Option<FrameRate> {
    if let Some(s) = v.as_str() {
        if let Some((n, d)) = s.split_once('/') {
            let n: i64 = n.trim().parse().ok()?;
            let d: i64 = d.trim().parse().ok()?;
            if n <= 0 || d <= 0 || n as i128 > d as i128 * 1000 {
                return None;
            }
            return Some(FrameRate::new(n, d));
        }
        return parse_rate(&json!(s.trim().parse::<f64>().ok()?));
    }
    let f = v.as_f64().filter(|f| *f > 0.0 && *f <= 1000.0)?;
    let ntsc = [(23.976, FrameRate::FPS_23_976), (29.97, FrameRate::FPS_29_97), (59.94, FrameRate::FPS_59_94), (119.88, FrameRate::FPS_119_88)];
    if let Some((_, r)) = ntsc.iter().find(|(x, _)| (f - x).abs() < 0.01) {
        return Some(*r);
    }
    let (n, d) = if (f - f.round()).abs() < 1e-6 { (f.round() as i64, 1) } else { ((f * 1000.0).round() as i64, 1000) };
    (n > 0).then(|| FrameRate::new(n, d))
}

/// The preset named in `p` (or None), and the settings: preset ⊕ `settings` ⊕ flat overrides.
pub fn settings_from_params(s: &Session, p: &Value, cmd: &str) -> Result<(Option<ExportPreset>, ExportSettings)> {
    let preset = match str_p(p, "preset") {
        Some(name) => Some(s.export_presets.find(name).ok_or_else(|| bad(cmd, format!("no export preset named `{name}` (see export.presets.list)")))?),
        None => None,
    };
    let mut settings = preset.as_ref().map(|x| x.settings.clone()).unwrap_or_default();
    // Generated captions were previously burned-in media; retain that default on C tracks.
    // Explicit settings / flat overrides below still choose sidecar-only or no captions.
    let sequence = u64_p(p, "sequence").map(ItemId).or(s.state.active_sequence);
    if sequence.and_then(|id| s.project.sequence(id)).is_some_and(|q| q.caption_tracks.iter().any(|t| t.captions.iter().any(|c| !c.media.is_empty()))) {
        settings.burn_captions = true;
    }
    if preset.is_none()
        && let Some(f) = str_p(p, "format")
    {
        settings.format = Format::from_name(f).ok_or_else(|| bad(cmd, format!("unknown format `{f}`")))?;
    }
    if let Some(patch) = p.get("settings").filter(|v| v.is_object()) {
        let mut v = serde_json::to_value(&settings).map_err(|e| EngineError::Other(e.to_string()))?;
        merge(&mut v, patch);
        settings = serde_json::from_value(v).map_err(|e| bad(cmd, format!("settings: {e}")))?;
    }
    // flat overrides (the original file.exportMedia parameters and a few common ones)
    if let Some(f) = str_p(p, "format") {
        settings.format = Format::from_name(f).ok_or_else(|| bad(cmd, format!("unknown format `{f}`")))?;
    }
    if let Some(v) = f64_p(p, "scale") {
        settings.scale = v as f32;
    }
    if let Some(v) = bool_p(p, "audio") {
        settings.include_audio = v;
    }
    if let Some(v) = u64_p(p, "quality") {
        settings.quality = v.min(100) as u8;
    }
    if let Some(v) = u64_p(p, "bitrateKbps") {
        settings.bitrate_kbps = v as u32;
        settings.adaptive_bitrate = None;
    }
    if let Some(v) = u64_p(p, "maxBitrateKbps") {
        settings.max_bitrate_kbps = Some(v as u32);
    }
    if let Some(v) = str_p(p, "bitrateMode") {
        settings.bitrate_mode = serde_json::from_value(json!(v)).map_err(|_| bad(cmd, "bitrateMode: cbr | vbr1Pass | vbr2Pass"))?;
    }
    if let Some(v) = u64_p(p, "keyframeDistance") {
        settings.keyframe_distance = Some(v as u32);
    }
    if let Some(v) = bool_p(p, "burnCaptions") {
        settings.burn_captions = v;
    }
    if let Some(v) = str_p(p, "proresProfile") {
        settings.prores_profile = v.to_string();
    }
    if let Some(v) = str_p(p, "hevcProfile") {
        settings.hevc_profile = serde_json::from_value(json!(v)).map_err(|_| bad(cmd, "hevcProfile: main | main10"))?;
    }
    if let Some(v) = str_p(p, "dnxProfile") {
        settings.dnx_profile = v.to_string();
    }
    if let Some(v) = str_p(p, "mxfVideoCodec") {
        settings.mxf_video_codec = serde_json::from_value(json!(v)).map_err(|_| bad(cmd, "mxfVideoCodec: dnxhr | proRes | h264"))?;
    }
    if let Some(v) = bool_p(p, "sdr") {
        settings.sdr = v;
    }
    if let (Some(w), Some(h)) = (u64_p(p, "width"), u64_p(p, "height")) {
        settings.frame_size = Some((w as u32, h as u32));
    }
    if let Some(v) = p.get("fps") {
        settings.frame_rate = Some(parse_rate(v).ok_or_else(|| bad(cmd, "fps: a number (29.97) or \"num/den\""))?);
    }
    if let Some(v) = str_p(p, "captionSidecar") {
        settings.caption_sidecar = (!v.is_empty() && v != "none").then(|| v.to_ascii_lowercase());
    }
    if let Some(v) = f64_p(p, "loudnessLufs") {
        settings.effects.loudness.enabled = true;
        settings.effects.loudness.target_lufs = v;
    }
    // Captions the sequence shows are burned in unless the caller chose what happens to them (`burnCaptions`,
    // a sidecar, an embedded track): an export that silently drops them looks broken.
    let chosen = bool_p(p, "burnCaptions").is_some()
        || p.get("settings").is_some_and(|x| x.get("burnCaptions").is_some())
        || settings.embed_captions
        || settings.caption_sidecar.is_some();
    if !chosen && sequence.and_then(|id| s.project.sequence(id)).is_some_and(|q| shows_captions(&s.project, q)) {
        settings.burn_captions = true;
    }
    settings.validate().map_err(|e| bad(cmd, e.to_string()))?;
    Ok((preset, settings))
}

/// The sequence shows captions: its own (an enabled caption track with captions), or those of a sequence nested on it
/// that draws them in the picture ([`assembly_render::nest_shows_captions`]; a "Final" that nests a captioned "Short").
fn shows_captions(project: &Project, q: &assembly_project::Sequence) -> bool {
    let burn = assembly_render::RenderOptions { captions: true, ..Default::default() };
    q.caption_tracks.iter().any(|t| t.enabled && !t.captions.is_empty())
        || q.video_tracks
            .iter()
            .filter(|t| t.enabled)
            .flat_map(|t| t.items.iter())
            .filter(|c| c.enabled)
            .any(|c| project.sequence(c.item).is_some_and(|nested| assembly_render::nest_shows_captions(q, c, nested, burn)))
}

/// What an export command renders: `item` (a Project-panel clip, EXP-051) wrapped in a temporary
/// sequence, else the `sequence` param or the active sequence in the session's project.
pub fn export_source(s: &Session, p: &Value, cmd: &str) -> Result<(Arc<Project>, ItemId)> {
    match u64_p(p, "item") {
        Some(id) => clip_export_project(s, ItemId(id), cmd),
        None => Ok((s.project.clone(), sequence_param(s, p, cmd)?)),
    }
}

/// Export needs an open sequence or a clip selected in the Project panel (exported via `item`).
pub(crate) fn has_seq_or_clip(s: &Session) -> std::result::Result<(), String> {
    has_seq(s).or_else(|e| if s.state.project_selection.iter().any(|i| crate::clip_ops::media_root(&s.project, *i).is_some()) { Ok(()) } else { Err(e) })
}

/// A copy of the project with a temporary sequence (named after the clip, sized to it) that holds
/// the clip's In/Out range (or the subclip's range); the session's project is unchanged.
pub fn clip_export_project(s: &Session, item: ItemId, cmd: &str) -> Result<(Arc<Project>, ItemId)> {
    let mut p = (*s.project).clone();
    let name = p.item(item).ok_or_else(|| bad(cmd, "no such item"))?.name.clone();
    let (_, m, _) = crate::clip_ops::media_root(&p, item).ok_or_else(|| bad(cmd, "`item` must be a media clip or subclip"))?;
    let info = m.info.clone();
    let rate = crate::clip_ops::item_rate(&p, item);
    let range = crate::clip_ops::item_range(&p, item, s.prefs.timeline.still_duration(rate)).ok_or_else(|| bad(cmd, "no such item"))?;
    let mut settings = crate::commands::default_seq_settings_for(&info);
    settings.frame_rate = rate;
    let seq = p.new_sequence(&name, settings, 1, 1, None);
    let placed: Vec<_> = [(assembly_project::TrackKind::Video, info.video.is_some()), (assembly_project::TrackKind::Audio, info.audio.is_some())]
        .into_iter()
        .filter(|(_, has)| *has)
        .filter_map(|(kind, _)| p.make_track_item(item, kind, Tick::ZERO, range, rate).map(|ti| (kind, ti)))
        .collect();
    let q = p.sequence_mut(seq).ok_or(EngineError::NoSequence)?;
    for (kind, ti) in placed {
        let track = if kind == assembly_project::TrackKind::Video { q.video_tracks.first_mut() } else { q.audio_tracks.first_mut() };
        if let Some(t) = track {
            t.items.push(ti);
        }
    }
    Ok((Arc::new(p), seq))
}

/// The sequence an export command targets (`sequence` param, else the active one).
pub fn sequence_param(s: &Session, p: &Value, cmd: &str) -> Result<ItemId> {
    match u64_p(p, "sequence") {
        Some(id) => {
            let id = ItemId(id);
            s.project.sequence(id).map(|_| id).ok_or_else(|| bad(cmd, "no such sequence"))
        }
        None => s.state.active_sequence.ok_or(EngineError::NoSequence),
    }
}

fn target_time(s: &Session, project: &Project, seq: ItemId, p: &Value, prefix: &str) -> Option<Tick> {
    let q = project.sequence(seq)?;
    let rate = q.settings.frame_rate;
    let key = |suffix: &str| format!("{prefix}{suffix}");
    if let Some(t) = p.get(key("Time")).and_then(Value::as_i64) {
        return Some(Tick(t));
    }
    if let Some(f) = p.get(key("Frame")).and_then(Value::as_i64) {
        return Some(rate.tick_of(f));
    }
    if let Some(sec) = p.get(key("Seconds")).and_then(Value::as_f64) {
        return Some(Tick::from_seconds_f64(sec));
    }
    let tc = p.get(key("Timecode")).and_then(Value::as_str)?;
    assembly_time::parse_timecode(tc, rate, q.settings.drop_frame, rate.frame_at(s.playhead())).ok().map(|f| rate.tick_of(f))
}

/// Export ▸ Range: `entire` | `inOut` | `workArea` | `custom` (`start…` / `end…` times).
/// None = the default (In/Out when set, else the whole sequence); bare `start…` / `end…` times
/// without a `range` mean `custom`.
pub fn range_param(s: &Session, project: &Project, seq: ItemId, v: Option<&Value>, p: &Value, cmd: &str) -> Result<Option<TimeRange>> {
    let q = project.sequence(seq).ok_or(EngineError::NoSequence)?;
    let fd = q.settings.frame_rate.frame_duration();
    let whole = TimeRange::from_bounds(Tick::ZERO, q.duration().max(fd));
    let mode = match v {
        None | Some(Value::Null) if target_time(s, project, seq, p, "start").is_some() || target_time(s, project, seq, p, "end").is_some() => {
            "custom".to_string()
        }
        None | Some(Value::Null) => return Ok(None),
        Some(Value::String(m)) => m.to_ascii_lowercase().replace(['-', '_', ' ', '/'], ""),
        Some(o @ Value::Object(_)) => return range_param(s, project, seq, o.get("mode").or(Some(&json!("custom"))), o, cmd),
        Some(other) => return Err(bad(cmd, format!("range: unexpected {other}"))),
    };
    Ok(Some(match mode.as_str() {
        "entire" | "entiresequence" | "sequence" | "all" => whole,
        "inout" | "sequenceinout" => {
            let a = q.mark_in.unwrap_or(Tick::ZERO);
            let b = q.mark_out.map(|o| o + fd).unwrap_or(q.duration());
            TimeRange::from_bounds(a, b.max(a + fd))
        }
        "workarea" => q.work_area.ok_or_else(|| bad(cmd, "the sequence has no work area"))?,
        "custom" => {
            let a = target_time(s, project, seq, p, "start")
                .ok_or_else(|| bad(cmd, "custom range: need start (startTime / startSeconds / startFrame / startTimecode)"))?;
            let b = target_time(s, project, seq, p, "end").ok_or_else(|| bad(cmd, "custom range: need end (endTime / endSeconds / endFrame / endTimecode)"))?;
            if b <= a {
                return Err(bad(cmd, "custom range: end must be after start"));
            }
            TimeRange::from_bounds(a, b)
        }
        other => return Err(bad(cmd, format!("range `{other}`: entire | inOut | workArea | custom"))),
    }))
}

/// Where exports go when no path is given: next to the saved project, else ~/Movies, else the
/// home directory, else the temporary directory.
pub fn default_export_dir(s: &Session) -> PathBuf {
    if let Some(d) = s.path.as_deref().and_then(|p| Path::new(p).parent()).filter(|d| !d.as_os_str().is_empty()) {
        return d.to_path_buf();
    }
    if cfg!(target_arch = "wasm32") {
        // the web build's virtual file table: written files are offered as downloads
        return PathBuf::from("/exports");
    }
    if let Ok(h) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")) {
        let movies = Path::new(&h).join(if cfg!(windows) { "Videos" } else { "Movies" });
        return if movies.is_dir() { movies } else { PathBuf::from(h) };
    }
    crate::temp_dir()
}

fn file_safe(n: &str) -> String {
    let s: String = n.chars().map(|c| if c.is_alphanumeric() || " -_().".contains(c) { c } else { '_' }).collect();
    let s = s.trim().to_string();
    if s.is_empty() { "Export".into() } else { s }
}

/// `path` with the settings' extension (added when missing; image sequences keep theirs).
fn with_extension(path: &str, settings: &ExportSettings) -> String {
    let ext = settings.extension();
    match Path::new(path).extension().and_then(|e| e.to_str()) {
        Some(e) if e.eq_ignore_ascii_case(ext) || (settings.format == Format::TiffSequence && e.eq_ignore_ascii_case("tiff")) => path.to_string(),
        Some(_) if settings.is_image_sequence() || matches!(settings.format, Format::Aiff) => format!("{}.{ext}", path.rsplit_once('.').map_or(path, |x| x.0)),
        _ => format!("{path}.{ext}"),
    }
}

fn expand_home(p: &str) -> String {
    match (p.strip_prefix("~/"), crate::media_browser::std_home_dir()) {
        (Some(rest), Some(h)) => format!("{h}/{rest}"),
        _ => p.to_string(),
    }
}

/// Output path for `seq`: the `path` param (a file, or a directory ending in `/` or existing), else
/// `<default dir>/<sequence name>.<ext>`; `suffix` distinguishes several items.
fn output_path(s: &Session, project: &Project, p: &Value, seq: ItemId, settings: &ExportSettings, suffix: Option<usize>) -> String {
    let name = project.item(seq).map(|i| i.name.clone()).unwrap_or_else(|| "Sequence".into());
    let base = match str_p(p, "path").map(expand_home) {
        Some(x) if x.ends_with('/') || x.ends_with('\\') || Path::new(&x).is_dir() => Path::new(&x).join(file_safe(&name)).to_string_lossy().to_string(),
        Some(x) => x,
        None => default_export_dir(s).join(file_safe(&name)).to_string_lossy().to_string(),
    };
    let path = with_extension(&base, settings);
    match suffix {
        Some(n) if n > 0 => match path.rsplit_once('.') {
            Some((a, e)) => format!("{a}_{}.{e}", n + 1),
            None => format!("{path}_{}", n + 1),
        },
        _ => path,
    }
}

struct SidecarOutput {
    path: Option<String>,
    identity: Option<std::fs::Metadata>,
    complete: bool,
}

impl Drop for SidecarOutput {
    fn drop(&mut self) {
        if !self.complete
            && let (Some(path), Some(original)) = (&self.path, &self.identity)
        {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if std::fs::symlink_metadata(path).is_ok_and(|current| current.is_file() && current.dev() == original.dev() && current.ino() == original.ino())
                {
                    let _ = std::fs::remove_file(path);
                }
            }
            #[cfg(not(unix))]
            let _ = (path, original); // No reliable portable file identity: preserve user data.
        }
    }
}

/// The caption cues of `track` inside the export range, timed from the range start.
fn export_caption_doc(
    project: &Project,
    seq: ItemId,
    track: &assembly_project::CaptionTrack,
    settings: &ExportSettings,
) -> Result<assembly_captions::Document> {
    let range = assembly_export::export_range(project, seq, settings).map_err(|e| EngineError::Other(e.to_string()))?;
    let mut doc = assembly_captions::document_from_track(track, range.start);
    doc.cues.retain_mut(|cue| {
        cue.end = cue.end.min(range.duration);
        cue.start < cue.end
    });
    Ok(doc)
}

/// EXP-031: the parity-coded CEA-608 pop-on byte pairs (29.97 fps frames from the export start)
/// of the first caption track, for Captions ▸ Embed in Output File.
pub(crate) fn embedded_cc608(project: &Project, seq: ItemId, settings: &ExportSettings) -> Result<Vec<(i64, u8, u8)>> {
    let q = project.sequence(seq).ok_or(EngineError::NoSequence)?;
    let Some(track) = q.caption_tracks.first() else { return Ok(Vec::new()) };
    let doc = export_caption_doc(project, seq, track, settings)?;
    let parity = assembly_captions::cea608::with_parity;
    Ok(assembly_captions::scc::schedule(&doc).into_iter().map(|(f, (a, b))| (f, parity(a), parity(b))).collect())
}

/// Embed in Output File ▸ CEA-708: one caption distribution packet per 29.97 fps frame from the
/// export start (the same CEA-608 + CEA-708 service 1 data as an MCC sidecar); frames before the
/// first caption data carry empty packets.
pub(crate) fn embedded_cc708(project: &Project, seq: ItemId, settings: &ExportSettings) -> Result<Vec<(i64, Vec<u8>)>> {
    let q = project.sequence(seq).ok_or(EngineError::NoSequence)?;
    let Some(track) = q.caption_tracks.first() else { return Ok(Vec::new()) };
    let doc = export_caption_doc(project, seq, track, settings)?;
    let data = assembly_captions::mcc::cdp_frames(&doc, true, true);
    let lead = data.first().map_or(0, |(f, _)| (*f).max(0));
    let empty = (0..lead).map(|f| (f, assembly_captions::mcc::build_cdp(f as u16, &Default::default())));
    // strip the ancillary DID/SDID + count prefix: the track carries bare CDPs
    Ok(empty.chain(data).map(|(f, p)| (f, p[3..].to_vec())).collect())
}

/// Write the caption sidecar (`settings.caption_sidecar`) next to `path` for `range` of `seq`.
fn write_sidecar(s: &Session, project: &Project, seq: ItemId, settings: &ExportSettings) -> Result<Option<SidecarOutput>> {
    let Some(kind) = settings.caption_sidecar.as_deref() else { return Ok(None) };
    let q = project.sequence(seq).ok_or(EngineError::NoSequence)?;
    let Some(track) = q.caption_tracks.first() else { return Ok(None) };
    // GFX-035: every caption file format the captions crate writes, plus plain text
    let txt = kind.eq_ignore_ascii_case("txt");
    let format = match assembly_captions::Format::from_name(kind) {
        Some(f) => f,
        None if txt => assembly_captions::Format::Srt,
        None => return Err(bad("export", format!("caption sidecar `{kind}`: srt | vtt | scc | mcc | stl | ttml | dfxp | ass | txt"))),
    };
    let doc = export_caption_doc(project, seq, track, settings)?;
    let bytes = if txt {
        assembly_captions::write_plain_text(&doc).into_bytes()
    } else {
        assembly_captions::write(
            &doc,
            format,
            assembly_captions::WriteOptions {
                drop_frame: q.settings.drop_frame,
                rate: Some(q.settings.frame_rate),
                frame: Some((q.settings.width, q.settings.height)),
                ..Default::default()
            },
        )
    };
    let ext = if txt { "txt" } else { format.extension() };
    let path = format!("{}.{ext}", settings.path.rsplit_once('.').map_or(settings.path.as_str(), |x| x.0));
    let mut owned = SidecarOutput { path: None, identity: None, complete: false };
    if s.services.export_in_memory() {
        s.services.write_file(&path, &bytes).map_err(|e| EngineError::Other(format!("{path}: {e}")))?;
    } else {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|e| EngineError::Other(format!("{path}: {e}; choose a new export filename")))?;
        owned.identity = Some(file.metadata().map_err(|e| EngineError::Other(format!("{path}: {e}")))?);
        owned.path = Some(path.clone());
        file.write_all(&bytes).map_err(|e| EngineError::Other(format!("{path}: {e}")))?;
    }
    Ok(Some(owned))
}

/// Playback may use an offline slate; an audible export must retain its real source.
fn preflight_audio(s: &Session, project: &Project, seq: ItemId, range: TimeRange, ancestors: &mut Vec<ItemId>) -> Result<()> {
    if ancestors.len() >= 64 || ancestors.contains(&seq) {
        return Err(EngineError::Other(format!("cannot export cyclic or deeply nested audio sequence {}", seq.0)));
    }
    let sequence = project.sequence(seq).ok_or(EngineError::NoSequence)?;
    ancestors.push(seq);
    for track in assembly_render::mixer::required_audio_tracks(sequence) {
        for clip in track.items.iter().filter(|clip| clip.enabled && !clip.essential.as_ref().is_some_and(|sound| sound.mute) && clip.range().overlaps(&range))
        {
            let mut item = clip.item;
            let mut parents = Vec::new();
            while let Some(assembly_project::ItemKind::Subclip { parent, .. }) = project.item(item).map(|item| &item.kind) {
                if parents.len() >= 64 || parents.contains(parent) {
                    return Err(EngineError::Other(format!("cannot export cyclic or deeply nested audio subclip {}", clip.item.0)));
                }
                parents.push(item);
                item = *parent;
            }
            if project.sequence(item).is_some() {
                let a = clip.source_time_at(range.start.max(clip.start));
                let b = clip.source_time_at(range.end().min(clip.end()) - Tick(1)) + Tick(1);
                preflight_audio(s, project, item, TimeRange::from_bounds(a.min(b), a.max(b)), ancestors)?;
                continue;
            }
            let Some(media) = project.item(item).and_then(|item| item.as_media()).filter(|media| media.info.has_audio()) else { continue };
            if s.media.full_res_source(project, item, &*s.services).is_none() {
                return Err(EngineError::Other(format!("cannot resolve required audio source item {}: {:?}", item.0, media.media)));
            }
            if let Some(status) = s.media.offline_status(item) {
                return Err(EngineError::Other(format!("cannot export audio source item {} ({}): {:?}: {}", item.0, status.path, status.reason, status.error)));
            }
        }
    }
    ancestors.pop();
    Ok(())
}

/// Only picture dependencies actually used by the export range may block delivery.
fn video_preflight_step(remaining: &mut usize) -> Result<()> {
    *remaining = remaining.checked_sub(1).ok_or_else(|| EngineError::Other("Cannot export: picture dependency graph is too large to validate".into()))?;
    Ok(())
}

/// Consume transition coverage in renderer order: later transitions and ordinary clips do not
/// render where an earlier transition already owns the picture.
fn take_video_spans(available: &mut Vec<TimeRange>, range: TimeRange, remaining: &mut usize) -> Result<Vec<TimeRange>> {
    let start = available.partition_point(|span| span.end() <= range.start);
    let end = available.partition_point(|span| span.start < range.end());
    if start >= end {
        return Ok(Vec::new());
    }
    let mut uncovered = Vec::new();
    let mut covered = Vec::new();
    for span in available.drain(start..end) {
        video_preflight_step(remaining)?;
        if let Some(overlap) = span.intersect(&range) {
            if span.start < overlap.start {
                uncovered.push(TimeRange::from_bounds(span.start, overlap.start));
            }
            if overlap.end() < span.end() {
                uncovered.push(TimeRange::from_bounds(overlap.end(), span.end()));
            }
            covered.push(overlap);
        } else {
            uncovered.push(span);
        }
    }
    drop(available.splice(start..start, uncovered));
    Ok(covered)
}

fn preflight_video_clip(
    s: &Session,
    project: &Project,
    clip: &assembly_project::TrackItem,
    range: TimeRange,
    ancestors: &mut Vec<ItemId>,
    remaining: &mut usize,
) -> Result<()> {
    video_preflight_step(remaining)?;
    if !clip.enabled {
        return Ok(());
    }
    let mut item = clip.item;
    let mut parents = Vec::new();
    while let Some(assembly_project::ItemKind::Subclip { parent, .. }) = project.item(item).map(|item| &item.kind) {
        video_preflight_step(remaining)?;
        if parents.len() >= 64 || parents.contains(parent) {
            return Err(EngineError::Other(format!("Cannot export cyclic or deeply nested picture subclip {}", clip.item.0)));
        }
        parents.push(item);
        item = *parent;
    }
    if let Some(nested) = project.sequence(item) {
        let only = match clip.multicam_angle(nested) {
            Some(angle) => match nested.angle_video_track_index(angle) {
                Some(track) => Some(track),
                None => return Ok(()),
            },
            None => None,
        };
        let a = clip.source_time_at(range.start);
        let b = clip.source_time_at(range.end() - Tick(1));
        let source_range = TimeRange::from_bounds(a.min(b), Tick(a.0.max(b.0).saturating_add(1)));
        return preflight_video(s, project, item, source_range, only, ancestors, remaining);
    }
    let source_item = project.item(item).ok_or_else(|| EngineError::Other(format!("Cannot export unresolved picture item {}; relink its source", item.0)))?;
    let Some(media) = source_item.as_media().filter(|media| media.info.has_video()) else { return Ok(()) };
    let assembly_project::MediaRef::File { path } = &media.media else { return Ok(()) };
    let source = s.media.full_res_source(project, item, &*s.services);
    if let Some(status) = s.media.offline_status(item) {
        return Err(EngineError::Other(format!(
            "Cannot export required picture '{}' ({}): {:?}: {}. Relink this media before exporting",
            source_item.name, status.path, status.reason, status.error
        )));
    }
    if source.is_none() {
        return Err(EngineError::Other(format!("Cannot resolve required picture '{}' ({path}); relink this media before exporting", source_item.name)));
    }
    Ok(())
}

fn preflight_video(
    s: &Session,
    project: &Project,
    seq: ItemId,
    range: TimeRange,
    only: Option<usize>,
    ancestors: &mut Vec<ItemId>,
    remaining: &mut usize,
) -> Result<()> {
    video_preflight_step(remaining)?;
    if ancestors.len() >= 64 || ancestors.contains(&seq) {
        return Err(EngineError::Other(format!("Cannot export cyclic or deeply nested picture sequence {}", seq.0)));
    }
    let sequence = project.sequence(seq).ok_or(EngineError::NoSequence)?;
    ancestors.push(seq);
    for (index, track) in sequence.video_tracks.iter().enumerate() {
        video_preflight_step(remaining)?;
        if only.is_some_and(|selected| selected != index) || (only.is_none() && !track.enabled) {
            continue;
        }
        let mut available = vec![range];
        let mut clips_by_id = std::collections::BTreeMap::new();
        if !track.transitions.is_empty() {
            for clip in &track.items {
                video_preflight_step(remaining)?;
                clips_by_id.entry(clip.id).or_insert(clip);
            }
        }
        for transition in &track.transitions {
            video_preflight_step(remaining)?;
            let spans = take_video_spans(&mut available, transition.range(), remaining)?;
            for span in spans {
                for id in [transition.from, transition.to].into_iter().flatten() {
                    if let Some(clip) = clips_by_id.get(&id) {
                        preflight_video_clip(s, project, clip, span, ancestors, remaining)?;
                    }
                }
            }
        }
        for (index, clip) in track.items.iter().enumerate() {
            video_preflight_step(remaining)?;
            if !clip.enabled {
                continue;
            }
            // Track::item_at picks the last start at/before t, even if that item is disabled.
            let end = track.items.get(index.saturating_add(1)).map_or(clip.end(), |next| clip.end().min(next.start));
            if end <= clip.start {
                continue;
            }
            let selected = TimeRange::from_bounds(clip.start, end);
            let first = available.partition_point(|span| span.end() <= selected.start);
            let last = available.partition_point(|span| span.start < selected.end());
            for span in available.get(first..last).unwrap_or_default() {
                video_preflight_step(remaining)?;
                if let Some(overlap) = selected.intersect(span) {
                    preflight_video_clip(s, project, clip, overlap, ancestors, remaining)?;
                }
            }
        }
    }
    ancestors.pop();
    Ok(())
}

/// A reserved export destination; `replaced`: the earlier export moved aside to make room, put back if this export
/// writes nothing and removed once it has.
#[cfg(not(target_arch = "wasm32"))]
struct ExportDestination {
    path: PathBuf,
    replaced: Option<PathBuf>,
}

#[cfg(not(target_arch = "wasm32"))]
static ACTIVE_EXPORTS: std::sync::Mutex<Vec<std::path::PathBuf>> = std::sync::Mutex::new(Vec::new());

#[cfg(not(target_arch = "wasm32"))]
impl ExportDestination {
    /// Reserve `path`. A file already there is replaced only when it is an earlier Assembly Pro export (a re-export
    /// after a change) that this project does not use as media; anything else (footage, a link, another app's file)
    /// is never touched.
    fn reserve(path: &str, project: &Project) -> Result<Self> {
        let path = Path::new(path);
        let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
        let parent = std::fs::canonicalize(parent).map_err(|e| EngineError::Other(format!("I/O: {}: {e}", parent.display())))?;
        let name = path.file_name().ok_or_else(|| EngineError::Other("Export needs a filename".into()))?;
        let destination = parent.join(name);
        let mut active = ACTIVE_EXPORTS.lock().unwrap_or_else(|e| e.into_inner());
        if active.contains(&destination) {
            return Err(EngineError::Other("An export to this destination is already running; wait or choose a new filename".into()));
        }
        let mut replaced = None;
        if let Ok(meta) = std::fs::symlink_metadata(&destination) {
            let kept = |why: &str| {
                EngineError::Other(format!(
                    "Export destination already exists and {why}, so it was kept; export to a new filename (or remove that file yourself first)"
                ))
            };
            if !meta.is_file() {
                return Err(kept("is not a plain file"));
            }
            if project_uses_file(project, &destination) {
                return Err(kept("is media this project uses"));
            }
            if !earlier_export(&destination) {
                return Err(kept("is not an earlier Assembly Pro export"));
            }
            let aside = parent.join(format!(".{}.replaced-{}", name.to_string_lossy(), std::process::id()));
            std::fs::rename(&destination, &aside).map_err(|e| EngineError::Other(format!("I/O: {}: {e}", destination.display())))?;
            replaced = Some(aside);
        }
        active.push(destination.clone());
        Ok(Self { path: destination, replaced })
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for ExportDestination {
    fn drop(&mut self) {
        ACTIVE_EXPORTS.lock().unwrap_or_else(|e| e.into_inner()).retain(|path| path != &self.path);
        if let Some(aside) = self.replaced.take() {
            if std::fs::symlink_metadata(&self.path).is_ok() {
                let _ = std::fs::remove_file(&aside);
            } else {
                let _ = std::fs::rename(&aside, &self.path);
            }
        }
    }
}

/// The file at `path` is written by Assembly Pro: its writer tag ("Assembly Pro <version>", QuickTime `©too` / H.264
/// SEI) sits in the file's first or last few megabytes (the movie header is at one end).
#[cfg(not(target_arch = "wasm32"))]
fn earlier_export(path: &Path) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    const SPAN: u64 = 4 << 20;
    let tag: &[u8] = b"Assembly Pro";
    let Ok(mut f) = std::fs::File::open(path) else { return false };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let mut found = |from: u64| {
        let mut buf = Vec::new();
        f.seek(SeekFrom::Start(from)).is_ok() && f.by_ref().take(SPAN).read_to_end(&mut buf).is_ok() && buf.windows(tag.len()).any(|w| w == tag)
    };
    found(0) || (len > SPAN && found(len.saturating_sub(SPAN)))
}

/// `path` is (the same file as) a media or proxy file of `project`.
#[cfg(not(target_arch = "wasm32"))]
fn project_uses_file(project: &Project, path: &Path) -> bool {
    let same = |p: &str| {
        let (a, b) = (std::fs::metadata(p), std::fs::metadata(path));
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if let (Ok(a), Ok(b)) = (&a, &b) {
                return a.dev() == b.dev() && a.ino() == b.ino();
            }
        }
        a.is_ok() && b.is_ok() && std::fs::canonicalize(p).ok().as_deref() == Some(path)
    };
    project.items.values().any(|item| match &item.kind {
        assembly_project::ItemKind::Media(m) => {
            [Some(&m.media), m.proxy.as_ref()].into_iter().flatten().any(|r| matches!(r, assembly_project::MediaRef::File { path } if same(path)))
        }
        _ => false,
    })
}

/// Run an export of `seq` in `project` as a background job (or now, with `wait`); returns the job id.
pub fn spawn_export(s: &mut Session, project: Arc<Project>, seq: ItemId, mut settings: ExportSettings, label: String, wait: bool) -> Result<u64> {
    let format = settings.format;
    // Preferences ▸ Media ▸ "Enable ProRes hardware accelerated encoding" off: our ProRes encoder
    if format == Format::ProRes && !s.prefs.media.prores_hardware_encoding {
        settings.hardware_encoding = false;
    }
    if !assembly_export::available(format) {
        return Err(EngineError::Other(format!("{} export is not available (no encoder registered)", format.label())));
    }
    if settings.has_video() {
        let range = assembly_export::export_range(&project, seq, &settings).map_err(|error| EngineError::Other(error.to_string()))?;
        let sequence = project.sequence(seq).ok_or(EngineError::NoSequence)?;
        let output = settings.resolve(sequence.settings.width, sequence.settings.height, sequence.settings.frame_rate, sequence.settings.sample_rate);
        let (first, end) = assembly_export::frame_span(output.rate, range);
        if first < end {
            // The encoder samples frame starts, including a first sample before a subframe In.
            // Use their hull, excluding the unsampled tail; nested sample gaps remain conservative.
            let sampled = TimeRange::from_bounds(output.rate.tick_of(first), Tick(output.rate.tick_of(end - 1).0.saturating_add(1)));
            preflight_video(s, &project, seq, sampled, None, &mut Vec::new(), &mut 100_000)?;
        }
        // Broken 3D clips export as their "failed at" placeholder, and captions shown in the
        // preview may be left out of the file: warn, don't block.
        for w in assembly_render::scene3d::export_warnings(&project, seq).into_iter().chain(captions_left_out(&project, seq, &settings)) {
            s.log.push(crate::panels::Level::Warning, "export", w.clone());
            s.events.push(crate::Event::Toast { message: format!("Export warning: {w}"), error: false });
        }
    }
    if settings.has_audio() {
        let range = assembly_export::export_range(&project, seq, &settings).map_err(|error| EngineError::Other(error.to_string()))?;
        preflight_audio(s, &project, seq, range, &mut Vec::new())?;
    }
    if s.services.export_in_memory() {
        let services = s.services.clone();
        settings.sink = Some(assembly_export::OutputSink(Arc::new(move |path: &str, data: Vec<u8>| services.write_file(path, &data))));
    }
    if let Some(dir) = Path::new(&settings.path).parent().filter(|d| !d.as_os_str().is_empty() && !s.services.export_in_memory()) {
        let _ = std::fs::create_dir_all(dir);
    }
    #[cfg(not(target_arch = "wasm32"))]
    let destination = if s.services.export_in_memory() { None } else { Some(ExportDestination::reserve(&settings.path, &project)?) };
    let mut sidecar = write_sidecar(s, &project, seq, &settings)?;
    if settings.use_previews && settings.has_video() {
        // EXP-058: frames with a current rendered preview are read from it
        let (store, pool, project) = (s.previews.clone(), s.media.clone(), project.clone());
        settings.previews = Some(assembly_export::PreviewFrames(Arc::new(move |f| store.frame(&pool, &project, seq, f, 1.0).map(|v| v.to_rgba8()))));
    }
    if settings.embed_captions && settings.has_video() {
        settings.cc608 = embedded_cc608(&project, seq, &settings)?;
        if settings.embed_708 {
            settings.cc708 = embedded_cc708(&project, seq, &settings)?;
        }
    }
    let id = s.jobs.iter().map(|j| j.id).max().unwrap_or(0) + 1;
    let job = crate::Job { id, label, progress: Default::default(), result: Default::default() };
    // Export renders full-resolution media, whatever the proxy toggle says, unless Export ▸
    // Use Proxies asks for the proxies (EXP-080). An export running in the background reads
    // media of its own, so it never seeks (or, decoding exactly, replaces) the decoders the
    // monitors and playback read (docs/perf-lanes/decoders.md).
    let media = s.job_media(wait);
    let provider = if settings.use_proxies {
        media.proxy_provider(project.clone(), s.services.clone())
    } else {
        media.full_res_provider(project.clone(), s.services.clone())
    };
    if settings.import_into_project && !settings.is_image_sequence() && !s.services.export_in_memory() {
        s.export_imports.push((id, settings.path.clone()));
    }
    let (prog, res) = (job.progress.clone(), job.result.clone());
    if cfg!(target_arch = "wasm32") && !wait && assembly_export::stepped(format) {
        // No threads: the host advances the export between UI frames (`Session::pump_jobs`).
        let mut exporter = assembly_export::Exporter::new(project, seq, &settings, &prog).map_err(|e| EngineError::Other(e.to_string()))?;
        exporter.set_batch(1);
        s.jobs.push(job);
        s.stepped.push(crate::SteppedJob { job: id, exporter, provider, progress: prog, result: res });
        return Ok(id);
    }
    let run = move || {
        let r = assembly_export::export(&project, seq, &settings, &provider, &prog).map_err(|e| e.to_string());
        if r.is_ok()
            && let Some(sidecar) = sidecar.as_mut()
        {
            sidecar.complete = true;
        }
        // Retry observers must see released destinations and sidecars before the terminal result.
        drop(sidecar);
        #[cfg(not(target_arch = "wasm32"))]
        drop(destination);
        if let Err(e) = &r {
            *prog.error.lock().unwrap_or_else(|x| x.into_inner()) = Some(e.clone());
            prog.finished.store(true, Ordering::Relaxed);
        }
        *res.lock().unwrap_or_else(|x| x.into_inner()) = Some(r);
    };
    let run = crate::export_tools::guard_job(job.progress.clone(), job.result.clone(), run);
    s.jobs.push(job);
    if wait || cfg!(target_arch = "wasm32") {
        run();
        import_finished_exports(s);
    } else {
        std::thread::Builder::new().name("assembly-export".into()).spawn(run).map_err(|e| EngineError::Other(e.to_string()))?;
    }
    Ok(id)
}

/// EXP-080: import the outputs of finished exports that asked for Import into project (failed or
/// cancelled exports are dropped).
pub fn import_finished_exports(s: &mut Session) {
    let mut i = 0;
    while i < s.export_imports.len() {
        let (job, _) = s.export_imports[i];
        let result = s.jobs.iter().find(|j| j.id == job).map(|j| j.result.lock().unwrap_or_else(|e| e.into_inner()).clone());
        match result {
            Some(None) => i += 1,
            Some(Some(Ok(_))) => {
                let (_, path) = s.export_imports.remove(i);
                if let Err(e) = s.execute("file.import", json!({"paths": [path]})) {
                    s.error_toast("export", format!("Import into project: {e}"));
                }
            }
            _ => {
                s.export_imports.remove(i);
            }
        }
    }
}

/// Last-resort guard for a background job body (export, previews, proxies, …): a panic marks the
/// job failed with an error instead of killing its thread and leaving the job "running" forever.
/// The panic hook has already logged where it happened.
pub(crate) fn guard_job(
    progress: Arc<assembly_export::Progress>,
    result: Arc<std::sync::Mutex<Option<std::result::Result<assembly_export::Report, String>>>>,
    run: impl FnOnce() + Send + 'static,
) -> impl FnOnce() + Send + 'static {
    move || {
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)).is_err() {
            let msg = "internal error (see the crash log); the job was stopped".to_string();
            *progress.error.lock().unwrap_or_else(|x| x.into_inner()) = Some(msg.clone());
            progress.finished.store(true, Ordering::Relaxed);
            *result.lock().unwrap_or_else(|x| x.into_inner()) = Some(Err(msg));
        }
    }
}

fn file_name(path: &str) -> String {
    Path::new(path).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| path.to_string())
}

/// A warning when the sequence shows captions (an enabled caption track with captions) that the
/// export leaves out: not burned in, not embedded and no sidecar file. The preview shows them, so
/// a silent export without them looks like a bug (Burn Captions is off in every built-in preset).
pub fn captions_left_out(project: &Project, seq: ItemId, settings: &ExportSettings) -> Option<String> {
    let nested = nested_captions_left_out(project, seq, settings);
    if !settings.has_video() || settings.burn_captions || settings.embed_captions || settings.caption_sidecar.is_some() {
        return nested;
    }
    let n: usize = project.sequence(seq)?.caption_tracks.iter().filter(|t| t.enabled).map(|t| t.captions.len()).sum();
    let top = (n > 0).then(|| {
        format!(
            "the sequence has {n} caption(s) that are not in this export (not burned in, no sidecar, no embedded track); \
             to keep them pass `\"burnCaptions\": true` (or `\"captionSidecar\": \"srt\"`), in the app Export > Captions"
        )
    });
    match (top, nested) {
        (Some(a), Some(b)) => Some(format!("{a}; {b}")),
        (a, b) => a.or(b),
    }
}

/// Captions inside nested sequences that this export leaves out, named (never silently dropped): a nest's captions show
/// in the picture only when burned in ([`assembly_render::nest_shows_captions`]); caption files and embedded tracks
/// carry the top sequence's caption tracks only. A nest whose parent shows its own captions over it is not counted
/// (the parent's are the copy).
fn nested_captions_left_out(project: &Project, seq: ItemId, settings: &ExportSettings) -> Option<String> {
    if !settings.has_video() {
        return None;
    }
    let q = project.sequence(seq)?;
    let burn = assembly_render::RenderOptions { captions: true, ..Default::default() };
    let mut lost: Vec<String> = Vec::new();
    for it in q.video_tracks.iter().filter(|t| t.enabled).flat_map(|t| t.items.iter()).filter(|c| c.enabled) {
        let Some(nested) = project.sequence(it.item) else { continue };
        if !nested.caption_tracks.iter().any(|t| t.enabled && !t.captions.is_empty()) {
            continue;
        }
        let covered =
            q.caption_tracks.iter().filter(|t| t.enabled).flat_map(|t| t.captions.iter()).any(|c| c.start < it.end() && c.start + c.duration > it.start);
        if covered || (settings.burn_captions && assembly_render::nest_shows_captions(q, it, nested, burn)) {
            continue;
        }
        let name = project.item(it.item).map(|i| i.name.clone()).unwrap_or_default();
        if !lost.contains(&name) {
            lost.push(name);
        }
    }
    (!lost.is_empty()).then(|| {
        format!(
            "captions inside nested sequence(s) {} are not in this export ({}); burn them in (`\"burnCaptions\": true`), or put a copy of them on this sequence's caption track",
            lost.iter().map(|n| format!("\"{n}\"")).collect::<Vec<_>>().join(", "),
            if settings.burn_captions { "a multi-camera angle or a wide-gamut / HDR nest draws its picture only" } else { "caption files and embedded tracks carry this sequence's own caption tracks only" }
        )
    })
}

/// Whether a video source of `project` is (or may be) ProRes: a file whose codec is unknown counts.
fn has_prores(project: &Project) -> bool {
    project.items.values().any(|it| match &it.kind {
        assembly_project::ItemKind::Media(m) if matches!(m.media, assembly_project::MediaRef::File { .. }) => {
            m.info.video.as_ref().is_some_and(|v| v.codec.is_empty() || v.codec.to_ascii_lowercase().contains("prores"))
        }
        _ => false,
    })
}

/// `file.exportMedia`: export the active (or `sequence`) sequence now.
pub fn export_media(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "file.exportMedia";
    let (project, seq) = export_source(s, p, cmd)?;
    let (preset, mut settings) = settings_from_params(s, p, cmd)?;
    if str_p(p, "path").is_none() {
        return Err(bad(cmd, "need `path`"));
    }
    settings.range = range_param(s, &project, seq, p.get("range"), p, cmd)?;
    settings.path = output_path(s, &project, p, seq, &settings, None);
    let wait = bool_p(p, "wait").unwrap_or(false);
    let path = settings.path.clone();
    let captions = captions_left_out(&project, seq, &settings);
    // a waited export runs the host's `while_exporting` work as it encodes, where the export can't change what that
    // work sees: GPU rendering Off makes graphics render on the CPU process-wide, exports decode ProRes exactly
    // process-wide, and an import adds the file to the project
    let during =
        (wait && !cfg!(target_arch = "wasm32") && settings.gpu == assembly_export::GpuMode::Auto && !settings.import_into_project && !has_prores(&project))
            .then(|| s.while_exporting.take())
            .flatten();
    let id = spawn_export(s, project, seq, settings, format!("Export {}", file_name(&path)), wait && during.is_none())?;
    if let Some(during) = during {
        during(s);
        let result = s.jobs.iter().find(|j| j.id == id).map(|j| j.result.clone());
        while result.as_ref().is_some_and(|r| r.lock().unwrap_or_else(|e| e.into_inner()).is_none()) {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        import_finished_exports(s);
    }
    let mut out = json!({"job": id, "path": path});
    let warnings: Vec<String> = crate::relink::offline_warning(s, seq).into_iter().chain(captions).collect();
    if !warnings.is_empty() {
        out["warning"] = json!(warnings.join("; "));
    }
    if let Some(pr) = preset {
        out["preset"] = json!(pr.name);
    }
    if wait && let Some(j) = s.jobs.iter().find(|j| j.id == id) {
        let v = j.to_json();
        if let Some(e) = v["result"]["error"].as_str() {
            return Err(EngineError::Other(format!("export failed: {e}")));
        }
        out["result"] = v["result"].clone();
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// queue
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum QueueStatus {
    Ready,
    /// EXP-011: held; Start Queue skips it until it is resumed.
    Paused,
    Encoding,
    Done,
    Failed,
    Cancelled,
}

/// One queued export.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueItem {
    pub id: u64,
    pub sequence: ItemId,
    pub sequence_name: String,
    /// Preset the settings came from ("" = custom).
    pub preset: String,
    pub settings: ExportSettings,
    pub status: QueueStatus,
    /// The background job while encoding / after it ran.
    pub job: Option<u64>,
    pub error: Option<String>,
    /// The project as it was when the item was queued.
    #[serde(skip)]
    pub project: Arc<Project>,
}

/// The export queue (session state).
#[derive(Default)]
pub struct ExportQueue {
    pub items: Vec<QueueItem>,
    /// Started: ready items are encoded one after another.
    pub running: bool,
    next_id: u64,
    /// Quick Export's preset (the last one used).
    pub quick_preset: Option<String>,
    /// Where the queue persists (`<data dir>/export-queue.json`; `None` = not persisted).
    pub path: Option<PathBuf>,
    /// (id, status) of every item as last written to `path`.
    saved: Vec<(u64, QueueStatus)>,
}

/// One queued export as stored in `export-queue.json`.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredItem {
    id: u64,
    sequence: ItemId,
    sequence_name: String,
    preset: String,
    settings: ExportSettings,
    status: QueueStatus,
    error: Option<String>,
    project: Project,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct StoredQueue {
    next_id: u64,
    items: Vec<StoredItem>,
}

fn queue_fingerprint(q: &ExportQueue) -> Vec<(u64, QueueStatus)> {
    q.items.iter().map(|i| (i.id, i.status)).collect()
}

/// Load the persisted queue from `path` (missing or unreadable file = empty queue). Items that
/// were encoding when the app quit come back Ready; the queue comes back stopped.
pub fn load_queue(s: &mut Session, path: PathBuf) {
    let stored: StoredQueue = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let q = &mut s.export_queue;
    q.items = stored
        .items
        .into_iter()
        .map(|i| QueueItem {
            id: i.id,
            sequence: i.sequence,
            sequence_name: i.sequence_name,
            preset: i.preset,
            settings: i.settings,
            status: if i.status == QueueStatus::Encoding { QueueStatus::Ready } else { i.status },
            job: None,
            error: i.error,
            project: Arc::new(i.project),
        })
        .collect();
    q.next_id = q.items.iter().map(|i| i.id).max().unwrap_or(0).max(stored.next_id);
    q.running = false;
    q.saved = queue_fingerprint(q);
    q.path = Some(path);
}

/// Write the queue to its file when an item was added, removed, moved or changed status.
// ponytail: every item writes its own project snapshot (shared snapshots repeat) and the write
// is synchronous on the caller's thread; dedupe snapshots / move to the autosave worker if
// queues of long projects make this slow.
pub fn save_queue_if_changed(s: &mut Session) {
    let q = &mut s.export_queue;
    let Some(path) = q.path.clone() else { return };
    let now = queue_fingerprint(q);
    if now == q.saved {
        return;
    }
    let stored = StoredQueue {
        next_id: q.next_id,
        items: q
            .items
            .iter()
            .map(|i| StoredItem {
                id: i.id,
                sequence: i.sequence,
                sequence_name: i.sequence_name.clone(),
                preset: i.preset.clone(),
                settings: i.settings.clone(),
                status: i.status,
                error: i.error.clone(),
                project: (*i.project).clone(),
            })
            .collect(),
    };
    match serde_json::to_vec(&stored).map_err(|e| e.to_string()).and_then(|b| assembly_format::atomic_write(&path, &b).map_err(|e| e.to_string())) {
        Ok(()) => q.saved = now,
        Err(e) => {
            q.saved = now; // don't retry every frame
            s.log.push(crate::panels::Level::Error, "export queue", format!("could not save the export queue: {e}"));
        }
    }
}

impl ExportQueue {
    pub fn is_active(&self) -> bool {
        self.items.iter().any(|i| i.status == QueueStatus::Encoding) || (self.running && self.items.iter().any(|i| i.status == QueueStatus::Ready))
    }
}

fn item_json(s: &Session, it: &QueueItem) -> Value {
    let job = it.job.and_then(|id| s.jobs.iter().find(|j| j.id == id));
    let (progress, status_text) = match job {
        Some(j) => (j.progress.fraction() as f64, j.progress.status.lock().unwrap_or_else(|e| e.into_inner()).clone()),
        None => (if it.status == QueueStatus::Done { 1.0 } else { 0.0 }, String::new()),
    };
    json!({
        "id": it.id,
        "sequence": it.sequence.0,
        "sequenceName": it.sequence_name,
        "preset": it.preset,
        "format": it.settings.format.id(),
        "path": it.settings.path,
        "range": it.settings.range,
        "status": it.status,
        "progress": progress,
        "statusText": status_text,
        "job": it.job,
        "error": it.error,
    })
}

/// Advance the queue: settle finished encodes, start the next ready item. `wait` encodes all of
/// them now (blocking).
pub fn pump_queue(s: &mut Session, wait: bool) {
    loop {
        // settle
        let mut finished_any = false;
        for i in 0..s.export_queue.items.len() {
            let it = &s.export_queue.items[i];
            if it.status != QueueStatus::Encoding {
                continue;
            }
            let Some(j) = it.job.and_then(|id| s.jobs.iter().find(|j| j.id == id)) else { continue };
            let res = j.result.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let Some(r) = res else { continue };
            let it = &mut s.export_queue.items[i];
            match r {
                Ok(_) => it.status = QueueStatus::Done,
                Err(e) if e == "cancelled" => it.status = QueueStatus::Cancelled,
                Err(e) => {
                    it.status = QueueStatus::Failed;
                    it.error = Some(e);
                }
            }
            finished_any = true;
        }
        if s.export_queue.items.iter().any(|i| i.status == QueueStatus::Encoding) || !s.export_queue.running {
            return;
        }
        let Some(i) = s.export_queue.items.iter().position(|i| i.status == QueueStatus::Ready) else {
            s.export_queue.running = false;
            if finished_any || !wait {
                let failed = s.export_queue.items.iter().filter(|i| i.status == QueueStatus::Failed).count();
                let message = if failed > 0 { format!("Export queue finished ({failed} failed)") } else { "Export queue finished".into() };
                s.events.push(Event::Toast { message, error: failed > 0 });
            }
            return;
        };
        let it = s.export_queue.items[i].clone();
        let label = format!("Queue: {} → {}", it.sequence_name, file_name(&it.settings.path));
        match spawn_export(s, it.project.clone(), it.sequence, it.settings.clone(), label, wait) {
            Ok(job) => {
                let x = &mut s.export_queue.items[i];
                x.status = QueueStatus::Encoding;
                x.job = Some(job);
                x.error = None;
            }
            Err(e) => {
                let x = &mut s.export_queue.items[i];
                x.status = QueueStatus::Failed;
                x.error = Some(e.to_string());
            }
        }
        if !wait {
            return;
        }
    }
}

fn queue_item_p(s: &Session, p: &Value, cmd: &str) -> Result<usize> {
    let id = u64_p(p, "id").ok_or_else(|| bad(cmd, "need `id` (see export.queue.list)"))?;
    s.export_queue.items.iter().position(|i| i.id == id).ok_or_else(|| bad(cmd, format!("no queued export {id}")))
}

fn queue_add(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "export.queue.add";
    let (preset, settings) = settings_from_params(s, p, cmd)?;
    let (project, seqs): (Arc<Project>, Vec<ItemId>) = match p.get("sequences").and_then(Value::as_array) {
        Some(a) => (s.project.clone(), a.iter().filter_map(Value::as_u64).map(ItemId).collect()),
        None => export_source(s, p, cmd).map(|(project, q)| (project, vec![q]))?,
    };
    if seqs.is_empty() {
        return Err(bad(cmd, "no sequences"));
    }
    for q in &seqs {
        if project.sequence(*q).is_none() {
            return Err(bad(cmd, format!("{} is not a sequence", q.0)));
        }
    }
    let ranges: Vec<Option<&Value>> = match p.get("ranges").and_then(Value::as_array) {
        Some(a) if !a.is_empty() => a.iter().map(Some).collect(),
        _ => vec![p.get("range")],
    };
    let many = seqs.len() * ranges.len() > 1;
    let mut ids = Vec::new();
    let mut n = 0usize;
    let mut items = Vec::new();
    for &seq in &seqs {
        for r in &ranges {
            let mut st = settings.clone();
            let times = match r {
                Some(v) if v.is_object() => *v,
                _ => p,
            };
            st.range = range_param(s, &project, seq, *r, times, cmd)?;
            // several ranges of one sequence get numbered names; several sequences their own names
            let suffix = if many && (ranges.len() > 1 || str_p(p, "path").is_some_and(|x| !x.ends_with('/') && !Path::new(&expand_home(x)).is_dir())) {
                Some(n)
            } else {
                None
            };
            st.path = output_path(s, &project, p, seq, &st, suffix);
            n += 1;
            items.push((seq, st));
        }
    }
    for (seq, st) in items {
        s.export_queue.next_id += 1;
        let id = s.export_queue.next_id;
        let name = project.item(seq).map(|i| i.name.clone()).unwrap_or_default();
        s.export_queue.items.push(QueueItem {
            id,
            sequence: seq,
            sequence_name: name,
            preset: preset.as_ref().map(|x| x.name.clone()).unwrap_or_default(),
            settings: st,
            status: QueueStatus::Ready,
            job: None,
            error: None,
            project: project.clone(),
        });
        ids.push(id);
    }
    if bool_p(p, "start").unwrap_or(false) {
        s.export_queue.running = true;
        pump_queue(s, bool_p(p, "wait").unwrap_or(false));
    }
    Ok(json!({"added": ids, "items": queue_list_json(s)}))
}

fn queue_list_json(s: &Session) -> Value {
    Value::Array(s.export_queue.items.iter().map(|i| item_json(s, i)).collect())
}

fn queue_list(s: &mut Session, _: &Value) -> Result<Value> {
    pump_queue(s, false);
    Ok(json!({"running": s.export_queue.running, "items": queue_list_json(s)}))
}

fn queue_start(s: &mut Session, p: &Value) -> Result<Value> {
    if !s.export_queue.items.iter().any(|i| matches!(i.status, QueueStatus::Ready | QueueStatus::Encoding)) {
        return Err(bad("export.queue.start", "nothing to export: the queue has no ready items"));
    }
    s.export_queue.running = true;
    pump_queue(s, bool_p(p, "wait").unwrap_or(false));
    Ok(json!({"running": s.export_queue.running, "items": queue_list_json(s)}))
}

fn queue_stop(s: &mut Session, _: &Value) -> Result<Value> {
    // the encode in progress finishes; nothing new starts
    s.export_queue.running = false;
    Ok(json!({"running": false, "items": queue_list_json(s)}))
}

fn cancel_item(s: &mut Session, i: usize) {
    let it = &mut s.export_queue.items[i];
    match it.status {
        QueueStatus::Encoding => {
            if let Some(j) = it.job.and_then(|id| s.jobs.iter().find(|j| j.id == id)) {
                j.progress.cancel.store(true, Ordering::Relaxed);
            }
            // settled to Cancelled by `pump_queue` when the job stops
        }
        QueueStatus::Ready | QueueStatus::Paused => it.status = QueueStatus::Cancelled,
        _ => {}
    }
}

fn queue_cancel(s: &mut Session, p: &Value) -> Result<Value> {
    if p.get("id").is_some() {
        let i = queue_item_p(s, p, "export.queue.cancel")?;
        cancel_item(s, i);
    } else {
        s.export_queue.running = false;
        for i in 0..s.export_queue.items.len() {
            cancel_item(s, i);
        }
    }
    // wait for a cancelled encode to stop (there is no encode thread, clock or sleep on wasm32)
    if bool_p(p, "wait").unwrap_or(false) && !cfg!(target_arch = "wasm32") {
        let t0 = web_time::Instant::now();
        while s.export_queue.items.iter().any(|i| i.status == QueueStatus::Encoding) && t0.elapsed() < std::time::Duration::from_secs(60) {
            let running = s.export_queue.running;
            s.export_queue.running = false;
            pump_queue(s, false);
            s.export_queue.running = running;
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
    Ok(json!({"items": queue_list_json(s)}))
}

fn queue_retry(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "export.queue.retry";
    let i = queue_item_p(s, p, cmd)?;
    let it = &mut s.export_queue.items[i];
    if matches!(it.status, QueueStatus::Encoding | QueueStatus::Ready) {
        return Err(bad(cmd, "only finished, failed or cancelled exports can be retried"));
    }
    it.status = QueueStatus::Ready;
    it.error = None;
    it.job = None;
    if bool_p(p, "start").unwrap_or(false) {
        s.export_queue.running = true;
        pump_queue(s, bool_p(p, "wait").unwrap_or(false));
    }
    Ok(json!({"items": queue_list_json(s)}))
}

/// EXP-011: pause a ready item (the queue skips it) or resume it (`paused: false`).
fn queue_pause(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "export.queue.pause";
    let i = queue_item_p(s, p, cmd)?;
    let pause = bool_p(p, "paused").unwrap_or(true);
    let it = &mut s.export_queue.items[i];
    it.status = match (it.status, pause) {
        (QueueStatus::Ready, true) => QueueStatus::Paused,
        (QueueStatus::Paused, false) => QueueStatus::Ready,
        _ => return Err(bad(cmd, if pause { "only a ready export can be paused" } else { "only a paused export can be resumed" })),
    };
    Ok(json!({"items": queue_list_json(s)}))
}

/// EXP-011: a ready copy of a queued item (same settings and project snapshot), right after it.
/// Like Media Encoder, the copy writes `<name>_1.<ext>` (the first suffix no queued item uses).
fn queue_duplicate(s: &mut Session, p: &Value) -> Result<Value> {
    let i = queue_item_p(s, p, "export.queue.duplicate")?;
    let q = &mut s.export_queue;
    q.next_id += 1;
    let id = q.next_id;
    let mut copy = q.items[i].clone();
    (copy.id, copy.status, copy.job, copy.error) = (id, QueueStatus::Ready, None, None);
    let path = std::path::Path::new(&copy.settings.path);
    let (stem, ext) =
        (path.file_stem().map(|x| x.to_string_lossy().to_string()).unwrap_or_default(), path.extension().map(|x| x.to_string_lossy().to_string()));
    copy.settings.path = (1..)
        .map(|n| {
            let name = match &ext {
                Some(e) => format!("{stem}_{n}.{e}"),
                None => format!("{stem}_{n}"),
            };
            path.with_file_name(name).to_string_lossy().to_string()
        })
        .find(|cand| !q.items.iter().any(|x| x.settings.path == *cand))
        .unwrap_or_default();
    q.items.insert(i + 1, copy);
    Ok(json!({"id": id, "items": queue_list_json(s)}))
}

fn queue_remove(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "export.queue.remove";
    let i = queue_item_p(s, p, cmd)?;
    if s.export_queue.items[i].status == QueueStatus::Encoding {
        return Err(bad(cmd, "cancel the export before removing it"));
    }
    s.export_queue.items.remove(i);
    Ok(json!({"items": queue_list_json(s)}))
}

fn queue_move(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "export.queue.move";
    let i = queue_item_p(s, p, cmd)?;
    let n = s.export_queue.items.len() as i64;
    let to = match (p.get("to").and_then(Value::as_i64), p.get("by").and_then(Value::as_i64)) {
        (Some(t), _) => t,
        (None, Some(b)) => (i as i64).saturating_add(b),
        _ => return Err(bad(cmd, "need `to` (index) or `by` (±n)")),
    }
    .clamp(0, n - 1) as usize;
    let it = s.export_queue.items.remove(i);
    s.export_queue.items.insert(to, it);
    Ok(json!({"items": queue_list_json(s)}))
}

fn queue_clear(s: &mut Session, p: &Value) -> Result<Value> {
    let all = bool_p(p, "all").unwrap_or(false);
    if all && s.export_queue.items.iter().any(|i| i.status == QueueStatus::Encoding) {
        return Err(bad("export.queue.clear", "an export is encoding; cancel it first"));
    }
    s.export_queue.items.retain(|i| !all && matches!(i.status, QueueStatus::Ready | QueueStatus::Paused | QueueStatus::Encoding));
    Ok(json!({"items": queue_list_json(s)}))
}

// ---------------------------------------------------------------------------------------------
// quick export, resolve, presets commands
// ---------------------------------------------------------------------------------------------

fn quick(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "export.quick";
    let name = str_p(p, "preset").map(str::to_string).or_else(|| s.export_queue.quick_preset.clone()).unwrap_or_else(|| DEFAULT_PRESET.to_string());
    let mut q = p.clone();
    if !q.is_object() {
        q = json!({});
    }
    q["preset"] = json!(name);
    let seq = sequence_param(s, &q, cmd)?;
    let (preset, mut settings) = settings_from_params(s, &q, cmd)?;
    let project = s.project.clone();
    settings.range = range_param(s, &project, seq, q.get("range"), &q, cmd)?;
    settings.path = output_path(s, &project, &q, seq, &settings, None);
    let wait = bool_p(p, "wait").unwrap_or(false);
    let path = settings.path.clone();
    let id = spawn_export(s, project, seq, settings, format!("Quick Export {}", file_name(&path)), wait)?;
    let used = preset.map(|x| x.name).unwrap_or(name);
    s.export_queue.quick_preset = Some(used.clone());
    Ok(json!({"job": id, "path": path, "preset": used}))
}

fn resolve(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "export.resolve";
    let (project, seq) = export_source(s, p, cmd)?;
    let (preset, mut settings) = settings_from_params(s, p, cmd)?;
    settings.range = range_param(s, &project, seq, p.get("range"), p, cmd)?;
    settings.path = output_path(s, &project, p, seq, &settings, None);
    let q = project.sequence(seq).ok_or(EngineError::NoSequence)?;
    let range = assembly_export::export_range(&project, seq, &settings).map_err(|e| EngineError::Other(e.to_string()))?;
    let (w, h, rate, sr) = (q.settings.width, q.settings.height, q.settings.frame_rate, q.settings.sample_rate);
    let r = settings.resolve(w, h, rate, sr);
    let (f0, f1) = assembly_export::frame_span(r.rate, range);
    let summary = settings.summary(w, h, rate, sr, range.duration);
    Ok(json!({
        "preset": preset.map(|x| x.name),
        "settings": settings,
        "range": {"start": range.start.0, "duration": range.duration.0, "seconds": range.duration.seconds()},
        "frames": f1 - f0,
        "output": {"width": r.width, "height": r.height, "fps": r.rate.label(), "sampleRate": r.sample_rate, "channels": r.channels,
                   "targetKbps": r.target_kbps, "maxKbps": r.max_kbps, "keyframeDistance": r.keyint},
        "summary": summary,
        "source": format!("Sequence, {}x{}, {} fps, {} Hz", w, h, rate.label(), sr),
    }))
}

fn preset_json(s: &Session, pr: &ExportPreset, full: bool) -> Value {
    let mut v = json!({
        "name": pr.name,
        "category": pr.category,
        "description": pr.description,
        "builtin": pr.builtin,
        "favorite": s.export_presets.is_favorite(&pr.name),
        "format": pr.settings.format.id(),
        "formatLabel": pr.settings.format.label(),
        "extension": pr.settings.extension(),
        "frameSize": pr.settings.frame_size,
    });
    if full {
        v["settings"] = serde_json::to_value(&pr.settings).unwrap_or_default();
    }
    v
}

fn presets_list(s: &mut Session, p: &Value) -> Result<Value> {
    let query = str_p(p, "query").unwrap_or("").to_ascii_lowercase();
    let cat = str_p(p, "category").map(str::to_ascii_lowercase);
    let fav = bool_p(p, "favorites").unwrap_or(false);
    let fmt = str_p(p, "format").and_then(Format::from_name);
    let v: Vec<Value> = s
        .export_presets
        .all()
        .iter()
        .filter(|x| {
            query.is_empty()
                || x.name.to_ascii_lowercase().contains(&query)
                || x.description.to_ascii_lowercase().contains(&query)
                || x.category.to_ascii_lowercase().contains(&query)
        })
        .filter(|x| cat.as_ref().is_none_or(|c| x.category.to_ascii_lowercase() == *c))
        .filter(|x| !fav || s.export_presets.is_favorite(&x.name))
        .filter(|x| fmt.is_none_or(|f| x.settings.format == f))
        .map(|x| preset_json(s, x, false))
        .collect();
    Ok(json!({"presets": v, "default": DEFAULT_PRESET}))
}

fn presets_get(s: &mut Session, p: &Value) -> Result<Value> {
    let name = str_p(p, "name").ok_or_else(|| bad("export.presets.get", "need `name`"))?;
    let pr = s.export_presets.find(name).ok_or_else(|| bad("export.presets.get", format!("no export preset named `{name}`")))?;
    Ok(preset_json(s, &pr, true))
}

fn presets_save(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "export.presets.save";
    let name = str_p(p, "name").map(str::trim).filter(|n| !n.is_empty()).ok_or_else(|| bad(cmd, "need a `name`"))?.to_string();
    if assembly_export::presets::find_builtin(&name).is_some() {
        return Err(bad(cmd, format!("`{name}` is a built-in preset; choose another name")));
    }
    // the settings: `settings` (over `from`, a preset to start from), plus flat overrides
    let mut q = p.clone();
    if let Some(from) = str_p(p, "from") {
        q["preset"] = json!(from);
    } else if let Some(o) = q.as_object_mut() {
        o.remove("preset");
    }
    let (_, mut settings) = settings_from_params(s, &q, cmd)?;
    settings.path.clear();
    settings.range = None;
    let k = preset_key(&name);
    let existing = s.export_presets.user.iter().position(|x| preset_key(&x.name) == k);
    if existing.is_some() && !bool_p(p, "overwrite").unwrap_or(true) {
        return Err(bad(cmd, format!("a preset named `{name}` exists")));
    }
    let pr = ExportPreset {
        name: name.clone(),
        category: str_p(p, "category").unwrap_or("User").to_string(),
        description: str_p(p, "description").map(str::to_string).unwrap_or_else(|| format!("{} (custom)", settings.format.label())),
        settings,
        builtin: false,
    };
    let mut next = s.export_presets.clone();
    match existing {
        Some(i) => next.user[i] = pr,
        None => next.user.push(pr),
    }
    next.persist().map_err(EngineError::Other)?;
    s.export_presets = next;
    Ok(json!({"name": name}))
}

fn presets_delete(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "export.presets.delete";
    let name = str_p(p, "name").ok_or_else(|| bad(cmd, "need `name`"))?;
    let k = preset_key(name);
    let mut next = s.export_presets.clone();
    let n = next.user.len();
    next.user.retain(|x| preset_key(&x.name) != k);
    if next.user.len() == n {
        return Err(bad(
            cmd,
            if assembly_export::presets::find_builtin(name).is_some() {
                format!("`{name}` is built in and cannot be deleted")
            } else {
                format!("no user preset named `{name}`")
            },
        ));
    }
    next.favorites.retain(|f| preset_key(f) != k);
    next.persist().map_err(EngineError::Other)?;
    s.export_presets = next;
    Ok(json!({"deleted": name}))
}

fn presets_favorite(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "export.presets.favorite";
    let name = str_p(p, "name").ok_or_else(|| bad(cmd, "need `name`"))?;
    let pr = s.export_presets.find(name).ok_or_else(|| bad(cmd, format!("no export preset named `{name}`")))?;
    let on = bool_p(p, "favorite").unwrap_or(!s.export_presets.is_favorite(&pr.name));
    let k = preset_key(&pr.name);
    let mut next = s.export_presets.clone();
    next.favorites.retain(|f| preset_key(f) != k);
    if on {
        next.favorites.push(pr.name.clone());
    }
    next.persist().map_err(EngineError::Other)?;
    s.export_presets = next;
    Ok(json!({"name": pr.name, "favorite": on}))
}

fn presets_import(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "export.presets.import";
    let path = str_p(p, "path").ok_or_else(|| bad(cmd, "need `path`"))?;
    let bytes = s.services.read_file(path).map_err(|e| EngineError::Other(format!("{path}: {e}")))?;
    let f = parse_file(&bytes).map_err(|e| EngineError::Other(format!("{path}: {e}")))?;
    let mut names = Vec::new();
    let mut next = s.export_presets.clone();
    for mut pr in f.presets {
        let favorite = f.favorites.iter().any(|name| preset_key(name) == preset_key(&pr.name));
        if assembly_export::presets::find_builtin(&pr.name).is_some() {
            pr.name = format!("{} (imported)", pr.name);
        }
        pr.builtin = false;
        let k = preset_key(&pr.name);
        next.user.retain(|x| preset_key(&x.name) != k);
        names.push(pr.name.clone());
        if favorite && !next.is_favorite(&pr.name) {
            next.favorites.push(pr.name.clone());
        }
        next.user.push(pr);
    }
    next.persist().map_err(EngineError::Other)?;
    s.export_presets = next;
    Ok(json!({"imported": names}))
}

fn presets_export(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "export.presets.export";
    let path = str_p(p, "path").ok_or_else(|| bad(cmd, "need `path`"))?;
    let list: Vec<ExportPreset> = match p.get("names").and_then(Value::as_array) {
        Some(names) => names
            .iter()
            .filter_map(Value::as_str)
            .map(|n| s.export_presets.find(n).ok_or_else(|| bad(cmd, format!("no export preset named `{n}`"))))
            .collect::<Result<_>>()?,
        None => s.export_presets.user.clone(),
    };
    let favs: Vec<String> = s.export_presets.favorites.iter().filter(|f| list.iter().any(|x| preset_key(&x.name) == preset_key(f))).cloned().collect();
    s.services.write_file(path, &file_bytes(&list, &favs)).map_err(|e| EngineError::Other(format!("{path}: {e}")))?;
    Ok(json!({"path": path, "presets": list.len()}))
}

fn formats(_: &mut Session, _: &Value) -> Result<Value> {
    Ok(Value::Array(
        Format::ALL
            .iter()
            .map(|f| {
                let st = ExportSettings { format: *f, ..Default::default() };
                json!({"id": f.id(), "label": f.label(), "extension": f.extension(), "video": st.has_video(), "audio": st.has_audio() || !st.has_video(),
                       "imageSequence": st.is_image_sequence(), "available": assembly_export::available(*f)})
            })
            .collect(),
    ))
}

type Run = fn(&mut Session, &Value) -> Result<Value>;

fn spec(
    id: &'static str,
    label: &'static str,
    params: &'static str,
    enabled: fn(&Session) -> std::result::Result<(), String>,
    run: Run,
    journal: bool,
) -> CommandSpec {
    CommandSpec { id, label, menu: &[], shortcut: None, params, enabled, run, journal }
}

pub(crate) fn commands() -> Vec<CommandSpec> {
    vec![
        spec("export.presets.list", "List Export Presets", r#"{"query":str?,"category":str?,"format":str?,"favorites":bool?}"#, always, presets_list, false),
        spec("export.presets.get", "Get Export Preset", r#"{"name":str}"#, always, presets_get, false),
        spec(
            "export.presets.save",
            "Save Export Preset",
            r#"{"name":str,"from":str?,"settings":ExportSettings?,"category":str?,"description":str?,"overwrite":bool=true, …flat overrides}"#,
            always,
            presets_save,
            true,
        ),
        spec("export.presets.delete", "Delete Export Preset", r#"{"name":str}"#, always, presets_delete, true),
        spec("export.presets.favorite", "Favorite Export Preset", r#"{"name":str,"favorite":bool?}"#, always, presets_favorite, true),
        spec("export.presets.import", "Import Export Presets", r#"{"path":str}"#, always, presets_import, true),
        spec("export.presets.export", "Export Export Presets", r#"{"path":str,"names":[str]?}"#, always, presets_export, false),
        spec("export.formats", "List Export Formats", "{}", always, formats, false),
        spec("export.resolve", "Resolve Export Settings", "{…settings params, \"sequence\":id?, \"path\":str?, \"item\":id?}", has_seq_or_clip, resolve, false),
        spec(
            "export.queue.add",
            "Send to Export Queue",
            r#"{…settings params,"sequence":id?,"path":str|dir?,"sequences":[id]?,"item":id?,"ranges":[range]?,"start":bool?,"wait":bool?}"#,
            has_seq_or_clip,
            queue_add,
            true,
        ),
        spec("export.queue.list", "List Export Queue", "{}", always, queue_list, false),
        spec("export.queue.start", "Start Export Queue", r#"{"wait":bool=false}"#, always, queue_start, true),
        spec("export.queue.stop", "Stop Export Queue", "{}", always, queue_stop, true),
        spec("export.queue.cancel", "Cancel Queued Export", r#"{"id":id?,"wait":bool?}"#, always, queue_cancel, true),
        spec("export.queue.retry", "Retry Queued Export", r#"{"id":id,"start":bool?,"wait":bool?}"#, always, queue_retry, true),
        spec("export.queue.remove", "Remove Queued Export", r#"{"id":id}"#, always, queue_remove, true),
        spec("export.queue.pause", "Pause Queued Export", r#"{"id":id,"paused":bool=true}"#, always, queue_pause, true),
        spec("export.queue.duplicate", "Duplicate Queued Export", r#"{"id":id}"#, always, queue_duplicate, true),
        spec("export.queue.move", "Reorder Queued Export", r#"{"id":id,"to":index?,"by":int?}"#, always, queue_move, true),
        spec("export.queue.clear", "Clear Finished Exports", r#"{"all":bool=false}"#, always, queue_clear, true),
        spec("export.quick", "Quick Export", r#"{"preset":str?,"sequence":id?,"path":str?,"wait":bool?, …settings params}"#, has_seq, quick, true),
    ]
}

#[cfg(test)]
mod guard_tests {
    use super::*;

    /// A panicking job body must leave the job finished with an error, not "running" forever.
    #[test]
    fn panicking_job_is_reported_as_failed() {
        let progress: Arc<assembly_export::Progress> = Arc::default();
        let result: Arc<std::sync::Mutex<Option<std::result::Result<assembly_export::Report, String>>>> = Arc::default();
        let run = guard_job(progress.clone(), result.clone(), || panic!("job bug"));
        std::thread::spawn(run).join().expect("the guard catches the panic");
        assert!(progress.finished.load(Ordering::Relaxed));
        assert!(progress.error.lock().unwrap().is_some());
        assert!(matches!(&*result.lock().unwrap(), Some(Err(_))));
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod destination_tests {
    use super::*;

    #[test]
    fn active_destination_is_reserved_until_worker_releases_it() {
        let project = Project::new("Reservation");
        let path = std::env::temp_dir().join(format!("fc-reservation-{}.mp4", std::process::id()));
        let path = path.to_str().unwrap();
        let first = ExportDestination::reserve(path, &project).unwrap();
        assert!(ExportDestination::reserve(path, &project).is_err());
        drop(first);
        assert!(ExportDestination::reserve(path, &project).is_ok());
        std::fs::write(path, b"existing").unwrap();
        let error = ExportDestination::reserve(path, &project).err().unwrap().to_string();
        assert!(error.contains("not an earlier Assembly Pro export") && error.contains("new filename"), "{error}");
        assert_eq!(std::fs::read(path).unwrap(), b"existing");
        std::fs::remove_file(path).unwrap();
    }

    /// A re-export after a change replaces the earlier export (12-15 launch-film bench: the revision's export failed
    /// on its own film.mp4); kept when the new export writes nothing. Footage and links are never replaced.
    #[test]
    fn an_earlier_export_is_replaced_only_by_a_new_one() {
        let dir = std::env::temp_dir().join(format!("fc-replace-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let film = dir.join("film.mp4");
        let path = film.to_str().unwrap();
        let earlier = b"ftyp....mdat....moov..udta..\xa9too Assembly Pro 0.3.0".to_vec();
        std::fs::write(&film, &earlier).unwrap();
        let project = Project::new("Replace");
        // the new export writes nothing (it failed): the earlier one is back
        drop(ExportDestination::reserve(path, &project).unwrap());
        assert_eq!(std::fs::read(&film).unwrap(), earlier);
        // the new export wrote its file: it stays, the earlier one is gone
        let d = ExportDestination::reserve(path, &project).unwrap();
        assert!(std::fs::symlink_metadata(&film).is_err(), "moved aside while exporting");
        std::fs::write(&film, b"new film").unwrap();
        drop(d);
        assert_eq!(std::fs::read(&film).unwrap(), b"new film");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "nothing left aside");
        // an earlier export this project uses as media is kept
        std::fs::write(&film, &earlier).unwrap();
        let mut uses = Project::new("Uses it");
        use assembly_media::MediaSource;
        let rate = FrameRate::FPS_24;
        let source = assembly_media::generators::GeneratorSource::new(
            assembly_media::Generator::ColorMatte { color: [0.2, 0.4, 0.6, 1.0] },
            16,
            16,
            rate,
            rate.tick_of(1),
        );
        let info = source.info().clone();
        let clip = assembly_project::MediaClip {
            media: assembly_project::MediaRef::File { path: path.into() },
            info,
            interpret: Default::default(),
            mark_in: None,
            mark_out: None,
            markers: Vec::new(),
            offline: false,
            proxy: None,
            identity: None,
        };
        uses.add_item("film.mp4", assembly_project::Label::Iris, assembly_project::ItemKind::Media(clip), None);
        let error = ExportDestination::reserve(path, &uses).err().unwrap().to_string();
        assert!(error.contains("media this project uses"), "{error}");
        assert_eq!(std::fs::read(&film).unwrap(), earlier);
        // a link is never replaced, even to an earlier export
        #[cfg(unix)]
        {
            let link = dir.join("link.mp4");
            std::os::unix::fs::symlink(&film, &link).unwrap();
            assert!(ExportDestination::reserve(link.to_str().unwrap(), &project).is_err());
            assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(all(test, unix))]
mod ownership_tests {
    use super::*;

    #[test]
    fn failed_caption_cleanup_preserves_replaced_sidecar() {
        let mut session = Session::default();
        session.execute("file.newSequence", json!({"name": "Sidecar replacement", "fps": 30})).unwrap();
        session.execute("captions.add", json!({"seconds": 0, "durationSeconds": 1, "text": "Owned caption"})).unwrap();
        let sequence = session.state.active_sequence.unwrap();
        let dir = std::env::temp_dir().join(format!("fc-sidecar-replacement-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let settings =
            ExportSettings { path: dir.join("export.wav").to_string_lossy().into_owned(), caption_sidecar: Some("srt".into()), ..Default::default() };
        let owned = write_sidecar(&session, &session.project, sequence, &settings).unwrap().unwrap();
        let sidecar = dir.join("export.srt");
        let moved = dir.join("moved.srt");
        std::fs::rename(&sidecar, &moved).unwrap();
        std::fs::write(&sidecar, b"unrelated replacement captions").unwrap();
        drop(owned);
        assert_eq!(std::fs::read(&sidecar).unwrap(), b"unrelated replacement captions");
        assert!(std::fs::read_to_string(&moved).unwrap().contains("Owned caption"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(test)]
mod video_preflight_tests {
    use super::*;
    use assembly_project::{ItemKind, Label, Project, SequenceSettings, TrackKind};

    #[test]
    fn cyclic_picture_dependencies_return_bounded_errors_without_resolving_media() {
        for subclip in [false, true] {
            let session = Session::default();
            let mut project = Project::new("Cycle");
            let sequence = project.new_sequence("Cycle", SequenceSettings::default(), 1, 0, None);
            let rate = FrameRate::FPS_24;
            let range = TimeRange::new(Tick::ZERO, rate.tick_of(1));
            let source = if subclip {
                let item = project.add_item("Cyclic subclip", Label::Iris, ItemKind::Subclip { parent: sequence, range, restrict_trims: false }, None);
                if let ItemKind::Subclip { parent, .. } = &mut project.item_mut(item).unwrap().kind {
                    *parent = item;
                }
                item
            } else {
                sequence
            };
            let clip = project.make_track_item(source, TrackKind::Video, Tick::ZERO, range, rate).unwrap();
            project.sequence_mut(sequence).unwrap().video_tracks[0].items.push(clip);
            let error = preflight_video(&session, &project, sequence, range, None, &mut Vec::new(), &mut 100_000).unwrap_err().to_string();
            assert!(error.to_lowercase().contains("cyclic"), "{error}");
        }
    }

    #[test]
    fn thousand_disjoint_picture_transitions_fit_the_preflight_budget() {
        use assembly_media::{Generator, MediaSource, generators::GeneratorSource};
        use assembly_project::{MediaClip, MediaRef, Transition, TransitionAlign, TransitionId};
        let session = Session::default();
        let mut project = Project::new("Long healthy episode");
        let rate = FrameRate::FPS_24;
        let source = GeneratorSource::new(Generator::ColorMatte { color: [0.2, 0.4, 0.6, 1.0] }, 16, 16, rate, rate.tick_of(1000));
        let media = project.add_item(
            "Online camera",
            Label::Iris,
            ItemKind::Media(MediaClip {
                media: MediaRef::Generator(source.generator.clone()),
                info: source.info().clone(),
                interpret: Default::default(),
                mark_in: None,
                mark_out: None,
                markers: Vec::new(),
                offline: false,
                proxy: None,
                identity: None,
            }),
            None,
        );
        let sequence = project.new_sequence("Long episode", SequenceSettings::default(), 1, 0, None);
        let effect = assembly_project::find_effect("cross_dissolve").unwrap().instance();
        for index in 0..1000 {
            let start = rate.tick_of(index);
            let clip = project.make_track_item(media, TrackKind::Video, start, TimeRange::new(start, rate.tick_of(1)), rate).unwrap();
            let id = clip.id;
            let track = &mut project.sequence_mut(sequence).unwrap().video_tracks[0];
            track.items.push(clip);
            track.transitions.push(Transition {
                id: TransitionId(10_000 + index as u64),
                effect: effect.clone(),
                start,
                duration: Tick(1),
                from: Some(id),
                to: None,
                align: TransitionAlign::StartAtCut,
                reverse: false,
            });
        }
        preflight_video(&session, &project, sequence, TimeRange::new(Tick::ZERO, rate.tick_of(1000)), None, &mut Vec::new(), &mut 100_000).unwrap();
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod caption_warning_tests {
    use super::*;

    /// Captions the preview shows are burned in when the export makes no caption choice (regression:
    /// a 60 s trailer exported without its 15 captions, with only a warning); leaving them out on purpose
    /// (`burnCaptions: false`) is reported in the export's reply.
    #[test]
    fn exporting_without_the_sequences_captions_warns() {
        let mut s = Session::default();
        s.execute("file.newSequence", json!({"name": "Captioned", "width": 64, "height": 64, "fps": 30})).unwrap();
        let m = s.execute("file.newColorMatte", json!({"color": "#336699", "seconds": 1})).unwrap();
        s.execute("timeline.place", json!({"item": m["item"], "seconds": 0, "insert": false})).unwrap();
        s.execute("captions.add", json!({"seconds": 0, "durationSeconds": 1, "text": "Hello world"})).unwrap();
        let dir = std::env::temp_dir().join(format!("fc-caption-warning-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let export = |s: &mut Session, name: &str, extra: Value| {
            let mut p = json!({"path": dir.join(name).to_string_lossy(), "format": "h264", "wait": true, "audio": false});
            p.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            s.execute("file.exportMedia", p).unwrap()
        };
        let (_, default) = settings_from_params(&s, &json!({"format": "h264"}), "test").unwrap();
        assert!(default.burn_captions, "captions the sequence shows are burned in by default");
        let (_, side) = settings_from_params(&s, &json!({"format": "h264", "captionSidecar": "srt"}), "test").unwrap();
        assert!(!side.burn_captions, "a sidecar is a caption choice: not burned in as well");
        let (_, patch) = settings_from_params(&s, &json!({"format": "h264", "settings": {"burnCaptions": false}}), "test").unwrap();
        assert!(!patch.burn_captions, "the app's export settings keep their own choice");
        let plain = export(&mut s, "plain.mp4", json!({}));
        let off = export(&mut s, "off.mp4", json!({"burnCaptions": false}));
        let burned = export(&mut s, "burned.mp4", json!({"burnCaptions": true}));
        let sidecar = export(&mut s, "sidecar.mp4", json!({"captionSidecar": "srt"}));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(plain.get("warning").is_none(), "default export burned the captions in: {plain}");
        let w = off["warning"].as_str().unwrap_or_default();
        assert!(w.contains("1 caption(s) that are not in this export"), "no warning for left-out captions: {off}");
        assert!(burned.get("warning").is_none(), "burned-in captions warned: {burned}");
        assert!(sidecar.get("warning").is_none(), "sidecar captions warned: {sidecar}");
    }
}
