//! Explicit human source-clock selections. File preparation belongs on a captured worker.
use super::graph_derivatives;
use crate::Session;
use assembly_project::ItemId;
use assembly_time::{FrameRate, Tick};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};
pub type Result<T> = std::result::Result<T, String>;
fn check(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Acquire) { Err("Lecture selections cancelled".into()) } else { Ok(()) }
}
fn source<'a>(s: &'a Session, binding: &Value) -> Result<(&'a str, f64, FrameRate)> {
    if s.path.as_deref().is_none_or(|p| !Path::new(p).is_absolute())
        || binding["project_path"].as_str() != s.path.as_deref()
        || binding["project_revision"].as_u64() != Some(s.revision)
        || binding["sequence"].as_u64() != s.state.active_sequence.map(|id| id.0)
    {
        return Err("Select the exact saved project, native lecture sequence and revision".into());
    }
    let id = ItemId(binding["sequence"].as_u64().ok_or("Select a native lecture sequence")?);
    let record = s.project.podcast_episodes.get(&id).ok_or("Select an imported native lecture episode")?;
    let raw = record.documents.get("transcript.json").filter(|raw| raw.len() <= 4 * 1024 * 1024).ok_or("Native bounded transcript missing")?;
    let analysis = record.documents.get("edits.json").filter(|raw| raw.len() <= 4 * 1024 * 1024).ok_or("Native bounded analysis missing")?;
    let analysis: Value = serde_json::from_str(analysis).map_err(|e| e.to_string())?;
    let duration =
        analysis["episode"]["durationSeconds"].as_f64().filter(|v| v.is_finite() && *v > 0.0 && *v <= 35000.0).ok_or("Invalid native source duration")?;
    let q = s.project.sequence(id).ok_or("Native sequence missing")?;
    Ok((raw, duration, q.settings.frame_rate))
}
fn text(name: &str, label: &str, max: usize) -> Value {
    json!({"name":name,"label":label,"type":"text","required":true,"max_length":max})
}
fn number(name: &str, label: &str, duration: f64, step: f64) -> Value {
    json!({"name":name,"label":label,"type":"number","required":true,"min":0,"max":duration,"step":step,"frame_timing":true})
}
/// Read-only native metadata: no filesystem inspection, file hashing or edits.
pub fn form(s: &Session, binding: &Value) -> Result<Value> {
    let (_, duration, rate) = source(s, binding)?;
    let step = rate.frame_duration().seconds();
    let common = vec![text("id", "Unique selection ID", 80), text("title", "Title", 240)];
    let mut clips = common.clone();
    clips.extend([
        number("start", "Source start (seconds)", duration, step),
        number("end", "Source end (seconds)", duration, step),
        text("rationale", "Why this clip?", 4000),
    ]);
    let mut thumbnails = common;
    thumbnails.extend([number("sourceSeconds", "Source frame (seconds)", duration, step), text("rationale", "Why this frame?", 4000)]);
    Ok(
        json!({"title":"Choose lecture clips and thumbnails","summary":"Choose exact source ranges and frames. These selections prepare candidates; they do not change the lecture.","schema":{"fields":[text("selection_method","How did you choose these selections?",2000),{"name":"clips","label":"Clips","type":"list","required":true,"min":0,"max":16,"item_fields":clips},{"name":"thumbnails","label":"Thumbnails","type":"list","required":true,"min":0,"max":16,"item_fields":thumbnails}]},"context":{"binding":binding,"source_duration_seconds":duration,"frame_step_seconds":step},"initial":{"selection_method":"","clips":[],"thumbnails":[]}}),
    )
}
fn fields(value: &Value, allowed: &[&str]) -> Result<()> {
    let map = value.as_object().ok_or("Expected a form object")?;
    if map.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err("Unsupported lecture selection field".into());
    }
    Ok(())
}
fn bounded_text<'a>(v: &'a Value, key: &str, max: usize) -> Result<&'a str> {
    v[key].as_str().filter(|s| !s.trim().is_empty() && s.len() <= max).ok_or_else(|| format!("Enter bounded {key} text"))
}
fn frame(v: &Value, key: &str, duration: f64, rate: FrameRate, allow_end: bool) -> Result<f64> {
    let seconds = v[key]
        .as_f64()
        .filter(|n| n.is_finite() && *n >= 0.0 && if allow_end { *n <= duration } else { *n < duration })
        .ok_or_else(|| format!("{key} escapes the original source"))?;
    let tick = Tick::from_seconds_f64(seconds);
    if (rate.snap_nearest(tick).0 - tick.0).abs() > 1 {
        return Err(format!("{key} must lie on a native source frame"));
    }
    Ok(seconds)
}
/// Prepare owned immutable files and the canonical host-hashed selection envelope.
pub fn decide(s: &Session, binding: &Value, decision: &Value, output_dir: &Path, cancel: &AtomicBool) -> Result<Value> {
    check(cancel)?;
    let (transcript, duration, rate) = source(s, binding)?;
    fields(decision, &["approved", "values"])?;
    if decision["approved"] != true {
        return Err("Explicitly approve the displayed lecture selections".into());
    }
    let values = &decision["values"];
    fields(values, &["selection_method", "clips", "thumbnails"])?;
    let method = bounded_text(values, "selection_method", 2000)?;
    let mut count = 0;
    for key in ["clips", "thumbnails"] {
        let rows = values[key].as_array().filter(|rows| rows.len() <= 16).ok_or("Use at most 16 rows per selection kind")?;
        count += rows.len();
        for row in rows {
            fields(row, if key == "clips" { &["id", "title", "start", "end", "rationale"] } else { &["id", "title", "sourceSeconds", "rationale"] })?;
            bounded_text(row, "id", 80)?;
            bounded_text(row, "title", 240)?;
            bounded_text(row, "rationale", 4000)?;
            if key == "clips" {
                let a = frame(row, "start", duration, rate, false)?;
                let b = frame(row, "end", duration, rate, true)?;
                if b <= a || b - a > 180.0 {
                    return Err("Choose a positive clip range of at most 180 seconds".into());
                }
            } else {
                frame(row, "sourceSeconds", duration, rate, false)?;
            }
        }
    }
    if count == 0 {
        return Err("Choose at least one clip or thumbnail".into());
    }
    let payload = json!({"version":1,"selectionMethod":method,"clips":values["clips"],"thumbnails":values["thumbnails"]});
    let root = std::path::PathBuf::from(format!("{}.fcgraph-jobs", s.path.as_deref().ok_or("Save the project first")?));
    if !output_dir.is_absolute() || output_dir.parent() != Some(root.as_path()) || output_dir.file_name().is_none_or(|name| name == "." || name == "..") {
        return Err("Choose a fresh owned job folder directly below this project's jobs directory".into());
    }
    check(cancel)?;
    fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    if fs::symlink_metadata(&root).map_err(|e| e.to_string())?.file_type().is_symlink() {
        return Err("Owned jobs directory must not redirect through a symlink".into());
    }
    fs::create_dir(output_dir).map_err(|e| format!("Fresh owned selection folder required: {e}"))?;
    let result = (|| {
        check(cancel)?;
        let transcript_path = output_dir.join("transcript.json");
        let selections_path = output_dir.join("selections.json");
        fs::write(&transcript_path, transcript.as_bytes()).map_err(|e| e.to_string())?;
        fs::write(&selections_path, serde_json::to_vec(&payload).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        let result = graph_derivatives::load_selections(&selections_path, &transcript_path, cancel)?;
        check(cancel)?;
        Ok(result)
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(output_dir);
    }
    result
}
