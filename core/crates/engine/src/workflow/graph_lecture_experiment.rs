//! One-scene construction attempts on a captured native session. No live publish.
use super::graph_lecture;
use crate::Session;
use assembly_project::ItemId;
use assembly_time::Tick;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Read,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

type Result<T> = std::result::Result<T, String>;

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn json_bytes(value: &Value) -> Result<Vec<u8>> {
    serde_json::to_vec_pretty(value).map_err(|e| e.to_string())
}
fn stored(path: &Path, bytes: &[u8]) -> Result<Value> {
    fs::write(path, bytes).map_err(|e| format!("Could not save experiment evidence: {e}"))?;
    Ok(json!({"path":path.to_string_lossy(),"sha256":digest(bytes)}))
}

/// Prepare, render and save a real result from exactly one reviewed source scene.
/// The supplied session belongs to the worker's captured snapshot.
pub fn prepare(
    session: &mut Session,
    binding: &Value,
    reviewed: &Value,
    settings: &Value,
    scene_id: &str,
    role: Option<&str>,
    output_dir: &Path,
    cancel: &AtomicBool,
) -> Result<Value> {
    if !output_dir.is_absolute() || output_dir.exists() {
        return Err("Experiment requires a fresh absolute output directory".into());
    }
    if cancel.load(Ordering::Acquire) {
        return Err("Lecture experiment cancelled".into());
    }
    let proposal = graph_lecture::plan_experiment(session, binding, reviewed, settings, scene_id, role, cancel)?;
    let windows = proposal["windows"][scene_id].as_array().filter(|v| !v.is_empty()).ok_or("Selected scene has no retained source window")?;
    let first = windows.first().ok_or("Selected scene has no retained source window")?;
    let start = first["start"].as_f64().filter(|v| v.is_finite()).ok_or("Invalid mapped start")?;
    let end = first["end"].as_f64().filter(|v| v.is_finite() && *v > start).ok_or("Invalid mapped end")?;
    let sequence = binding["sequence"].as_u64().map(ItemId).ok_or("Missing bound sequence")?;
    let commands = proposal["commands"].as_array().ok_or("Missing fixed scene commands")?;
    let mut candidate = crate::podcast_assistant::snapshot(session);
    graph_lecture::execute_fixed(&mut candidate, commands, sequence, cancel)?;
    if cancel.load(Ordering::Acquire) {
        return Err("Lecture experiment cancelled".into());
    }
    let rate = candidate.project.sequence(sequence).ok_or("Bound native sequence is missing")?.settings.frame_rate;
    // Sample inside the retained window so an authored entrance can become visible.
    // Snap using the target sequence's own frame rate, never a presumed 30 fps.
    let interior = Tick::from_seconds_f64(start + ((end - start) / 2.0).min(1.0));
    let snapped = rate.snap(interior);
    let time = if snapped < Tick::from_seconds_f64(start) || snapped >= Tick::from_seconds_f64(end) { Tick::from_seconds_f64(start) } else { snapped };
    let rendered = candidate.execute("podcast.assistant.render", json!({"time":time.0,"width":960,"height":540})).map_err(|e| e.to_string())?;
    let frame = rendered["frames"].as_array().and_then(|frames| frames.first()).ok_or("Native render returned no frame")?;
    if frame["mimeType"] != "image/png" {
        return Err("Native render did not return PNG".into());
    }
    let encoded = frame["data"].as_str().filter(|s| s.len() <= 16 * 1024 * 1024).ok_or("Native preview exceeds byte bounds")?;
    let png = assembly_project::gtemplate::base64_decode(encoded)
        .filter(|bytes| !bytes.is_empty() && bytes.len() <= 12 * 1024 * 1024)
        .ok_or("Native preview encoding is invalid or oversized")?;
    let width = frame["width"].as_u64().filter(|v| *v > 0 && *v <= 960).ok_or("Invalid preview width")?;
    let height = frame["height"].as_u64().filter(|v| *v > 0 && *v <= 540).ok_or("Invalid preview height")?;
    let files = proposal["file_bindings"].as_object().filter(|files| files.len() <= 256).ok_or("Experiment input provenance missing")?;
    for (path, expected) in files {
        let actual = super::graph_content::hash_file(Path::new(path), cancel)?;
        if expected.as_str() != Some(actual.as_str()) {
            return Err("Experiment source or media changed during rendering; refresh the inputs".into());
        }
    }
    let artifact_path = proposal["artifact_path"].as_str().ok_or("Reviewed source bundle path missing")?;
    let mut bundle = Vec::new();
    fs::File::open(artifact_path).map_err(|e| e.to_string())?.take(4 * 1024 * 1024 + 1).read_to_end(&mut bundle).map_err(|e| e.to_string())?;
    if bundle.len() > 4 * 1024 * 1024 || proposal["artifact_sha256"].as_str() != Some(digest(&bundle).as_str()) {
        return Err("Reviewed source bundle changed before evidence was saved".into());
    }
    let source = proposal["attempt_source_scene"].clone();
    let transformed = proposal["attempt_transformed_scene"].clone();
    if source.is_null() || transformed.is_null() {
        return Err("Selected scene evidence missing".into());
    }
    let source_bytes = json_bytes(&source)?;
    let transformed_bytes = json_bytes(&transformed)?;
    let commands_digest = digest(&json_bytes(&proposal["commands"])?);
    if cancel.load(Ordering::Acquire) {
        return Err("Lecture experiment cancelled".into());
    }
    fs::create_dir(output_dir).map_err(|e| format!("Could not create experiment output: {e}"))?;
    let source_bundle = stored(&output_dir.join("source-bundle.json"), &bundle)?;
    let source_scene = stored(&output_dir.join("source-scene.json"), &source_bytes)?;
    let transformed_scene = stored(&output_dir.join("transformed-scene.json"), &transformed_bytes)?;
    let mut preview = stored(&output_dir.join("preview.png"), &png)?;
    preview["width"] = json!(width);
    preview["height"] = json!(height);
    preview["time_ticks"] = json!(time.0);
    let manifest = json!({
        "contract":"lecture-scene-experiment/1",
        "scene_id":scene_id,
        "role":role,
        "input":{
            "artifact_path":artifact_path,
            "artifact_sha256":proposal["artifact_sha256"],
            "scene_sha256":source_scene["sha256"],
            "file_bindings":proposal["file_bindings"],
            "binding":binding,
        },
        "settings":proposal["construction_settings"],
        "source_bundle":source_bundle,
        "source_scene":source_scene,
        "transformed_scene":transformed_scene,
        "source_windows":windows,
        "construction":{"mapping_sha256":proposal["mapping_sha256"],"commands_sha256":commands_digest},
        "preview":preview,
        "applied":false,
    });
    stored(&output_dir.join("manifest.json"), &json_bytes(&manifest)?)?;
    Ok(manifest)
}
