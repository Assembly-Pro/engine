//! Fixed Node map preparation on a host worker. No live project publication occurs.
use super::{graph_artifacts, graph_content, maps};
use crate::Session;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
pub type Result<T> = std::result::Result<T, String>;
const MAX_INPUT: u64 = 1024 * 1024;
const MAX_RESULT: u64 = 4 * 1024 * 1024;
const MAX_LOG: u64 = 2 * 1024 * 1024;
fn cancelled(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Acquire) { Err("Map preparation cancelled".into()) } else { Ok(()) }
}
fn bounded(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let meta = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.len() > limit {
        return Err("Map input/result is not a bounded regular file".into());
    }
    let mut bytes = vec![];
    fs::File::open(path).map_err(|e| e.to_string())?.take(limit + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > limit {
        return Err("Map input/result exceeds its limit".into());
    }
    Ok(bytes)
}
fn text<'a>(settings: &'a Value, key: &str, max: usize) -> Result<&'a str> {
    settings[key].as_str().filter(|s| !s.trim().is_empty() && s.len() <= max).ok_or_else(|| format!("Map {key} is required and must fit {max} bytes"))
}
fn settings(value: &Value) -> Result<()> {
    let object = value.as_object().ok_or("Map settings must be an object")?;
    if object.keys().any(|key| !["mode", "objective", "label", "fps", "plan_path"].contains(&key.as_str())) {
        return Err("Unsupported map setting".into());
    }
    if !matches!(value["mode"].as_str(), Some("sample" | "live")) {
        return Err("Choose map mode explicitly: sample or live".into());
    }
    text(value, "objective", 4000)?;
    text(value, "label", 240)?;
    if !value["fps"].as_f64().is_some_and(|fps| fps.is_finite() && (1.0..=120.0).contains(&fps)) {
        return Err("Map fps must be between 1 and 120".into());
    }
    if value["mode"] == "live" && value.get("plan_path").is_none() {
        return Err("Live maps need an explicitly supplied map plan path".into());
    }
    Ok(())
}
fn check_binding<'a>(s: &'a Session, binding: &Value) -> Result<&'a str> {
    let path = s.path.as_deref().filter(|p| Path::new(p).is_absolute()).ok_or("Save the native map target first")?;
    if binding["project_path"].as_str() != Some(path)
        || binding["sequence"].as_u64() != s.state.active_sequence.map(|id| id.0)
        || !binding["sequence"].is_u64()
        || binding["project_revision"].as_u64() != Some(s.revision)
    {
        return Err("Open the exact bound map target sequence and native revision".into());
    }
    Ok(path)
}
fn script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../scripts/graph-map-worker.mjs")
}
fn run_node(root: &Path, cancel: &AtomicBool) -> Result<Value> {
    if crate::PUBLIC_BUILD {
        return Err("Fixed map worker is unavailable in this build".into());
    }
    let script = fs::canonicalize(script()).map_err(|e| format!("Fixed map worker is unavailable: {e}"))?;
    let stdout = root.join("map-worker.log");
    let stderr = root.join("map-worker-errors.log");
    let out = fs::OpenOptions::new().write(true).create_new(true).open(&stdout).map_err(|e| e.to_string())?;
    let err = fs::OpenOptions::new().write(true).create_new(true).open(&stderr).map_err(|e| e.to_string())?;
    let node = std::env::var_os("APPA_NODE").unwrap_or_else(|| "node".into());
    let mut child = Command::new(node)
        .arg(script)
        .arg(root)
        .stdin(Stdio::null())
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err))
        .spawn()
        .map_err(|e| format!("Cannot start the configured Node map worker: {e}"))?;
    let began = Instant::now();
    let result = root.join("map-result.json");
    let exit = loop {
        let failure = if cancel.load(Ordering::Acquire) {
            Some("Map preparation cancelled")
        } else if began.elapsed() > Duration::from_secs(120) {
            Some("Map preparation exceeded 120 seconds")
        } else if [&stdout, &stderr].iter().any(|p| fs::metadata(p).map(|m| m.len() > MAX_LOG).unwrap_or(true))
            || fs::metadata(&result).is_ok_and(|m| m.len() > MAX_RESULT)
        {
            Some("Map worker output exceeded its limit")
        } else {
            None
        };
        if let Some(message) = failure {
            let _ = child.kill();
            let _ = child.wait();
            return Err(message.into());
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e.to_string());
            }
        }
    };
    cancelled(cancel)?;
    if !result.is_file() {
        return Err("Node map worker exited without a result; inspect map-worker-errors.log".into());
    }
    let envelope: Value = serde_json::from_slice(&bounded(&result, MAX_RESULT)?).map_err(|e| e.to_string())?;
    if !exit.success() || envelope["status"] != "prepared" {
        let reason = envelope["error"]["message"].as_str().unwrap_or("Map worker failed; inspect its bounded log files");
        return Err(format!("Map preparation failed: {reason}"));
    }
    Ok(envelope)
}
/// Run only on the graph host's worker using a captured, isolated Session.
/// The returned proposal is machine-prepared; runtime review.native remains mandatory.
pub fn prepare(session: &mut Session, binding: &Value, options: &Value, output_dir: &Path, cancel: &AtomicBool) -> Result<Value> {
    cancelled(cancel)?;
    settings(options)?;
    let project = check_binding(session, binding)?.to_owned();
    let parent = PathBuf::from(format!("{project}.fcgraph-jobs"));
    if !output_dir.is_absolute()
        || output_dir.parent() != Some(parent.as_path())
        || output_dir.exists()
        || output_dir.file_name().is_none()
        || output_dir.components().any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err("Map preparation requires a fresh owned folder directly under this project's .fcgraph-jobs".into());
    }
    let mut input = json!({"mode":options["mode"],"objective":options["objective"],"label":options["label"],"fps":options["fps"]});
    let mut plan_binding = None;
    if options.get("plan_path").is_some() {
        let path = Path::new(text(options, "plan_path", 4096)?);
        if !path.is_absolute() {
            return Err("Map plan path must be absolute".into());
        }
        let bytes = bounded(path, MAX_INPUT)?;
        let plan: Value = serde_json::from_slice(&bytes).map_err(|e| format!("Invalid map plan JSON: {e}"))?;
        if !plan.is_object() {
            return Err("Map plan must be an object".into());
        }
        let hash = format!("{:x}", Sha256::digest(&bytes));
        let canonical = fs::canonicalize(path).map_err(|e| e.to_string())?;
        plan_binding = Some((canonical, hash));
        input["map"] = plan;
    }
    let input_bytes = serde_json::to_vec(&input).map_err(|e| e.to_string())?;
    if input_bytes.len() as u64 > MAX_INPUT {
        return Err("Map workflow input exceeds 1 MiB".into());
    }
    fs::create_dir_all(&parent).map_err(|e| e.to_string())?;
    if fs::symlink_metadata(&parent).map_err(|e| e.to_string())?.file_type().is_symlink() {
        return Err("Map job parent must not be a symbolic link".into());
    }
    fs::create_dir(output_dir).map_err(|e| format!("Cannot create fresh map attempt folder: {e}"))?;
    let root = fs::canonicalize(output_dir).map_err(|e| e.to_string())?;
    fs::write(root.join("map-input.json"), input_bytes).map_err(|e| e.to_string())?;
    let envelope = run_node(&root, cancel)?;
    cancelled(cancel)?;
    if envelope["mode"] != options["mode"] {
        return Err("Map worker changed the explicitly selected preparation mode".into());
    }
    let prepared = maps::prepare_map(&envelope)?;
    let raster = fs::canonicalize(&prepared.raster_path).map_err(|e| e.to_string())?;
    if !raster.starts_with(&root) {
        return Err("Prepared map raster escaped its owned job folder".into());
    }
    let duration = prepared.scene["duration"].as_f64().ok_or("Prepared map duration missing")?;
    let bundle =
        json!({"version":1,"clock":"timeline","scenes":[{"id":"prepared-map","start":0,"end":duration,"title":options["label"],"scene":prepared.scene}]});
    let bundle_path = root.join("scene-bundle.json");
    fs::write(&bundle_path, serde_json::to_vec(&bundle).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let artifact = graph_artifacts::load(session, &bundle_path, "scene-bundle", &BTreeMap::new(), cancel)?;
    // This helper's `review` checks immutable bytes for scene_proposal. It is
    // mechanical validation, not a claim that a person approved the generated map.
    let checked = graph_artifacts::review(
        &artifact,
        &json!({"approved":true,"artifact_sha256":artifact["sha256"],"notes":"Machine-prepared validation only; explicit native human review is still required"}),
        cancel,
    )?;
    let mut proposal = graph_artifacts::scene_proposal(session, &checked, binding, cancel)?;
    if let Some((path, hash)) = plan_binding {
        if graph_content::hash_file(&path, cancel)? != hash {
            return Err("Map plan changed during preparation".into());
        }
        proposal["file_bindings"][path.to_string_lossy().as_ref()] = json!(hash);
    }
    proposal["machine_prepared"] = json!(true);
    proposal["review_required"] = json!(true);
    proposal["summary"] = if options["mode"] == "sample" {
        json!("Synthetic offline sample map prepared for review; this is not live geographic verification")
    } else {
        json!("Live map ingredients prepared for review; provider attribution and usage rights remain unverified")
    };
    proposal["map_preparation"] = json!({"mode":options["mode"],"objective":options["objective"],"warnings":envelope["warnings"],"scene_sha256":envelope["sceneSha256"],"raster_sha256":prepared.raster_sha256,"output_dir":root,"approval":"pending_human_review"});
    cancelled(cancel)?;
    Ok(proposal)
}
