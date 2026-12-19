//! Actual deliverables and an explicitly confirmed handoff to native export jobs.
//! Request receipts live only in this native session. Reopening a project invalidates
//! its context; this is not a durable export queue or another workflow runner.
use super::{
    execution::Status,
    graph_definition::{Fault, Result},
    graph_runtime::Snapshot,
};
use crate::Session;
use assembly_project::ItemId;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Component, Path, PathBuf},
    sync::{PoisonError, atomic::AtomicBool},
};

const MAX_SELECTIONS: usize = 64;
const MAX_REQUESTS: usize = 256;

#[derive(Default)]
pub struct ExportRequests {
    epoch: u64,
    project_path: Option<String>,
    receipts: BTreeMap<String, Receipt>,
    /// Pending/active native jobs retain their destination even if the project is reopened.
    destinations: BTreeMap<PathBuf, Option<u64>>,
}
struct Receipt {
    selection: Value,
    response: Value,
}

fn error(code: &str, field: &str, message: impl Into<String>) -> Fault {
    Fault { code: code.into(), field: field.into(), message: message.into() }
}
fn text<'a>(value: &'a Value, field: &str, max: usize) -> Result<&'a str> {
    value
        .as_str()
        .filter(|v| !v.trim().is_empty() && v.len() <= max)
        .ok_or_else(|| error("invalid_request", field, "Choose an explicit, nonempty value within the size limit"))
}

/// Read-only: names are the native sequence names, never inferred output suggestions.
pub fn deliverables(session: &Session, snapshot: Option<&Snapshot>) -> Result<Value> {
    if snapshot.is_some_and(|s| Some(s.project_path.as_str()) != session.path.as_deref()) {
        return Err(error("stale_project", "run_id", "This run belongs to another project"));
    }
    let sequences: Vec<_> = session
        .project
        .items
        .values()
        .filter_map(|item| {
            let sequence = session.project.sequence(item.id)?;
            (sequence.duration().0 > 0).then(|| {
                json!({
                    "id":format!("sequence:{}",item.id.0),"kind":"sequence","label":item.name,
                    "sequence":item.id.0,"duration_ticks":sequence.duration().0,"can_export":true
                })
            })
        })
        .collect();
    let mut artifacts = Vec::new();
    if let Some(snapshot) = snapshot {
        for (step, state) in &snapshot.run.states {
            if state.status != Status::Succeeded {
                continue;
            }
            for (port, artifact) in &state.results {
                if artifact.verify().is_err() {
                    continue;
                }
                let payload = &artifact.payload;
                let (kind, bytes) = if artifact.kind == "export-artifact" && payload["verified"] == true {
                    ("media", payload["byte_length"].as_u64())
                } else if payload["operation"] == "still-save" {
                    ("still", payload["bytes"].as_u64())
                } else {
                    continue;
                };
                let Some(path) = payload["path"].as_str().map(Path::new).filter(|p| p.is_absolute()) else {
                    continue;
                };
                let Ok(metadata) = std::fs::metadata(path) else {
                    continue;
                };
                if !metadata.is_file() || metadata.len() == 0 || bytes != Some(metadata.len()) {
                    continue;
                }
                let Some(expected) = payload["sha256"].as_str().filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit())) else {
                    continue;
                };
                if !super::graph_content::hash_file(path, &AtomicBool::new(false)).is_ok_and(|actual| actual == expected) {
                    continue;
                }
                artifacts.push(json!({
                    "id":format!("artifact:{}:{step}:{port}",snapshot.run_id),"kind":kind,
                    "label":path.file_name().and_then(|n|n.to_str()).unwrap_or("Saved output"),
                    "path":path,"bytes":metadata.len(),"can_export":false,"availability":"already_saved"
                }));
            }
        }
    }
    let presets: Vec<_> = session
        .export_presets
        .all()
        .iter()
        .map(|p| {
            json!({
                "name":p.name,"description":p.description,"extension":p.settings.extension(),
                "available":single_file(&p.settings) && assembly_export::available(p.settings.format)
            })
        })
        .collect();
    Ok(json!({"ok":true,"session_id":session.assistant_session_id,"project_path":session.path,"project_revision":session.revision,
        "project_epoch":session.assistant_project_epoch,"deliverables":sequences,"artifacts":artifacts,"export_presets":presets}))
}

fn single_file(settings: &assembly_export::ExportSettings) -> bool {
    !settings.is_image_sequence() && settings.format != assembly_export::Format::MxfOpAtom && settings.caption_sidecar.is_none()
}

fn destination_reserved(session: &Session, path: &Path) -> bool {
    match session.assistant_exports.destinations.get(path) {
        None => false,
        Some(None) => true,
        Some(Some(id)) => session.jobs.iter().find(|job| job.id == *id).is_none_or(|job| job.result.lock().unwrap_or_else(PoisonError::into_inner).is_none()),
    }
}

