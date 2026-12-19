//! Supplied data and explicit human checkpoints. Never invents or executes authored code.
use crate::Session;
use assembly_time::Tick;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};
pub type Result<T> = std::result::Result<T, String>;
const MAX_JSON: u64 = 4 * 1024 * 1024;
fn cancel(flag: &AtomicBool) -> Result<()> {
    if flag.load(Ordering::Relaxed) { Err("Artifact inspection cancelled".into()) } else { Ok(()) }
}
fn fields(value: &Value, allowed: &[&str]) -> Result<()> {
    let value = value.as_object().ok_or("Expected data object")?;
    if value.keys().any(|key| !allowed.contains(&key.as_str())) {
        return Err("Unsupported supplied artifact field".into());
    }
    Ok(())
}
fn text(value: &Value, max: usize) -> Result<&str> {
    value.as_str().filter(|text| !text.trim().is_empty() && text.len() <= max).ok_or_else(|| "Missing or oversized artifact text".into())
}
fn id(value: &Value) -> Result<&str> {
    let value = text(value, 128)?;
    if !value.bytes().all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)) {
        return Err("Invalid artifact identity".into());
    }
    Ok(value)
}
fn digest(value: &Value) -> Result<&str> {
    value.as_str().filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())).ok_or_else(|| "Expected SHA-256 digest".into())
}
fn number(value: &Value, min: f64, max: f64) -> Result<f64> {
    value.as_f64().filter(|x| x.is_finite() && *x >= min && *x <= max).ok_or_else(|| "Artifact number outside supported range".into())
}
fn range(value: &Value, start: &str, end: &str, max: f64) -> Result<(f64, f64)> {
    let a = number(&value[start], 0.0, max)?;
    let b = number(&value[end], 0.0, max)?;
    if b <= a {
        return Err("Artifact range must have positive duration".into());
    }
    Ok((a, b))
}
fn list(value: &Value, min: usize, max: usize) -> Result<&Vec<Value>> {
    value.as_array().filter(|v| v.len() >= min && v.len() <= max).ok_or_else(|| "Artifact list size outside supported bounds".into())
}
fn read(path: &Path, limit: u64) -> Result<Value> {
    if !path.is_absolute() || !path.is_file() {
        return Err("Choose an existing absolute artifact path".into());
    }
    let mut bytes = Vec::new();
    fs::File::open(path).map_err(|e| e.to_string())?.take(limit + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > limit {
        return Err("Supplied artifact exceeds file limit".into());
    }
    serde_json::from_slice(&bytes).map_err(|e| e.to_string())
}
fn no_code(value: &Value) -> Result<()> {
    let mut queue = vec![(value, 0)];
    while let Some((value, depth)) = queue.pop() {
        if depth > 32 {
            return Err("Artifact nesting exceeds limit".into());
        }
        match value {
            Value::Object(fields) => {
                for (key, value) in fields {
                    if matches!(key.as_str(), "commands" | "code" | "shell" | "script" | "eval") {
                        return Err("Supplied artifacts cannot contain executable instructions".into());
                    }
                    queue.push((value, depth + 1));
                }
            }
            Value::Array(values) => queue.extend(values.iter().map(|value| (value, depth + 1))),
            _ => {}
        }
    }
    Ok(())
}
fn bind(path: &str, expected: &Value, files: &mut BTreeMap<String, String>, flag: &AtomicBool) -> Result<String> {
    cancel(flag)?;
    let path = Path::new(path);
    if !path.is_absolute() {
        return Err("Artifact file bindings must be absolute".into());
    }
    let actual = super::graph_content::hash_file(path, flag)?;
    if digest(expected)? != actual {
        return Err("Referenced artifact bytes changed".into());
    }
    let canonical = fs::canonicalize(path).map_err(|e| e.to_string())?.to_string_lossy().into_owned();
    if files.len() >= 256 && !files.contains_key(&canonical) {
        return Err("Too many referenced artifact files".into());
    }
    files.insert(canonical.clone(), actual);
    Ok(canonical)
}
fn check_files(artifact: &Value, flag: &AtomicBool) -> Result<()> {
    cancel(flag)?;
    let files = artifact["file_bindings"].as_object().filter(|f| !f.is_empty() && f.len() <= 256).ok_or("Artifact provenance missing")?;
    for (path, expected) in files {
        if super::graph_content::hash_file(Path::new(path), flag)? != digest(expected)? {
            return Err("Supplied artifact or dependency bytes changed".into());
        }
    }
    if super::graph_content::hash_file(Path::new(text(&artifact["path"], 4096)?), flag)? != digest(&artifact["sha256"])? {
        return Err("Supplied artifact changed".into());
    }
    if read(Path::new(text(&artifact["path"], 4096)?), MAX_JSON)? != artifact["payload"] {
        return Err("Artifact payload differs from the actual supplied file".into());
    }
    Ok(())
}
pub fn load(_session: &Session, path: &Path, contract: &str, dependencies: &BTreeMap<String, Value>, flag: &AtomicBool) -> Result<Value> {
    cancel(flag)?;
    let sha = super::graph_content::hash_file(path, flag)?;
    let payload = read(path, MAX_JSON)?;
    no_code(&payload)?;
    if payload["version"] != 1 {
        return Err("Supplied artifact version must be 1".into());
    }
    let canonical = fs::canonicalize(path).map_err(|e| e.to_string())?;
    let mut files = BTreeMap::from([(canonical.to_string_lossy().into_owned(), sha.clone())]);
    let expected_dependencies: &[&str] = match contract {
        "scene-bundle" => &[],
        _ => return Err("Unsupported supplied artifact contract".into()),
    };
    if dependencies.keys().any(|name| !expected_dependencies.contains(&name.as_str())) {
        return Err("Unexpected artifact dependency port".into());
    }
    match contract {
        "scene-bundle" => {
            fields(&payload, &["version", "clock", "scenes"])?;
            if !matches!(payload["clock"].as_str(), Some("timeline" | "source")) {
                return Err("Scene bundle must declare timeline or source clock".into());
            }
            let mut ids = BTreeSet::new();
            for spec in list(&payload["scenes"], 1, 64)? {
                fields(spec, &["id", "source_id", "start", "end", "title", "scene", "item", "expected_revision", "expected_scene_sha256", "role"])?;
                if !ids.insert(id(&spec["id"])?) {
                    return Err("Duplicate scene ID".into());
                }
                if spec.get("role").is_some() && !matches!(spec["role"].as_str(), Some("editorial" | "lecture-band" | "chapter-card")) {
                    return Err("Invalid lecture scene role".into());
                }
                range(spec, "start", "end", 43200.0)?;
                if payload["clock"] == "source" {
                    id(&spec["source_id"])?;
                }
                if spec.get("title").is_some() {
                    text(&spec["title"], 240)?;
                }
                let target_fields = ["item", "expected_revision", "expected_scene_sha256"].iter().filter(|key| spec.get(**key).is_some()).count();
                if target_fields != 0 && target_fields != 3 {
                    return Err("Scene refinement requires item, revision and expected scene digest together".into());
                }
                if target_fields == 3 {
                    if !spec["item"].is_u64() || !spec["expected_revision"].is_u64() {
                        return Err("Invalid native refinement target".into());
                    }
                    digest(&spec["expected_scene_sha256"])?;
                }
                if !spec["scene"].is_object() {
                    return Err("Supplied scene data required".into());
                }
                for layer in list(&spec["scene"]["layers"], 1, 256)? {
                    if layer["kind"] == "image" {
                        let asset = text(&layer["asset"], 4096)?;
                        let hash = super::graph_content::hash_file(Path::new(asset), flag)?;
                        bind(asset, &json!(hash), &mut files, flag)?;
                    }
                }
            }
        }
        _ => return Err("Unsupported artifact contract".into()),
    }
    if super::graph_content::hash_file(path, flag)? != sha {
        return Err("Artifact changed while validating".into());
    }
    let dependencies = dependencies
        .iter()
        .map(|(name, value)| (name.clone(), json!({"contract":value["contract"],"path":value["path"],"sha256":value["sha256"]})))
        .collect::<BTreeMap<_, _>>();
    Ok(json!({"contract":contract,"path":canonical,"sha256":sha,"payload":payload,"dependency_bindings":dependencies,"file_bindings":files}))
}
pub fn review(artifact: &Value, decision: &Value, flag: &AtomicBool) -> Result<Value> {
    fields(decision, &["approved", "artifact_sha256", "notes"])?;
    if decision["approved"] != true || decision["artifact_sha256"] != artifact["sha256"] {
        return Err("Approve the exact supplied artifact digest explicitly".into());
    }
    if decision.get("notes").is_some() {
        text(&decision["notes"], 4000)?;
    }
    check_files(artifact, flag)?;
    let mut reviewed = artifact.clone();
    reviewed["approved"] = json!(true);
    reviewed["artifact_sha256"] = artifact["sha256"].clone();
    reviewed["notes"] = decision.get("notes").cloned().unwrap_or(json!(""));
    Ok(reviewed)
}

/// Constructs fixed scene requests and asks the actual native preview validator.
/// Source-clock placement belongs to the lecture mapping adapter, never guessed here.
pub fn scene_proposal(session: &mut Session, reviewed: &Value, binding: &Value, flag: &AtomicBool) -> Result<Value> {
    cancel(flag)?;
    if reviewed["approved"] != true || reviewed["contract"] != "scene-bundle" || reviewed["artifact_sha256"] != reviewed["sha256"] {
        return Err("Review the supplied scene bundle first".into());
    }
    check_files(reviewed, flag)?;
    if binding["project_path"].as_str() != session.path.as_deref()
        || binding["sequence"].as_u64() != session.state.active_sequence.map(|id| id.0)
        || binding["project_revision"].as_u64() != Some(session.revision)
    {
        return Err("Native scene target binding changed".into());
    }
    let payload = &reviewed["payload"];
    if payload["clock"] != "timeline" {
        return Err("Source-clock scenes require the explicit lecture source-window mapping adapter".into());
    }
    let context = session.execute("podcast.assistant.context", json!({})).map_err(|e| e.to_string())?;
    let mut commands = Vec::new();
    for spec in list(&payload["scenes"], 1, 64)? {
        let (a, b) = range(spec, "start", "end", 43200.0)?;
        let scene = &spec["scene"];
        let fps = number(&scene["fps"], 1.0, 120.0)?;
        let duration = number(&scene["duration"], 0.01, 43200.0)?;
        if (duration - (b - a)).abs() > 1.0 / fps {
            return Err("Scene duration must match the explicit timeline interval".into());
        }
        let mut params = json!({"scene":scene,"name":spec.get("title").cloned().unwrap_or(spec["id"].clone()),"time":Tick::from_seconds_f64(a).0});
        if let Some(item) = spec.get("item") {
            let inspected = session.execute("podcast.graphic.inspect", json!({"item":item})).map_err(|e| e.to_string())?;
            if inspected["generation"]["revision"] != spec["expected_revision"] {
                return Err("Native graphic revision changed".into());
            }
            use sha2::Digest;
            let hash = format!("{:x}", sha2::Sha256::digest(serde_json::to_vec(&inspected["generation"]["recipe"]).map_err(|e| e.to_string())?));
            if hash != digest(&spec["expected_scene_sha256"])? {
                return Err("Native graphic recipe changed".into());
            }
            params["item"] = item.clone();
            params["expectedRevision"] = spec["expected_revision"].clone();
        }
        commands.push(json!({"id":"podcast.graphic.importScene","params":params}));
    }
    let request = json!({"revision":context["revision"],"sequence":context["sequence"],"state":context["state"],"commands":commands});
    let preview = crate::podcast_assistant::preview_batch(session, &request).map_err(|e| e.to_string())?;
    check_files(reviewed, flag)?;
    Ok(
        json!({"kind":"import-scenes","binding":binding,"artifact_sha256":reviewed["sha256"],"artifact_path":reviewed["path"],"file_bindings":reviewed["file_bindings"],"request":request,"preview":preview}),
    )
}

/// Fixed import on the host worker's isolated candidate. Never call on the live session.
/// The owner/runtime still controls fresh authorization, durable intent and one live Undo.
pub fn apply_scene_candidate(candidate: &mut Session, proposal: &Value, flag: &AtomicBool) -> Result<Value> {
    cancel(flag)?;
    if proposal["kind"] != "import-scenes" {
        return Err("Expected fixed scene import proposal".into());
    }
    let path = Path::new(text(&proposal["artifact_path"], 4096)?);
    let artifact = json!({"contract":"scene-bundle","approved":true,"artifact_sha256":proposal["artifact_sha256"],"sha256":proposal["artifact_sha256"],"path":path,"payload":read(path,MAX_JSON)?,"file_bindings":proposal["file_bindings"]});
    // Caller must supply a freshly runtime-authorized captured snapshot. A reopened
    // session has a new T3 identity/revision even when its exact project hash matches.
    let mut target = proposal["binding"].clone();
    if target["project_path"].as_str() != candidate.path.as_deref() || target["sequence"].as_u64() != candidate.state.active_sequence.map(|id| id.0) {
        return Err("Scene candidate belongs to another project or sequence".into());
    }
    target["project_revision"] = json!(candidate.revision);
    let fresh = scene_proposal(candidate, &artifact, &target, flag)?;
    if fresh["request"]["commands"] != proposal["request"]["commands"] || fresh["request"]["sequence"] != proposal["request"]["sequence"] {
        return Err("Scene commands differ from the reviewed supplied artifact or target sequence".into());
    }
    cancel(flag)?;
    let applied = crate::podcast_assistant::apply_batch(candidate, &fresh["request"]).map_err(|e| e.to_string())?;
    cancel(flag)?;
    Ok(json!({"sequence":candidate.state.active_sequence.map(|id|id.0),"operation":"import-scenes","results":applied,"preview":fresh["preview"]}))
}
