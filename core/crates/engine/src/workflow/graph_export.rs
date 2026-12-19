//! Reviewed native exports, prepared and encoded on a host worker into a fresh owned attempt.
use crate::Session;
use assembly_export::{ExportSettings, Format};
use assembly_project::{ItemId, MediaRef};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Component, Path, PathBuf},
    sync::{
        Arc, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
pub type Result<T> = std::result::Result<T, String>;
#[derive(Clone, Debug)]
pub struct ExportContext {
    pub output_dir: PathBuf,
    pub input_id: String,
}
fn check_cancel(flag: &AtomicBool) -> Result<()> {
    if flag.load(Ordering::Acquire) { Err("Native export cancelled".into()) } else { Ok(()) }
}
fn binding(session: &Session, value: &Value) -> Result<ItemId> {
    if value["project_path"].as_str() != session.path.as_deref() || value["project_revision"].as_u64() != Some(session.revision) {
        return Err("Export project or native revision changed".into());
    }
    let id = ItemId(value["sequence"].as_u64().ok_or("Export requires an explicit native sequence")?);
    session.project.sequence(id).ok_or("Export sequence no longer exists")?;
    Ok(id)
}
fn source_hashes(session: &Session, flag: &AtomicBool) -> Result<BTreeMap<String, String>> {
    let mut paths = BTreeMap::new();
    let mut add = |path: &str, sequence: bool| -> Result<()> {
        let files = if sequence {
            crate::media_pool::image_sequence_frames(path, session.services.as_ref())
                .map_err(|e| e.to_string())?
                .into_iter()
                .map(|p| p.ok_or_else(|| "Export image sequence has missing frames".to_owned()))
                .collect::<Result<Vec<_>>>()?
        } else {
            vec![path.into()]
        };
        if files.len() > 16384 {
            return Err("Too many linked export dependency files".into());
        }
        for path in files {
            check_cancel(flag)?;
            let real = fs::canonicalize(&path).map_err(|e| e.to_string())?;
            if !real.is_file() {
                return Err("Export dependency must be a file".into());
            }
            let name = real.to_str().ok_or("Export source path is not UTF-8")?.to_owned();
            if paths.len() >= 16384 && !paths.contains_key(&name) {
                return Err("Too many linked export dependency files".into());
            }
            if let std::collections::btree_map::Entry::Vacant(entry) = paths.entry(name) {
                entry.insert(super::graph_content::hash_file(&real, flag)?);
            }
        }
        Ok(())
    };
    let root = session.state.active_sequence.ok_or("Select an export sequence")?;
    let mut pending = vec![root];
    let mut visited = BTreeSet::new();
    while let Some(id) = pending.pop() {
        if !visited.insert(id) {
            continue;
        }
        if visited.len() > 16384 {
            return Err("Export dependency graph exceeds limit".into());
        }
        let item = session.project.items.get(&id).ok_or("Referenced export item is missing")?;
        match &item.kind {
            assembly_project::ItemKind::Sequence(sequence) => pending.extend(
                sequence
                    .all_tracks()
                    .filter(|track| track.enabled && !track.muted)
                    .flat_map(|track| track.items.iter().filter(|clip| clip.enabled).map(|clip| clip.item)),
            ),
            assembly_project::ItemKind::Subclip { parent, .. } => pending.push(*parent),
            assembly_project::ItemKind::Media(media) => {
                if let MediaRef::File { path } = &media.media {
                    add(path, media.info.kind == assembly_media::MediaKind::ImageSequence)?;
                }
            }
            _ => {}
        }
        if let Some(graphic) = session.project.podcast_graphics.get(&id) {
            let native = crate::podcast_graphics::load(graphic).map_err(|e| e.to_string())?;
            for item in native.project.items.values() {
                if let assembly_motion_engine::project::ItemKind::Footage(footage) = &item.kind {
                    if matches!(footage.kind, assembly_motion_engine::project::FootageKind::Model | assembly_motion_engine::project::FootageKind::Data) {
                        return Err("Graph export cannot yet bind external model/data dependencies".into());
                    }
                    add(&footage.path, footage.kind == assembly_motion_engine::project::FootageKind::Sequence)?;
                }
            }
        }
    }
    Ok(paths)
}
fn check_sources(proposal: &Value, flag: &AtomicBool) -> Result<()> {
    let files = proposal["source_hashes"].as_object().filter(|v| v.len() <= 16384).ok_or("Export source provenance missing")?;
    for (path, expected) in files {
        if expected.as_str() != Some(super::graph_content::hash_file(Path::new(path), flag)?.as_str()) {
            return Err("Native export source bytes changed after review".into());
        }
    }
    Ok(())
}
pub fn plan(session: &Session, target: &Value, settings: &Value) -> Result<Value> {
    plan_with_cancel(session, target, settings, &AtomicBool::new(false))
}
pub fn plan_with_cancel(session: &Session, target: &Value, settings: &Value, flag: &AtomicBool) -> Result<Value> {
    check_cancel(flag)?;
    let sequence = binding(session, target)?;
    let object = settings.as_object().ok_or("Export settings must be an object")?;
    if object.keys().any(|key| {
        !matches!(
            key.as_str(),
            "preset" | "format" | "range" | "start_seconds" | "end_seconds" | "width" | "height" | "fps" | "audio" | "quality" | "bitrate_kbps"
        )
    }) {
        return Err("Unsupported graph export setting; output paths belong to the host".into());
    }
    if settings.get("preset").is_some() == settings.get("format").is_some() {
        return Err("Choose exactly one native preset or format".into());
    }
    if let Some(preset) = settings.get("preset")
        && !preset.as_str().is_some_and(|s| !s.trim().is_empty() && s.len() <= 256)
    {
        return Err("Choose a readable native preset name".into());
    }
    if let Some(format) = settings.get("format")
        && !matches!(format.as_str(), Some("wav" | "aiff" | "h264" | "prores" | "dnxhr" | "mjpeg"))
    {
        return Err("Choose a supported single-file export format".into());
    }
    let range = settings["range"].as_str().ok_or("Choose entire or custom export range")?;
    if !matches!(range, "entire" | "custom") {
        return Err("Choose entire or custom export range".into());
    }
    if range == "entire" && (settings.get("start_seconds").is_some() || settings.get("end_seconds").is_some()) {
        return Err("Entire-sequence export cannot carry hidden custom bounds".into());
    }
    let timeline = session.project.sequence(sequence).ok_or("Export sequence missing")?;
    if timeline.duration().0 <= 0 {
        return Err("Cannot export an empty native sequence".into());
    }
    let mut params = json!({"sequence":sequence.0,"range":range});
    for key in ["preset", "format", "width", "height", "fps", "audio", "quality"] {
        if let Some(value) = settings.get(key) {
            params[key] = value.clone();
        }
    }
    if let Some(value) = settings.get("audio")
        && !value.is_boolean()
    {
        return Err("Export audio must be true or false".into());
    }
    if let Some(value) = settings.get("quality")
        && value.as_u64().is_none_or(|v| v > 100)
    {
        return Err("Export quality must be an integer from 0 to 100".into());
    }
    if settings.get("width").is_some() != settings.get("height").is_some() {
        return Err("Choose both export width and height".into());
    }
    if let (Some(w), Some(h)) = (settings.get("width"), settings.get("height")) {
        let w = w.as_u64().filter(|v| (2..=3840).contains(v)).ok_or("Export width outside bounds")?;
        let h = h.as_u64().filter(|v| (2..=3840).contains(v)).ok_or("Export height outside bounds")?;
        if w * h > 8294400 {
            return Err("Export canvas outside native bounds".into());
        }
    }
    if let Some(fps) = settings.get("fps")
        && !fps.as_f64().is_some_and(|v| v.is_finite() && (1.0..=120.0).contains(&v))
    {
        return Err("Export frame rate outside native bounds".into());
    }
    if let Some(value) = settings.get("bitrate_kbps") {
        if !value.as_u64().is_some_and(|v| (64..=100000).contains(&v)) {
            return Err("Export bitrate outside supported bounds".into());
        }
        params["bitrateKbps"] = value.clone();
    }
    if range == "custom" {
        let start = settings["start_seconds"].as_f64().filter(|v| v.is_finite() && *v >= 0.0).ok_or("Custom export start required")?;
        let end = settings["end_seconds"]
            .as_f64()
            .filter(|v| v.is_finite() && *v > start && *v <= timeline.duration().seconds())
            .ok_or("Custom export end must follow start within the native sequence")?;
        params["startSeconds"] = json!(start);
        params["endSeconds"] = json!(end);
    }
    let (_, mut native) = crate::export_tools::settings_from_params(session, &params, "workflow.graph.export").map_err(|e| e.to_string())?;
    native.range = crate::export_tools::range_param(session, &session.project, sequence, params.get("range"), &params, "workflow.graph.export")
        .map_err(|e| e.to_string())?;
    if !matches!(native.format, Format::Wav | Format::Aiff | Format::H264 | Format::ProRes | Format::DnxHr | Format::Mjpeg) || native.caption_sidecar.is_some()
    {
        return Err("Graph export currently requires one media file with no sidecar".into());
    }
    if !assembly_export::available(native.format) {
        return Err("Selected native encoder is unavailable".into());
    }
    let range = assembly_export::export_range(&session.project, sequence, &native).map_err(|e| e.to_string())?;
    if range.duration.0 <= 0 {
        return Err("Native export range is empty".into());
    }
    native.path.clear();
    let resolved = native.resolve(timeline.settings.width, timeline.settings.height, timeline.settings.frame_rate, timeline.settings.sample_rate);
    let (first, end) = assembly_export::frame_span(resolved.rate, range);
    if !native.has_audio() && !native.has_video() {
        return Err("Export must contain audio or video".into());
    }
    let mut project = (*session.project).clone();
    project.last_active_sequence = None;
    let project_hash = format!("{:x}", Sha256::digest(serde_json::to_vec(&project).map_err(|e| e.to_string())?));
    let hashes = source_hashes(session, flag)?;
    Ok(
        json!({"kind":"export-media","binding":target,"source_project_hash":project_hash,"settings":native,"input_settings":settings,"filename":format!("output.{}",native.extension()),"source_hashes":hashes,"expected":{"start_ticks":range.start.0,"duration_ticks":range.duration.0,"seconds":range.duration.seconds(),"video":native.has_video(),"audio":native.has_audio(),"width":resolved.width,"height":resolved.height,"fps_num":resolved.rate.num,"fps_den":resolved.rate.den,"sample_rate":resolved.sample_rate,"channels":resolved.channels,"frames":end.saturating_sub(first)},"summary":format!("Export {} seconds as {} into a new owned artifact",range.duration.seconds(),native.format.label())}),
    )
}
fn owned_root(session: &Session, context: &ExportContext) -> Result<PathBuf> {
    let project = session.path.as_ref().ok_or("Save the native project before export")?;
    let root = PathBuf::from(format!("{project}.fcgraph-jobs"));
    if !root.is_absolute()
        || !context.output_dir.is_absolute()
        || context.output_dir.exists()
        || context.input_id.is_empty()
        || context.input_id.len() > 200
        || context.output_dir.components().any(|c| matches!(c, Component::ParentDir))
    {
        return Err("Export requires a fresh absolute owned attempt directory and input ID".into());
    }
    if fs::symlink_metadata(&root).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err("Export job root cannot be a symbolic link".into());
    }
    fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    let canonical = fs::canonicalize(&root).map_err(|e| e.to_string())?;
    let parent = fs::canonicalize(context.output_dir.parent().ok_or("Export attempt needs a parent")?).map_err(|e| e.to_string())?;
    if parent != canonical {
        return Err("Export attempt must be a direct child of this project's fcgraph-jobs directory".into());
    }
    fs::create_dir(&context.output_dir).map_err(|e| e.to_string())?;
    fs::canonicalize(&context.output_dir).map_err(|e| e.to_string())
}
/// Native wait:false job, observed entirely on this host worker. Cancellation never
/// releases the host slot while the encoder still owns its destination.
pub fn run(session: &mut Session, proposal: &Value, context: &ExportContext, cancel: Arc<AtomicBool>, on_progress: &dyn Fn(f64, &str)) -> Result<Value> {
    check_cancel(&cancel)?;
    if proposal["kind"] != "export-media" {
        return Err("Expected a fixed native export proposal".into());
    }
    // The outer runtime authorizes the current native revision. Reopening or an
    // exact Undo/Redo may change only that counter; regenerate every semantic
    // setting, source hash and project hash before accepting that fresh review.
    let mut rebound = proposal.clone();
    rebound["binding"]["project_revision"] = json!(session.revision);
    let sequence = binding(session, &rebound["binding"])?;
    check_sources(proposal, &cancel)?;
    let fresh = plan_with_cancel(session, &rebound["binding"], &proposal["input_settings"], &cancel)?;
    if fresh != rebound {
        return Err("Native export settings, range or source bindings changed after review".into());
    }
    let root = owned_root(session, context)?;
    let name = proposal["filename"]
        .as_str()
        .filter(|name| Path::new(name).file_name().and_then(|n| n.to_str()) == Some(*name))
        .ok_or("Invalid fixed export filename")?;
    let path = root.join(name);
    if path.exists() {
        return Err("Native export output already exists".into());
    }
    let native: ExportSettings = serde_json::from_value(proposal["settings"].clone()).map_err(|e| e.to_string())?;
    let range = native.range.ok_or("Reviewed export range missing")?;
    let response = session
        .execute(
            "file.exportMedia",
            json!({"sequence":sequence.0,"path":path,"settings":native,"range":"custom","startTime":range.start.0,"endTime":range.end().0,"wait":false}),
        )
        .map_err(|e| e.to_string())?;
    let id = response["job"].as_u64().ok_or("Native export did not return its job ID")?;
    let progress = session.jobs.iter().find(|job| job.id == id).ok_or("Native export job disappeared")?.progress.clone();
    let result = session.jobs.iter().find(|job| job.id == id).ok_or("Native export job disappeared")?.result.clone();
    let began = Instant::now();
    let mut timed_out = false;
    let mut progress_failed = false;
    let report = loop {
        if cancel.load(Ordering::Acquire) || began.elapsed() > Duration::from_secs(7200) {
            timed_out = began.elapsed() > Duration::from_secs(7200);
            progress.cancel.store(true, Ordering::Release);
        }
        let status = progress.status.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| on_progress(progress.fraction() as f64, &status))).is_err() {
            progress_failed = true;
            progress.cancel.store(true, Ordering::Release);
        }
        let finished = result.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if let Some(finished) = finished {
            break finished;
        }
        std::thread::sleep(Duration::from_millis(40));
    };
    check_cancel(&cancel)?;
    if timed_out {
        return Err("Native export timed out after its encoder stopped".into());
    }
    if progress_failed {
        return Err("Export progress observer failed after its encoder stopped".into());
    }
    let report = report?;
    if response["path"].as_str() != path.to_str() || report.path != path.to_string_lossy() || !report.extra_files.is_empty() {
        return Err("Native export wrote an unexpected destination or additional files".into());
    }
    check_sources(proposal, &cancel)?;
    let artifact = super::graph_content::read_media(session, &path, &cancel)?;
    let source = session.media.open_file(&artifact.path, session.services.as_ref()).map_err(|e| e.to_string())?;
    let info = source.info();
    if info.has_video() != proposal["expected"]["video"].as_bool().ok_or("Expected streams missing")?
        || info.has_audio() != proposal["expected"]["audio"].as_bool().ok_or("Expected streams missing")?
    {
        return Err("Native export streams differ from reviewed settings".into());
    }
    let duration = proposal["expected"]["seconds"].as_f64().ok_or("Reviewed export duration missing")?;
    let tolerance = if info.has_video() {
        let numerator = u32::try_from(proposal["expected"]["fps_num"].as_u64().ok_or("Reviewed frame rate missing")?)
            .ok()
            .filter(|value| *value > 0)
            .ok_or("Reviewed frame-rate numerator outside supported bounds")?;
        let denominator = u32::try_from(proposal["expected"]["fps_den"].as_u64().ok_or("Reviewed frame rate missing")?)
            .ok()
            .filter(|value| *value > 0)
            .ok_or("Reviewed frame-rate denominator outside supported bounds")?;
        f64::from(denominator) / f64::from(numerator) + 0.001
    } else {
        1.0 / f64::from(info.audio.as_ref().ok_or("Export audio metadata missing")?.sample_rate.max(1)) + 0.001
    };
    if (info.duration.seconds() - duration).abs() > tolerance || artifact.bytes == 0 || report.bytes == 0 {
        return Err("Native export duration or byte count differs from reviewed output".into());
    }
    if let Some(video) = &info.video {
        let numerator = proposal["expected"]["fps_num"].as_u64().filter(|value| *value > 0).ok_or("Expected positive video numerator missing")?;
        let denominator = proposal["expected"]["fps_den"].as_u64().filter(|value| *value > 0).ok_or("Expected positive video denominator missing")?;
        let actual_numerator = u64::try_from(video.frame_rate.num).ok().filter(|value| *value > 0).ok_or("Native video numerator must be positive")?;
        let actual_denominator = u64::try_from(video.frame_rate.den).ok().filter(|value| *value > 0).ok_or("Native video denominator must be positive")?;
        if u128::from(actual_numerator) * u128::from(denominator) != u128::from(actual_denominator) * u128::from(numerator)
            || Some(report.frames) != proposal["expected"]["frames"].as_u64()
        {
            return Err("Native export frame count or frame rate differs from reviewed settings".into());
        }
        if u64::from(video.width) != proposal["expected"]["width"].as_u64().ok_or("Expected dimensions missing")?
            || u64::from(video.height) != proposal["expected"]["height"].as_u64().ok_or("Expected dimensions missing")?
        {
            return Err("Native export dimensions differ from reviewed settings".into());
        }
    }
    if let Some(audio) = &info.audio
        && (u64::from(audio.sample_rate) != proposal["expected"]["sample_rate"].as_u64().ok_or("Expected audio rate missing")?
            || u64::from(audio.channels) != proposal["expected"]["channels"].as_u64().ok_or("Expected audio channels missing")?)
    {
        return Err("Native export audio format differs from reviewed settings".into());
    }
    check_cancel(&cancel)?;
    on_progress(1.0, "Native export verified");
    Ok(
        json!({"path":artifact.path,"sha256":artifact.sha256,"byte_length":artifact.bytes,"media_info":artifact.media_info,"settings":proposal["settings"],"range":proposal["expected"],"binding":fresh["binding"],"source_hashes":proposal["source_hashes"],"source_project_hash":proposal["source_project_hash"],"input_id":context.input_id,"native_job_id":id,"native_report":report,"verified":true}),
    )
}

/// Declarative authoring controls; native planning enforces conditional fields too.
pub fn settings_schema() -> Value {
    json!({"type":"object","additionalProperties":false,"required":["range"],"oneOf":[{"required":["preset"],"not":{"required":["format"]}},{"required":["format"],"not":{"required":["preset"]}}],"properties":{
 "preset":{"type":"string","minLength":1,"maxLength":256,"x-options-source":"export-presets"},
 "format":{"type":"string","enum":["wav","aiff","h264","prores","dnxhr","mjpeg"]},
 "range":{"type":"string","enum":["entire","custom"]},
 "start_seconds":{"type":"number","minimum":0},"end_seconds":{"type":"number","minimum":0},
 "width":{"type":"integer","minimum":2,"maximum":3840},"height":{"type":"integer","minimum":2,"maximum":3840},
 "fps":{"type":"number","minimum":1,"maximum":120},"audio":{"type":"boolean"},
 "quality":{"type":"integer","minimum":0,"maximum":100},"bitrate_kbps":{"type":"integer","minimum":64,"maximum":100000}}})
}