struct Selected {
    id: String,
    params: Value,
}
fn selection(session: &Session, request: &Value) -> Result<Vec<Selected>> {
    let rows = request["selections"]
        .as_array()
        .filter(|r| !r.is_empty() && r.len() <= MAX_SELECTIONS)
        .ok_or_else(|| error("invalid_selection", "selections", "Select 1 to 64 existing sequences"))?;
    let mut ids = BTreeSet::new();
    let mut paths = BTreeSet::new();
    let mut selected = Vec::new();
    for row in rows {
        if !row.as_object().is_some_and(|r| r.keys().all(|k| ["deliverable_id", "preset", "path"].contains(&k.as_str()))) {
            return Err(error("invalid_selection", "selections", "Choose a deliverable, a preset and an output file; other settings are unsupported"));
        }
        let id = text(&row["deliverable_id"], "deliverable_id", 128)?;
        let sequence = id
            .strip_prefix("sequence:")
            .and_then(|v| v.parse::<u64>().ok())
            .map(ItemId)
            .filter(|id| session.project.sequence(*id).is_some_and(|s| s.duration().0 > 0))
            .ok_or_else(|| error("missing_deliverable", "deliverable_id", "Choose an existing, nonempty native sequence; saved files are already exported"))?;
        if id != format!("sequence:{}", sequence.0) || !ids.insert(sequence) {
            return Err(error("invalid_selection", "deliverable_id", "Choose each sequence once"));
        }
        let preset = text(&row["preset"], "preset", 256)?;
        let params = json!({"sequence":sequence.0,"preset":preset});
        let (preset, settings) = crate::export_tools::settings_from_params(session, &params, "workflow.graph.export_selected")
            .map_err(|e| error("invalid_preset", "preset", e.to_string()))?;
        if !single_file(&settings) || !assembly_export::available(settings.format) {
            return Err(error("unavailable_preset", "preset", "Choose an available single-file native preset without caption sidecars"));
        }
        let raw = text(&row["path"], "path", 4096)?;
        let path = Path::new(raw);
        if !path.is_absolute()
            || path.components().any(|c| matches!(c, Component::ParentDir))
            || path.file_name().is_none()
            || path.extension().and_then(|v| v.to_str()).is_none_or(|ext| !ext.eq_ignore_ascii_case(settings.extension()))
        {
            return Err(error("invalid_destination", "path", format!("Choose an absolute new output file ending in .{}", settings.extension())));
        }
        let parent = path.parent().filter(|p| p.is_dir()).ok_or_else(|| error("invalid_destination", "path", "Choose an existing output folder"))?;
        let canonical_parent = std::fs::canonicalize(parent).map_err(|e| error("invalid_destination", "path", e.to_string()))?;
        let file = path.file_name().ok_or_else(|| error("invalid_destination", "path", "Choose an output filename"))?;
        let destination = canonical_parent.join(file);
        match std::fs::symlink_metadata(&destination) {
            Ok(_) => return Err(error("destination_exists", "path", "Output already exists; choose a new filename")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(error("invalid_destination", "path", e.to_string())),
        }
        if !paths.insert(destination.clone())
            || destination_reserved(session, &destination)
            || session.export_queue.items.iter().any(|q| q.settings.path == destination.to_string_lossy())
        {
            return Err(error("destination_conflict", "path", "Choose a distinct output file not reserved by another export"));
        }
        let destination = destination.to_str().ok_or_else(|| error("invalid_destination", "path", "Choose an output folder with a UTF-8 path"))?;
        let preset = preset.ok_or_else(|| error("invalid_preset", "preset", "Choose an existing native preset"))?;
        // Whole sequence is explicit, overriding any range saved inside a user preset.
        selected.push(Selected {
            id: id.into(),
            params: json!({"sequence":sequence.0,"preset":preset.name,
            "path":destination,"range":"entire","wait":false}),
        });
    }
    Ok(selected)
}

pub fn execute(session: &mut Session, request: &Value, snapshot: Option<&Snapshot>, op: &str) -> Result<Value> {
    match op {
        "deliverables" => deliverables(session, snapshot),
        "export_selected" => export_with(session, request, &mut |s, p| s.execute("file.exportMedia", p.clone()).map_err(|e| e.to_string())),
        _ => Err(error("unsupported_operation", "op", op)),
    }
}

/// Inject only the dispatch boundary in tests: validation/selection/idempotency are production code.
fn export_with(session: &mut Session, request: &Value, dispatch: &mut impl FnMut(&mut Session, &Value) -> std::result::Result<Value, String>) -> Result<Value> {
    if request["cancelled"] == true || request["confirmed"] != true {
        return Ok(json!({"ok":true,"started":false,"cancelled":request["cancelled"] == true,"jobs":[],"errors":[]}));
    }
    if request["expected_session_id"].as_str() != Some(session.assistant_session_id.as_str())
        || request["expected_project_path"].as_str() != session.path.as_deref()
        || session.path.is_none()
        || request["expected_project_epoch"].as_u64() != Some(session.assistant_project_epoch)
    {
        return Err(error("stale_project", "expected_project_path", "Refresh deliverables for the current saved project before confirming export"));
    }
    let id = text(&request["request_id"], "request_id", 128)?.to_owned();
    let jobs = &session.jobs;
    session.assistant_exports.destinations.retain(|_, job| {
        job.is_none_or(|id| jobs.iter().find(|job| job.id == id).is_none_or(|job| job.result.lock().unwrap_or_else(PoisonError::into_inner).is_none()))
    });
    if session.assistant_exports.epoch != session.assistant_project_epoch || session.assistant_exports.project_path != session.path {
        let destinations = std::mem::take(&mut session.assistant_exports.destinations);
        session.assistant_exports =
            ExportRequests { epoch: session.assistant_project_epoch, project_path: session.path.clone(), receipts: BTreeMap::new(), destinations };
    }
    let fingerprint = json!({"selections":request["selections"],"project_revision":request["expected_project_revision"]});
    if let Some(receipt) = session.assistant_exports.receipts.get(&id) {
        if receipt.selection != fingerprint {
            return Err(error(
                "request_conflict",
                "request_id",
                "This confirmation ID was already used with different selections; refresh and confirm with a new ID",
            ));
        }
        let mut response = receipt.response.clone();
        response["duplicate"] = true.into();
        refresh_jobs(session, &mut response);
        return Ok(response);
    }
    if request["expected_project_revision"].as_u64() != Some(session.revision) {
        return Err(error("stale_project", "expected_project_revision", "The edit changed; refresh deliverables before confirming export"));
    }
    if session.assistant_exports.receipts.len() >= MAX_REQUESTS {
        return Err(error(
            "limit",
            "request_id",
            "This project session reached its export confirmation limit; reopen the project before making another request",
        ));
    }
    // Validate every row before any encoder can be dispatched.
    let selected = selection(session, request)?;
    let mut response = json!({"ok":true,"request_id":id,"started":false,"duplicate":false,"dispatch_complete":false,"jobs":[],"errors":[]});
    session.assistant_exports.receipts.insert(id.clone(), Receipt { selection: fingerprint, response: response.clone() });
    let mut jobs = Vec::new();
    let mut errors = Vec::new();
    for selected in selected {
        let destination = PathBuf::from(selected.params["path"].as_str().ok_or_else(|| error("invalid_destination", "path", "Resolved export path missing"))?);
        session.assistant_exports.destinations.insert(destination.clone(), None);
        match dispatch(session, &selected.params) {
            Ok(value) => {
                let job = value["job"].as_u64().and_then(|id| session.jobs.iter().find(|j| j.id == id));
                if value["path"] != selected.params["path"] || job.is_none() {
                    errors.push(json!({"deliverable_id":selected.id,"message":"Native export did not return its expected destination and observable job; inspect Export before trying again"}));
                } else if let Some(job) = job {
                    session.assistant_exports.destinations.insert(destination.clone(), Some(job.id));
                    jobs.push(json!({"deliverable_id":selected.id,"job":job.id,"path":value["path"],"preset":selected.params["preset"],"state":job.to_json()}));
                }
            }
            Err(message) => {
                session.assistant_exports.destinations.remove(&destination);
                errors.push(json!({"deliverable_id":selected.id,"message":message}));
            }
        }
        response["started"] = (!jobs.is_empty()).into();
        response["jobs"] = json!(jobs);
        response["errors"] = json!(errors);
        if !jobs.is_empty() {
            response["navigation"] = "export".into();
        }
        if let Some(receipt) = session.assistant_exports.receipts.get_mut(&id) {
            receipt.response = response.clone();
        }
    }
    response["dispatch_complete"] = true.into();
    if let Some(receipt) = session.assistant_exports.receipts.get_mut(&id) {
        receipt.response = response.clone();
    }
    Ok(response)
}

fn refresh_jobs(session: &Session, response: &mut Value) {
    if let Some(jobs) = response["jobs"].as_array_mut() {
        for item in jobs {
            if let Some(job) = item["job"].as_u64().and_then(|id| session.jobs.iter().find(|j| j.id == id)) {
                item["state"] = job.to_json();
            }
        }
    }
}

#[cfg(test)]
#[path = "assistant_deliverables_tests.rs"]
mod tests;
