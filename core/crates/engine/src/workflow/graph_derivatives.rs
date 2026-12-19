//! Isolated editable clip/thumbnail candidates from the existing single-action recipe.
//! No live project or implicit application configuration is opened or modified.
use super::graph_content;
use super::node_registry::{THUMBNAIL_FONTS, THUMBNAIL_LOOK, is_color};
use crate::Session;
use assembly_project::{ItemId, MediaRef};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
pub type Result<T> = std::result::Result<T, String>;
#[derive(Clone, Copy, Debug)]
pub enum Kind {
    Clips,
    Thumbnails,
}
impl Kind {
    fn action(self) -> &'static str {
        match self {
            Self::Clips => "prepareClips",
            Self::Thumbnails => "prepareThumbnails",
        }
    }
    fn key(self) -> &'static str {
        match self {
            Self::Clips => "clips",
            Self::Thumbnails => "thumbnails",
        }
    }
}
/// Trusted host paths. These are never deserialized from graph settings.
#[derive(Clone, Debug)]
pub struct Environment {
    pub node: PathBuf,
    pub cli: PathBuf,
}
/// Resolve only trusted host configuration or the CLI beside this native executable.
/// Graph documents cannot choose a program to execute.
pub fn environment() -> Result<Environment> {
    let cli = std::env::var_os("APPA_LECTURE_NATIVE_CLI")
        .map(PathBuf::from)
        .or_else(|| {
            let executable = std::env::current_exe().ok()?;
            let sibling = executable.parent()?.join("assembly");
            sibling.is_file().then_some(sibling)
        })
        .ok_or("The matching native CLI is not installed beside this app")?;
    let cli = fs::canonicalize(cli).map_err(|e| e.to_string())?;
    let node = std::env::var_os("APPA_NODE_BIN").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("node"));
    Ok(Environment { node, cli })
}
/// Readable native choices; actual file contents are verified in the worker.
pub fn camera_items(session: &Session) -> Vec<Value> {
    session
        .project
        .items
        .iter()
        .filter_map(|(id, item)| {
            let media = item.as_media()?;
            (media.info.has_video() && !media.offline).then(|| json!({"id":id.0,"name":item.name}))
        })
        .collect()
}
const JSON_LIMIT: u64 = 4 * 1024 * 1024;
const PROJECT_LIMIT: u64 = 64 * 1024 * 1024;
fn check(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Acquire) { Err("Derivative preparation cancelled".into()) } else { Ok(()) }
}
fn bytes(path: &Path, limit: u64) -> Result<Vec<u8>> {
    if !path.is_absolute() {
        return Err("Choose an explicit absolute source path".into());
    }
    let meta = fs::metadata(path).map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.len() > limit {
        return Err("Derivative file exceeds its bound or is not regular".into());
    }
    let mut out = vec![];
    fs::File::open(path).map_err(|e| e.to_string())?.take(limit + 1).read_to_end(&mut out).map_err(|e| e.to_string())?;
    if out.len() as u64 > limit {
        return Err("Derivative file exceeds its bound".into());
    }
    Ok(out)
}
fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn text<'a>(value: &'a Value, key: &str, max: usize) -> Result<&'a str> {
    value[key].as_str().filter(|s| !s.trim().is_empty() && s.len() <= max).ok_or_else(|| format!("Explicit bounded {key} text required"))
}
fn number(value: &Value, key: &str) -> Result<f64> {
    value[key].as_f64().filter(|v| v.is_finite() && (0.0..=35000.0).contains(v)).ok_or_else(|| format!("Invalid source {key}"))
}
fn selections(value: &Value) -> Result<()> {
    let object = value.as_object().ok_or("Selections must be a saved object")?;
    if object.keys().any(|key| !["version", "selectionMethod", "transcriptSha256", "clips", "thumbnails"].contains(&key.as_str())) {
        return Err("Unsupported saved selection field".into());
    }
    if value.get("version").is_some() && value["version"] != 1 {
        return Err("Saved selection version must be 1".into());
    }
    for kind in ["clips", "thumbnails"] {
        let Some(rows) = value.get(kind) else { continue };
        let rows = rows.as_array().filter(|r| r.len() <= 16).ok_or("At most 16 saved selections per kind")?;
        let mut ids = BTreeSet::new();
        for row in rows {
            let id = text(row, "id", 80)?;
            if !id.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b)) || !ids.insert(id) {
                return Err("Invalid or duplicate derivative selection ID".into());
            }
            text(row, "title", 240)?;
            let allowed: &[&str] = if kind == "clips" {
                &["id", "title", "start", "end", "rationale", "reason", "contextNotes", "caveat", "graphic"]
            } else {
                &["id", "title", "sourceSeconds", "rationale", "reason", "contextNotes", "caveat"]
            };
            if row.as_object().ok_or("Selection must be an object")?.keys().any(|key| !allowed.contains(&key.as_str())) {
                return Err("Unsupported derivative selection field".into());
            }
            for key in ["rationale", "reason", "contextNotes", "caveat"] {
                if row.get(key).is_some() {
                    text(row, key, 4000)?;
                }
            }
            if kind == "clips" {
                let a = number(row, "start")?;
                let b = number(row, "end")?;
                if b <= a || b - a > 180.0 {
                    return Err("Clip selection requires a positive range of at most 180 seconds".into());
                }
                if let Some(graphic) = row.get("graphic") {
                    let steps = graphic["steps"].as_array().filter(|a| !a.is_empty() && a.len() <= 6).ok_or("Clip graphic needs 1–6 text steps")?;
                    for step in steps {
                        if step.as_str().is_none_or(|s| s.trim().is_empty() || s.len() > 128) {
                            return Err("Invalid supplied graphic step".into());
                        }
                    }
                    if let Some(cues) = graphic.get("sourceCues") {
                        let cues = cues.as_array().filter(|v| v.len() == steps.len()).ok_or("Graphic cues must match its supplied steps")?;
                        if cues.iter().any(|cue| !cue.as_f64().is_some_and(|v| v.is_finite() && v >= a && v < b)) {
                            return Err("Graphic cue escapes selected source range".into());
                        }
                    }
                }
            } else {
                number(row, "sourceSeconds")?;
            }
        }
    }
    Ok(())
}
/// Saved selections and transcript are inspected once and fingerprinted by the host.
pub fn load_selections(path: &Path, transcript: &Path, cancel: &AtomicBool) -> Result<Value> {
    check(cancel)?;
    let data = bytes(path, JSON_LIMIT)?;
    let payload: Value = serde_json::from_slice(&data).map_err(|e| e.to_string())?;
    selections(&payload)?;
    let transcript_data = bytes(transcript, JSON_LIMIT)?;
    let parsed: Value = serde_json::from_slice(&transcript_data).map_err(|e| e.to_string())?;
    let words = parsed["words"].as_array().filter(|w| !w.is_empty() && w.len() <= 100000).ok_or("Supplied transcript needs bounded actual words")?;
    let mut previous = 0.0;
    for word in words {
        let a = number(word, "start")?;
        let b = number(word, "end")?;
        if a < previous {
            return Err("Transcript words must be in source-time order".into());
        }
        previous = a;
        if b <= a {
            text(word, "word", 4000)?;
            return Err("Invalid transcript word range".into());
        }
        text(word, "word", 4000)?;
    }
    let transcript_sha = digest(&transcript_data);
    if payload.get("transcriptSha256").is_some() && payload["transcriptSha256"] != transcript_sha {
        return Err("Saved selections refer to another transcript".into());
    }
    check(cancel)?;
    Ok(
        json!({"contract":"lecture-selections/1","path":fs::canonicalize(path).map_err(|e|e.to_string())?,"sha256":digest(&data),"payload":payload,"transcript_path":fs::canonicalize(transcript).map_err(|e|e.to_string())?,"transcript_sha256":transcript_sha}),
    )
}
fn native_inputs(s: &Session, binding: &Value, settings: &Value, selected: &Value, kind: Kind, cancel: &AtomicBool) -> Result<BTreeMap<String, String>> {
    if s.path.as_deref().is_none_or(|p| !Path::new(p).is_absolute())
        || binding["project_path"].as_str() != s.path.as_deref()
        || binding["project_revision"].as_u64() != Some(s.revision)
        || binding["sequence"].as_u64() != s.state.active_sequence.map(|id| id.0)
    {
        return Err("Select the exact saved project, native sequence and revision".into());
    }
    let settings_object = settings.as_object().ok_or("Derivative settings must be an object")?;
    let look = |key: &str| matches!(kind, Kind::Thumbnails) && THUMBNAIL_LOOK.iter().any(|(name, ..)| *name == key);
    if settings_object.keys().any(|key| !["camera_item", "brand_name"].contains(&key.as_str()) && !look(key)) {
        return Err("Unsupported derivative setting".into());
    }
    let camera = settings["camera_item"].as_u64().filter(|id| *id <= 9_007_199_254_740_991).map(ItemId).ok_or("Choose an explicit original camera item")?;
    text(settings, "brand_name", 240)?;
    thumbnail_look(settings)?;
    let sequence = s.state.active_sequence.ok_or("Open the selected native episode")?;
    let q = s.project.sequence(sequence).ok_or("Selected sequence is missing")?;
    let record = s.project.podcast_episodes.get(&sequence).ok_or("Select an imported native lecture episode")?;
    let transcript: Value =
        serde_json::from_slice(&bytes(Path::new(selected["transcript_path"].as_str().ok_or("Explicit transcript path missing")?), JSON_LIMIT)?)
            .map_err(|e| e.to_string())?;
    let embedded: Value =
        serde_json::from_str(record.documents.get("transcript.json").ok_or("Native episode transcript missing")?).map_err(|e| e.to_string())?;
    if transcript["words"] != embedded["words"] {
        return Err("Saved transcript words differ from the selected native episode".into());
    }
    let tracks: Vec<_> = q
        .audio_tracks
        .iter()
        .filter(|t| {
            t.enabled
                && !t.muted
                && t.items.iter().any(|c| {
                    c.enabled && s.project.item(c.item).and_then(|i| i.as_media()).is_some_and(|m| m.info.kind == assembly_media::MediaKind::AudioOnly)
                })
        })
        .collect();
    if tracks.len() != 1 {
        return Err("Existing derivative recipe requires one enabled production-audio track".into());
    }
    let track = tracks.first().copied().ok_or("Production audio is missing")?;
    let audio: Vec<_> = track
        .items
        .iter()
        .filter(|c| c.enabled && s.project.item(c.item).and_then(|i| i.as_media()).is_some_and(|m| m.info.kind == assembly_media::MediaKind::AudioOnly))
        .collect();
    if audio.is_empty() || audio.len() > 20000 || audio.iter().map(|c| c.item).collect::<BTreeSet<_>>().len() != 1 {
        return Err("Production audio needs one bounded source clock".into());
    }
    let camera_media = s
        .project
        .item(camera)
        .and_then(|i| i.as_media())
        .filter(|m| m.info.has_video() && !m.offline)
        .ok_or("Selected camera item needs actual online video")?;
    let mut files = BTreeMap::new();
    for item in [camera, audio.first().ok_or("Missing audio")?.item] {
        if record.sources.iter().find(|source| source.item == item).is_some_and(|source| source.offset.0 != 0) {
            return Err("Existing derivative recipe requires zero-offset source clocks; explicit remapping is needed".into());
        }
        let media = s.project.item(item).and_then(|i| i.as_media()).ok_or("Source media missing")?;
        let MediaRef::File { path } = &media.media else { return Err("Derivatives require explicit local camera/audio recordings".into()) };
        let path = fs::canonicalize(path).map_err(|e| e.to_string())?;
        let actual = s.media.open_file(path.to_str().ok_or("Media path must be UTF-8")?, s.services.as_ref()).map_err(|e| e.to_string())?;
        if (item == camera && !actual.info().has_video()) || (item != camera && !actual.info().has_audio()) {
            return Err("Selected derivative media no longer contains the required native video/audio".into());
        }
        files.insert(path.to_string_lossy().into_owned(), graph_content::hash_file(&path, cancel)?);
    }
    for clip in &audio {
        if clip.speed != 1.0
            || clip.reverse
            || clip.frame_hold.is_some()
            || [clip.start.0, clip.source_in.0, clip.duration.0].iter().any(|v| *v < 0 || *v > 9_007_199_254_740_991)
        {
            return Err("Derivative source clock is retimed or exceeds exact native numeric bounds".into());
        }
        let end = clip.start.0.checked_add(clip.duration.0).ok_or("Native clock overflow")?;
        if end > 9_007_199_254_740_991 || clip.source_in.0.checked_add(clip.duration.0).is_none_or(|end| end > 9_007_199_254_740_991) {
            return Err("Derivative clock exceeds exact JavaScript tick bounds".into());
        }
        if !q.video_tracks.iter().flat_map(|t| &t.items).any(|c| {
            c.enabled
                && c.item == camera
                && c.speed == 1.0
                && !c.reverse
                && c.frame_hold.is_none()
                && c.start <= clip.start
                && c.start.0.checked_add(c.duration.0).is_some_and(|v| v >= end)
                && c.source_in.0.checked_sub(c.start.0) == clip.source_in.0.checked_sub(clip.start.0)
        }) {
            return Err("Chosen camera does not match the accepted production source clock".into());
        }
    }
    let rows =
        selected["payload"][kind.key()].as_array().filter(|rows| !rows.is_empty()).ok_or("Choose at least one saved selection for this derivative kind")?;
    for row in rows {
        let end = if matches!(kind, Kind::Clips) { number(row, "end")? } else { number(row, "sourceSeconds")? + 1.0 };
        if end > camera_media.info.duration.seconds() {
            return Err("Chosen camera does not cover the selected source interval".into());
        }
    }
    Ok(files)
}
/// Worker input keys for thumbnail look settings that differ from the original treatment.
/// Defaults are omitted so existing graphs send byte-identical input to the renderer.
pub fn thumbnail_look(settings: &Value) -> Result<serde_json::Map<String, Value>> {
    let mut out = serde_json::Map::new();
    for (name, key, default) in THUMBNAIL_LOOK {
        let Some(value) = settings.get(name) else { continue };
        let value = value.as_str().ok_or_else(|| format!("Invalid thumbnail {name}"))?;
        let valid = if name == "font" { THUMBNAIL_FONTS.contains(&value) } else { is_color(value) };
        if !valid {
            return Err(format!("Invalid thumbnail {name}"));
        }
        if !value.eq_ignore_ascii_case(default) {
            out.insert(key.into(), Value::from(value));
        }
    }
    Ok(out)
}
#[cfg(unix)]
fn stop(child: &mut Child) -> Result<()> {
    let group = format!("-{}", child.id());
    let status = Command::new("/bin/kill").args(["-KILL", "--", &group]).status().map_err(|e| e.to_string())?;
    if !status.success() {
        let _ = child.kill();
        let _ = child.wait();
        return Err("Could not terminate the owned derivative process group".into());
    }
    child.wait().map_err(|e| e.to_string())?;
    Ok(())
}
#[cfg(not(unix))]
fn stop(child: &mut Child) -> Result<()> {
    let _ = child.kill();
    let _ = child.wait();
    Err("Derivative process-tree cancellation is unavailable on this platform".into())
}
fn worker(root: &Path, env: &Environment, cancel: &AtomicBool) -> Result<Value> {
    if crate::PUBLIC_BUILD {
        return Err("The derivative worker is unavailable in this build".into());
    }
    let script = fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../scripts/graph-derivatives-worker.mjs")).map_err(|e| e.to_string())?;
    let stdout = root.join("derivative-worker.log");
    let stderr = root.join("derivative-worker-errors.log");
    let out = fs::OpenOptions::new().write(true).create_new(true).open(&stdout).map_err(|e| e.to_string())?;
    let err = fs::OpenOptions::new().write(true).create_new(true).open(&stderr).map_err(|e| e.to_string())?;
    let mut command = Command::new(&env.node);
    command.arg("--max-old-space-size=512").arg(script).arg(root).stdin(Stdio::null()).stdout(Stdio::from(out)).stderr(Stdio::from(err));
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command.spawn().map_err(|e| format!("Cannot start the trusted derivative worker: {e}"))?;
    let began = Instant::now();
    let result = root.join("derivative-result.json");
    let exit = loop {
        let reason = if cancel.load(Ordering::Acquire) {
            Some("Derivative preparation cancelled")
        } else if began.elapsed() > Duration::from_secs(900) {
            Some("Derivative preparation timed out after 900 seconds")
        } else if [&stdout, &stderr].iter().any(|path| fs::metadata(path).map(|m| m.len() > 4 * 1024 * 1024).unwrap_or(true))
            || fs::metadata(&result).is_ok_and(|m| m.len() > JSON_LIMIT)
        {
            Some("Derivative worker output exceeded its limit")
        } else {
            None
        };
        if let Some(reason) = reason {
            stop(&mut child)?;
            return Err(reason.into());
        }
        match child.try_wait() {
            Ok(Some(exit)) => break exit,
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => {
                let _ = stop(&mut child);
                return Err(e.to_string());
            }
        }
    };
    check(cancel)?;
    if !result.is_file() {
        return Err("Derivative worker exited without a result; inspect derivative-worker-errors.log".into());
    }
    let value: Value = serde_json::from_slice(&bytes(&result, JSON_LIMIT)?).map_err(|e| e.to_string())?;
    if !exit.success() || value["status"] != "prepared" {
        return Err(format!("Derivative preparation failed: {}", value["error"]["message"].as_str().unwrap_or("inspect worker errors")));
    }
    Ok(value)
}
fn artifact(path: &Path, root: &Path, limit: u64, cancel: &AtomicBool) -> Result<Value> {
    let real = fs::canonicalize(path).map_err(|e| e.to_string())?;
    if !real.starts_with(root) {
        return Err("Derivative artifact escaped its owned output folder".into());
    }
    let data = bytes(&real, limit)?;
    check(cancel)?;
    Ok(json!({"path":real,"sha256":digest(&data),"bytes":data.len()}))
}
/// Produce real editable candidate files and native PNGs only. Live native state is immutable.
pub fn prepare(
    session: &Session,
    binding: &Value,
    selected: &Value,
    kind: Kind,
    settings: &Value,
    output_dir: &Path,
    environment: &Environment,
    cancel: &AtomicBool,
) -> Result<Value> {
    check(cancel)?;
    if cfg!(not(unix)) {
        return Err("Native derivative preparation currently requires owned Unix process-group cancellation".into());
    }
    if !environment.cli.is_absolute() || !environment.cli.is_file() || environment.node.as_os_str().is_empty() {
        return Err("Trusted native CLI and Node environment must be supplied explicitly".into());
    }
    if selected["contract"] != "lecture-selections/1" {
        return Err("Connect inspected saved lecture selections".into());
    }
    let loaded = load_selections(
        Path::new(selected["path"].as_str().ok_or("Selection path missing")?),
        Path::new(selected["transcript_path"].as_str().ok_or("Transcript path missing")?),
        cancel,
    )?;
    if loaded != *selected {
        return Err("Saved derivative selections or transcript changed".into());
    }
    if selected["payload"][kind.key()].as_array().is_some_and(|rows| rows.is_empty()) {
        super::graph_derivative_forms::form(session, binding)?;
        let files = BTreeMap::from([
            (selected["path"].as_str().ok_or("Selection path missing")?.to_owned(), selected["sha256"].clone()),
            (selected["transcript_path"].as_str().ok_or("Transcript path missing")?.to_owned(), selected["transcript_sha256"].clone()),
        ]);
        return Ok(
            json!({"contract":"lecture-derivative-collection/1","kind":kind.key(),"status":"needs_review","review_required":true,"binding":binding,"items":[],"source_bindings":files,"limitations":[],"published_live":false,"reason":"No candidates of this kind were selected"}),
        );
    }
    let mut files = native_inputs(session, binding, settings, selected, kind, cancel)?;
    files.insert(selected["path"].as_str().ok_or("Selection path missing")?.into(), selected["sha256"].as_str().ok_or("Selection digest missing")?.into());
    files.insert(
        selected["transcript_path"].as_str().ok_or("Transcript path missing")?.into(),
        selected["transcript_sha256"].as_str().ok_or("Transcript digest missing")?.into(),
    );
    let project = session.path.as_deref().ok_or("Save explicit project")?;
    let parent = PathBuf::from(format!("{project}.fcgraph-jobs"));
    if !output_dir.is_absolute()
        || output_dir.parent() != Some(parent.as_path())
        || output_dir.exists()
        || output_dir.components().any(|part| matches!(part, std::path::Component::ParentDir))
    {
        return Err("Derivatives need a fresh owned folder directly under the selected project's .fcgraph-jobs".into());
    }
    fs::create_dir_all(&parent).map_err(|e| e.to_string())?;
    if fs::symlink_metadata(&parent).map_err(|e| e.to_string())?.file_type().is_symlink() {
        return Err("Derivative parent cannot be a symbolic link".into());
    }
    fs::create_dir(output_dir).map_err(|e| e.to_string())?;
    let root = fs::canonicalize(output_dir).map_err(|e| e.to_string())?;
    let sequence = session.state.active_sequence.ok_or("Missing explicit sequence")?;
    let mut project = (*session.project).clone();
    project.last_active_sequence = Some(sequence);
    let snapshot = assembly_format::encode(&project, false).map_err(|e| e.to_string())?;
    if snapshot.is_empty() || snapshot.len() as u64 > PROJECT_LIMIT {
        return Err("Captured native project exceeds derivative snapshot bound".into());
    }
    let baseline = root.join("baseline.assembly");
    fs::write(&baseline, &snapshot).map_err(|e| e.to_string())?;
    let transcript = root.join("transcript.json");
    fs::write(&transcript, bytes(Path::new(selected["transcript_path"].as_str().ok_or("Transcript missing")?), JSON_LIMIT)?).map_err(|e| e.to_string())?;
    let selection_path = root.join("selections.json");
    fs::write(&selection_path, bytes(Path::new(selected["path"].as_str().ok_or("Selections missing")?), JSON_LIMIT)?).map_err(|e| e.to_string())?;
    let mut input = json!({"action":kind.action(),"baseline":baseline,"transcriptPath":transcript,"selectionsPath":selection_path,"sequenceId":sequence.0,"cameraItem":settings["camera_item"],"brandName":settings["brand_name"],"cliPath":environment.cli});
    if let (Kind::Thumbnails, Some(object)) = (kind, input.as_object_mut()) {
        object.extend(thumbnail_look(settings)?);
    }
    fs::write(root.join("derivative-input.json"), serde_json::to_vec(&input).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let prepared = worker(&root, environment, cancel)?;
    let rows = prepared["manifest"][kind.key()].as_array().ok_or("Native derivative manifest missing candidates")?;
    let expected = selected["payload"][kind.key()].as_array().ok_or("Selection rows missing")?;
    if rows.len() != expected.len() {
        return Err("Native derivative candidate count differs from explicit selections".into());
    }
    let mut items = vec![];
    for row in rows {
        check(cancel)?;
        if !expected.iter().any(|s| s["id"] == row["id"]) {
            return Err("Native worker returned an unknown candidate".into());
        }
        let project_path = Path::new(row["projectPath"].as_str().ok_or("Editable candidate path missing")?);
        let native = artifact(project_path, &root, PROJECT_LIMIT, cancel)?;
        let candidate = assembly_format::decode(&bytes(project_path, PROJECT_LIMIT)?).map_err(|e| e.to_string())?;
        let seq = row["sequenceId"].as_u64().map(ItemId).ok_or("Native derivative sequence missing")?;
        let q = candidate.project.sequence(seq).ok_or("Editable candidate sequence is missing")?;
        let (width, height) = if matches!(kind, Kind::Clips) { (1080, 1920) } else { (1920, 1080) };
        if q.settings.width != width || q.settings.height != height {
            return Err("Derivative native canvas differs from its declared kind".into());
        }
        let preview_path = Path::new(row["previewPath"].as_str().ok_or("Native PNG preview missing")?);
        let mut preview = artifact(preview_path, &root, 20 * 1024 * 1024, cancel)?;
        let png = bytes(preview_path, 20 * 1024 * 1024)?;
        let header = png.get(..24).ok_or("Native PNG preview is truncated")?;
        if header.get(..16) != Some(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR") {
            return Err("Native preview is not PNG".into());
        }
        let w = u32::from_be_bytes(header.get(16..20).ok_or("Missing PNG width")?.try_into().map_err(|_| "Bad PNG width")?);
        let h = u32::from_be_bytes(header.get(20..24).ok_or("Missing PNG height")?.try_into().map_err(|_| "Bad PNG height")?);
        if w != width || h != height {
            return Err("Native PNG dimensions differ from derivative canvas".into());
        }
        preview["width"] = json!(w);
        preview["height"] = json!(h);
        let captions = row["captionPath"].as_str().map(|path| artifact(Path::new(path), &root, JSON_LIMIT, cancel)).transpose()?;
        items.push(json!({"id":row["id"],"title":row["title"],"sequence":seq.0,"project":native,"preview":preview,"captions":captions,"source_windows":row["sourceWindows"],"omitted_source_spans":row["omittedSourceSpans"],"partial_caption_words":row["partialCaptionWords"],"review":{"decision":"pending","status":"needs_review"}}));
    }
    if digest(&bytes(&baseline, PROJECT_LIMIT)?) != digest(&snapshot) {
        return Err("Captured baseline was modified by derivative preparation".into());
    }
    for (path, sha) in &files {
        if graph_content::hash_file(Path::new(path), cancel)? != *sha {
            return Err("Selected derivative source bytes changed during preparation".into());
        }
    }
    check(cancel)?;
    Ok(
        json!({"contract":"lecture-derivative-collection/1","kind":kind.key(),"status":"needs_review","review_required":true,"binding":binding,"items":items,"source_bindings":files,"baseline_snapshot":{"path":baseline,"sha256":digest(&snapshot)},"limitations":prepared["manifest"]["limitations"],"published_live":false}),
    )
}

/// Confirm the exact prepared candidate set; this never opens or changes the live project.
pub fn review(collection: &Value, decision: &Value, cancel: &AtomicBool) -> Result<Value> {
    let object = decision.as_object().ok_or("Review must be an object")?;
    if object.keys().any(|key| !["approved", "collection_sha256", "items"].contains(&key.as_str()))
        || decision["approved"] != true
        || collection["contract"] != "lecture-derivative-collection/1"
        || decision["collection_sha256"] != digest(&serde_json::to_vec(collection).map_err(|e| e.to_string())?)
    {
        return Err("Explicitly confirm the exact prepared collection".into());
    }
    for (path, sha) in collection["source_bindings"].as_object().ok_or("Source bindings missing")? {
        if graph_content::hash_file(Path::new(path), cancel)? != sha.as_str().ok_or("Source digest missing")? {
            return Err("Derivative source changed after preparation".into());
        }
    }
    let rows = collection["items"].as_array().ok_or("Candidate collection missing")?;
    let decisions = decision["items"].as_object().ok_or("Decide each prepared candidate explicitly")?;
    if decisions.len() != rows.len() {
        return Err("Decide every prepared candidate exactly once".into());
    }
    for row in rows {
        let id = row["id"].as_str().ok_or("Candidate identity missing")?;
        let choice = decisions.get(id).and_then(Value::as_object).ok_or("Candidate decision missing")?;
        if choice.keys().any(|key| !["decision", "notes"].contains(&key.as_str()))
            || !choice.get("decision").and_then(Value::as_str).is_some_and(|v| ["keep", "revise", "reject"].contains(&v))
            || choice.get("notes").and_then(Value::as_str).is_none_or(|v| v.len() > 4000)
        {
            return Err("Choose Keep, Revise or Reject with bounded notes for each candidate".into());
        }
        for key in ["project", "preview", "captions"] {
            let item = &row[key];
            if item.is_null() && key == "captions" {
                continue;
            }
            let path = item["path"].as_str().ok_or("Candidate path missing")?;
            if graph_content::hash_file(Path::new(path), cancel)? != item["sha256"].as_str().ok_or("Candidate digest missing")? {
                return Err("Prepared candidate changed before confirmation".into());
            }
        }
    }
    check(cancel)?;
    let mut reviewed = collection.clone();
    reviewed["status"] = json!("reviewed");
    reviewed["review_required"] = json!(false);
    reviewed["collection_sha256"] = decision["collection_sha256"].clone();
    for row in reviewed["items"].as_array_mut().ok_or("Candidate collection missing")? {
        row["review"] = decision["items"][row["id"].as_str().ok_or("Candidate identity missing")?].clone();
        row["review"]["status"] = json!("reviewed");
    }
    Ok(reviewed)
}
