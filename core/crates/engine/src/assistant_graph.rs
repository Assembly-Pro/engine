//! Assistant authors the human canvas format, but can only propose a library save.
//! The caller owns user confirmation and common native revision/view-state guards.
use crate::{Result, Session, commands::bad};
use serde_json::{Value, json};
const CMD: &str = "podcast.assistant.apply";
fn checked(value: Value) -> Result<Value> {
    if value["ok"] != true {
        return Err(bad(CMD, format!("workflow graph {} at {}: {}", value["error"]["code"], value["error"]["field"], value["error"]["message"])));
    }
    Ok(value)
}
fn host(session: &mut Session, params: Value) -> Result<Value> {
    checked(session.execute("workflow.graph", params)?)
}
pub fn contains(proposal: &Value) -> bool {
    proposal["commands"].as_array().is_some_and(|commands| commands.iter().any(|command| command["id"] == "workflow.graph"))
}
fn parameters(session: &mut Session, proposal: &Value) -> Result<(Value, Value, Value)> {
    let commands = proposal["commands"]
        .as_array()
        .filter(|commands| commands.len() == 1)
        .ok_or_else(|| bad(CMD, "Graph authoring requires exactly one save command; native edits and execution cannot be mixed"))?;
    let command = commands.first().ok_or_else(|| bad(CMD, "Missing graph save command"))?;
    let entry = command.as_object().ok_or_else(|| bad(CMD, "Graph save command must be an object"))?;
    let normalized: Value = if let Some(raw) = command["params"].as_str() {
        serde_json::from_str(raw).map_err(|error| bad(CMD, format!("Invalid graph save parameter JSON: {error}")))?
    } else {
        command["params"].clone()
    };
    let params = normalized.as_object().ok_or_else(|| bad(CMD, "Graph save parameters must decode to a JSON object"))?;
    if command["id"] != "workflow.graph"
        || entry.keys().any(|key| !matches!(key.as_str(), "id" | "params"))
        || normalized["op"] != "save"
        || params.keys().any(|key| !matches!(key.as_str(), "op" | "graph" | "expected_library_revision" | "expected_project_path"))
    {
        return Err(bad(
            CMD,
            "Assistant graph proposals allow only the exact workflow.graph save envelope; running, reviewing or applying a workflow is forbidden",
        ));
    }
    let library = host(session, json!({"op":"list"}))?;
    if normalized["expected_project_path"].as_str().is_none()
        || normalized["expected_project_path"] != library["project_path"]
        || normalized["expected_library_revision"].as_u64().is_none()
        || normalized["expected_library_revision"] != library["library_revision"]
    {
        return Err(bad(CMD, "Native project or graph library changed; inspect and propose again"));
    }
    let definition = normalized["graph"].clone();
    let validation = host(session, json!({"op":"validate","graph":definition}))?;
    if validation["valid"] != true {
        return Err(bad(CMD, format!("Graph proposal is not executable: {}", validation["errors"])));
    }
    let graph_id = definition["id"].as_str().ok_or_else(|| bad(CMD, "Graph ID missing"))?;
    let existing = library["graphs"].as_array().is_some_and(|graphs| graphs.iter().any(|graph| graph["id"] == graph_id));
    let before = if existing { host(session, json!({"op":"load","graph_id":graph_id}))?["graph"].clone() } else { Value::Null };
    Ok((normalized.clone(), before, validation))
}
fn summary(before: &Value, after: &Value) -> Value {
    let nodes=after["nodes"].as_array().into_iter().flatten().map(|node|{
        let prior=before["nodes"].as_array().and_then(|nodes|nodes.iter().find(|prior|prior["id"]==node["id"]));
        json!({"id":node["id"],"type":node["type"],"change":match prior{None=>"add",Some(prior)if prior==node=>"unchanged",Some(_)=>"update"},"settings":node["settings"]})
    }).collect::<Vec<_>>();
    let removed = before["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|node| !after["nodes"].as_array().into_iter().flatten().any(|next| next["id"] == node["id"]))
        .map(|node| node["id"].clone())
        .collect::<Vec<_>>();
    json!({"action":if before.is_null(){"add"}else{"update"},"id":after["id"],"name":after["name"],"nodes":nodes,"removed_nodes":removed,"connectors":after["edges"],"outputs":after["outputs"],"native_changes":false,"execution_started":false})
}
pub fn preview(session: &mut Session, proposal: &Value) -> Result<Value> {
    let (params, before, validation) = parameters(session, proposal)?;
    Ok(
        json!({"applied":false,"validatedCommands":1,"workflowGraph":true,"summary":summary(&before,&params["graph"]),"before_graph":before,"after_graph":params["graph"],"validation_errors":validation["errors"]}),
    )
}
pub fn apply(session: &mut Session, proposal: &Value) -> Result<Value> {
    // Revalidate immediately before the authoritative library CAS. No clone-simulated save.
    let (params, before, _) = parameters(session, proposal)?;
    let readable = summary(&before, &params["graph"]);
    let result = host(session, params)?;
    Ok(
        json!({"applied":1,"workflowGraph":true,"summary":readable,"results":[result],"reversal":"Restore the previous graph with a new confirmed save and current library revision. Native Undo does not restore graph-library sidecars."}),
    )
}
pub fn catalog_variant() -> Value {
    json!({"op":"save","proposalAllowed":true,"exclusive":true,
        "restriction":"Save one validated executable graph in the current project library. No native edits, execution, review decisions or publication.",
        "paramsSchema":{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","additionalProperties":false,"required":["op","graph","expected_library_revision","expected_project_path"],
            "properties":{"op":{"const":"save"},"graph":{"type":"object"},"expected_library_revision":{"type":"integer","minimum":0},"expected_project_path":{"type":"string","minLength":1}}},
        "schemaNote":"Uses the identical appa.workflow graph format as the human canvas. Native registry validation, project binding and library compare-and-swap remain authoritative."})
}
