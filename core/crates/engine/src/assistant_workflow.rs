//! Permission boundary for authored settings proposals; the workflow host owns semantics.
use crate::{Result, Session, commands::bad};
use serde_json::{Value, json};
const CMD: &str = "podcast.assistant.apply";

fn checked(value: Value) -> Result<Value> {
    if value["ok"] != true {
        return Err(bad(CMD, format!("workflow {} at {}: {}", value["error"]["code"], value["error"]["field"], value["error"]["message"])));
    }
    Ok(value)
}
pub(super) fn inspect(s: &mut Session, _: &Value) -> Result<Value> {
    checked(s.execute("workflow.authored", json!({"op":"inspect"}))?)
}
pub(super) fn contains(p: &Value) -> bool {
    p["commands"].as_array().is_some_and(|list| list.iter().any(|entry| entry["id"] == "workflow.authored"))
}
fn parameters(s: &mut Session, p: &Value) -> Result<Value> {
    let list = p["commands"]
        .as_array()
        .filter(|list| list.len() == 1)
        .ok_or_else(|| bad(CMD, "workflow settings require exactly one command; mixed workflow/native batches are forbidden"))?;
    let entry = list.first().ok_or_else(|| bad(CMD, "missing workflow command"))?;
    let params: Value = if let Some(raw) = entry["params"].as_str() {
        serde_json::from_str(raw).map_err(|e| bad(CMD, format!("invalid workflow parameters: {e}")))?
    } else {
        entry["params"].clone()
    };
    let object = params.as_object().ok_or_else(|| bad(CMD, "workflow parameters must be an object"))?;
    if entry["id"] != "workflow.authored"
        || params["op"] != "configure"
        || object.keys().any(|key| !matches!(key.as_str(), "op" | "definition" | "run_id" | "expected_run_revision" | "expected_project_revision" | "binding"))
    {
        return Err(bad(CMD, "Assistant permits workflow configure settings only; review, execution and graph changes are forbidden"));
    }
    let current = inspect(s, &json!({}))?;
    let snap = &current["snapshot"];
    if snap.is_null()
        || params["run_id"].as_str().is_none()
        || params["run_id"] != snap["run_id"]
        || params["expected_run_revision"].as_u64().is_none()
        || params["expected_run_revision"] != snap["revision"]
        || params["expected_project_revision"].as_u64() != Some(s.revision)
        || params["binding"].is_null()
        || params["binding"] != snap["binding"]
        || params["binding"] != current["binding"]
    {
        return Err(bad(CMD, "workflow project, binding or run changed; inspect and propose again"));
    }
    let mut permitted = snap["definition"].clone();
    let proposed_steps = params["definition"]["steps"].as_array().ok_or_else(|| bad(CMD, "workflow definition requires steps"))?;
    let steps = permitted["steps"].as_array_mut().ok_or_else(|| bad(CMD, "current workflow has no steps"))?;
    let mut changed = false;
    for step in steps {
        if step["capability"] == "cuts.suggest" {
            let proposed = proposed_steps.iter().find(|next| next["id"] == step["id"]).ok_or_else(|| bad(CMD, "missing declared cuts.suggest step"))?;
            changed |= proposed["settings"] != step["settings"];
            step["settings"] = proposed["settings"].clone();
        }
    }
    if !changed || permitted != params["definition"] {
        return Err(bad(CMD, "change only existing cuts.suggest settings; preserve name, graph, skills and review"));
    }
    Ok(params)
}
pub(super) fn preview(s: &mut Session, p: &Value) -> Result<Value> {
    let mut params = parameters(s, p)?;
    params["op"] = json!("preview_configure");
    let result = checked(s.execute("workflow.authored", params)?)?;
    Ok(json!({"applied":false,"validatedCommands":1,"results":[result],"workflowSettings":true}))
}
pub(super) fn apply(s: &mut Session, p: &Value) -> Result<Value> {
    let params = parameters(s, p)?;
    // Real read-only host validation precedes publication; never simulate configure on a Session clone.
    preview(s, p)?;
    let result = checked(s.execute("workflow.authored", params)?)?;
    Ok(
        json!({"applied":1,"results":[result],"workflowSettings":true,"reversal":"Propose the previous settings again with fresh project and run revisions; native Undo does not restore workflow settings or approval."}),
    )
}
