//! Direct edits (framework middle-layer spec 3.3-3.5). The assistant's `run` proposal is a whole graph; `plan` applies the
//! fixed rules (review/apply plumbing, `direct-*` id, templated name) so it can start as an unsaved run. `recipe` turns a
//! run's graph into a reusable workflow by stripping what belongs to this episode. Both are pure and never call AI.
use super::{
    graph_definition::{self, Edge, Endpoint, Fault, Graph, Node, Result},
    graph_runtime::CONTRACT,
    node_registry::{self, Grammar, NodeType},
};
use serde_json::{Value, json};

/// Graph ids of unsaved direct runs. The journal auto-archives these (oldest finished first); saved workflows never.
pub const PREFIX: &str = "direct-";

fn fault(field: &str, code: &str, message: &str) -> Fault {
    Fault { field: field.into(), code: code.into(), message: message.into() }
}
fn endpoint(node: &str, port: &str) -> Endpoint {
    Endpoint { node: node.into(), port: port.into() }
}
/// Fixed plumbing rule: a tool output nobody reviews gets its review and apply steps, named `<step>.review` / `<step>.apply`.
fn plumbing(node_type: &str, kind: &str) -> Option<(&'static str, &'static str, &'static str)> {
    match kind {
        "native-edit-proposal" => Some(("review.native", "proposal", if node_type == "export.plan" { "export.apply" } else { "native.apply" })),
        "cut-suggestions" => Some(("review.cuts", "suggestions", "cuts.apply")),
        _ => None,
    }
}
/// Fixed analysis rule (analysis on demand): a step whose contract `needs` analysis kinds that the footage behind its
/// `footage_log` input does not hold for the step's scope gets a `<step>.analyze` footage.analyze step for just the
/// missing kinds plus their explicit prerequisites, wired between its footage log source and the step. Scope = the step's own `clips` /
/// `ranges` settings (e.g. the camera files and ranges a framing step frames), else all the footage. Kinds a
/// footage.analyze already upstream runs count as held. A step with no `footage_log` edge is left alone (compile
/// reports the missing input). Reads the analysis folder's coverage (`footage_analyze::covered`); never runs analysis.
fn insert_analysis(graph: &mut Graph) -> Vec<String> {
    let mut inserted = vec![];
    for node in graph.nodes.clone() {
        let needs = node_registry::needs(&node.node_type);
        let id = format!("{}.analyze", node.id);
        let Some(i) = graph.edges.iter().position(|e| e.to.node == node.id && e.to.port == "footage_log") else { continue };
        if needs.is_empty() || graph.nodes.iter().any(|n| n.id == id) {
            continue;
        }
        // Walk up through footage.analyze steps to the footage.log step that names the analysis folder.
        let (mut at, mut upstream, mut folders) = (graph.edges[i].from.node.clone(), vec![], None);
        for _ in 0..graph.nodes.len() {
            let Some(n) = graph.nodes.iter().find(|n| n.id == at) else { break };
            match n.node_type.as_str() {
                "footage.log" => {
                    folders = n.settings["analysis_dir"].as_str().zip(n.settings["folder"].as_str()).map(|(d, f)| (d.to_owned(), f.to_owned()));
                    break;
                }
                "footage.analyze" => {
                    upstream.extend(n.settings["plugins"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned));
                    match graph.edges.iter().find(|e| e.to.node == n.id && e.to.port == "footage_log") {
                        Some(e) => at = e.from.node.clone(),
                        None => break,
                    }
                }
                _ => break,
            }
        }
        let mut scope = json!({});
        for key in ["clips", "ranges"] {
            if node.settings[key].is_array() {
                scope[key] = node.settings[key].clone();
            }
        }
        let missing: Vec<&str> = needs
            .iter()
            .copied()
            .filter(|kind| {
                !upstream.iter().any(|k| k == kind)
                    && !folders
                        .as_ref()
                        .is_some_and(|(dir, folder)| super::footage_analyze::covered(std::path::Path::new(dir), std::path::Path::new(folder), kind, &scope))
            })
            .collect();
        if missing.is_empty() {
            continue;
        }
        // The helper validates prerequisite versions/artifacts over the whole folder and skips
        // valid cached stages. Scoped coverage here is insufficient to omit that prerequisite:
        // include it in the visible proposal instead of asking the helper to run it implicitly.
        let mut plugins = vec![];
        for kind in missing {
            let prerequisite = match kind {
                "pauses" | "fillers" | "energy" => Some("transcribe"),
                "text" | "people" | "search" => Some("describe"),
                _ => None,
            };
            for plugin in prerequisite.into_iter().chain(std::iter::once(kind)) {
                if !plugins.contains(&plugin) {
                    plugins.push(plugin);
                }
            }
        }
        let mut settings = scope;
        settings["plugins"] = json!(plugins);
        graph.nodes.push(Node { id: id.clone(), node_type: "footage.analyze".into(), type_version: "1".into(), settings, skills: vec![] });
        let from = graph.edges[i].from.clone();
        graph.edges[i].from = endpoint(&id, "footage_log");
        graph.edges.push(Edge { from, to: endpoint(&id, "footage_log") });
        inserted.push(id);
    }
    inserted
}
/// The AI-proposed graph as an unsaved direct run: plumbing inserted, id `direct-<now_ms>`, name from the step names.
/// Returns the graph and the inserted step ids (the card shows them as one "Review and apply" line per tool).
pub fn plan(value: &Value, now_ms: u128) -> Result<(Graph, Vec<String>)> {
    let mut graph = graph_definition::parse(value)?;
    let registry = node_registry::catalog();
    let mut inserted = insert_analysis(&mut graph);
    for node in graph.nodes.clone() {
        let Some(ty) = registry.iter().find(|t| t.id == node.node_type) else { continue };
        for port in &ty.outputs {
            let Some((review, review_input, apply)) = plumbing(&node.node_type, &port.kind) else { continue };
            if graph.edges.iter().any(|e| e.from.node == node.id && e.from.port == port.name) {
                continue;
            }
            let (r, a) = (format!("{}.review", node.id), format!("{}.apply", node.id));
            for (id, node_type) in [(&r, review), (&a, apply)] {
                graph.nodes.push(Node { id: id.clone(), node_type: node_type.into(), type_version: "1".into(), settings: json!({}), skills: vec![] });
            }
            graph.edges.push(Edge { from: endpoint(&node.id, &port.name), to: endpoint(&r, review_input) });
            graph.edges.push(Edge { from: endpoint(&r, "reviewed"), to: endpoint(&a, "reviewed") });
            inserted.extend([r, a]);
        }
    }
    graph.id = format!("{PREFIX}{now_ms}");
    let names: Vec<&str> = graph
        .nodes
        .iter()
        .filter(|n| node_registry::contract(&n.node_type).is_none_or(|c| matches!(c.grammar, Grammar::Pass | Grammar::Director | Grammar::Judgment)))
        .map(|n| registry.iter().find(|t| t.id == n.node_type).map_or(n.node_type.as_str(), |t| t.name.as_str()))
        .collect();
    let mut name = if names.is_empty() { "Direct edit".to_owned() } else { format!("Direct edit: {}", names.join(", ")) };
    if name.len() > 256 {
        let cut = (0..=253).rev().find(|&i| name.is_char_boundary(i)).unwrap_or(0);
        name.truncate(cut);
        name.push_str("...");
    }
    graph.name = name;
    graph.validate_structure()?;
    Ok((graph, inserted))
}
/// Saving reusable choices is explicit and currently project-local. Show designs/style kits have
/// their own library; a workflow save must never silently write into that namespace or app-global storage.
pub fn validate_scope(p: &Value) -> Result<()> {
    match p["scope"].as_str() {
        Some("project") => Ok(()),
        None => Err(fault("scope", "missing_scope", "Choose scope: project to save in this project's workflow library")),
        Some(_) => Err(fault("scope", "unsupported_scope", "Only project scope is supported; show and global workflow storage are not available")),
    }
}

const MAX_SETTINGS_DEPTH: usize = 32;
fn depth_limit(depth: usize) -> Result<()> {
    if depth > MAX_SETTINGS_DEPTH {
        return Err(fault("settings", "limit", "Reusable settings exceed the nesting limit"));
    }
    Ok(())
}
/// Explicit catalog semantics supplement moment-ref annotations. Durations, pacing thresholds,
/// animation timings, layouts and style choices remain reusable; absolute positions and identities do not.
fn episode_setting(kind: &str, key: &str, value: &Value, schema: &Value) -> Option<&'static str> {
    if key == "decided_for" {
        return Some("ai_result");
    }
    if schema["format"] == "moment-ref"
        || matches!(
            key,
            "start"
                | "end"
                | "at"
                | "when"
                | "until"
                | "at_seconds"
                | "when_seconds"
                | "until_seconds"
                | "start_seconds"
                | "end_seconds"
                | "near_seconds"
                | "keep_ranges"
                | "ranges"
                | "section"
                | "moments"
        )
        || (matches!(key, "in" | "out") && value.is_number())
        || (kind == "assemble.sequence" && matches!(key, "speed" | "freeze" | "transition_into"))
        || (key == "exceptions" && value.is_string())
        || matches!(key, "scope_from" | "scope_to")
        || (kind == "captions.add" && key == "avoid" && value.is_array())
    {
        return Some("episode_moment");
    }
    if (schema["format"] == "local-file" && key != "style_kit")
        || matches!(key, "path" | "paths" | "folder" | "analysis_dir" | "manifest")
        || key.ends_with("_path")
        || key.ends_with("_dir")
    {
        return Some("episode_path");
    }
    if matches!(schema["x-options-source"].as_str(), Some("tracks" | "camera-items" | "cut-versions"))
        || matches!(
            key,
            "episode"
                | "episode_id"
                | "source"
                | "source_id"
                | "speaker"
                | "sources"
                | "media_id"
                | "project_id"
                | "project_path"
                | "binding"
                | "sequence"
                | "camera_item"
                | "background_item"
                | "target_track"
                | "item"
                | "clips"
                | "cameras"
                | "mics"
                | "angle_names"
                | "two_up_angle"
                | "speakers"
                | "keyed_cameras"
                | "second_source"
                | "music"
                | "match_to"
                | "decisions"
                | "results"
                | "selections"
        )
        || (kind == "shot.frame" && matches!(key, "angle" | "left" | "right"))
        || (kind == "clip.key" && key == "camera")
        || (kind == "text.write" && key == "names")
        || (kind == "media.place" && matches!(key, "face" | "label"))
        || (matches!(kind, "media.place" | "audio.place" | "assemble.sequence") && key == "name")
        || (kind == "multicam.switch" && key == "open_on" && !matches!(value.as_str(), Some("speaker" | "two_up")))
    {
        return Some("episode_identity");
    }
    // A lower-third's text/list/index is episode content. An explicitly chosen color is a style preference.
    if kind == "graphic.create" && key == "places" {
        return Some("episode_content");
    }
    if kind == "graphic.place" && (matches!(key, "items" | "row" | "timed") || (key == "value" && !value.as_str().is_some_and(node_registry::is_color))) {
        return Some("episode_content");
    }
    None
}
fn mentions_moment(schema: &Value, value: &Value, depth: usize) -> Result<bool> {
    depth_limit(depth)?;
    if schema["format"] == "moment-ref" {
        return Ok(true);
    }
    match value {
        Value::Array(items) => {
            for item in items {
                if mentions_moment(&schema["items"], item, depth + 1)? {
                    return Ok(true);
                }
            }
        }
        Value::Object(fields) => {
            for (key, field) in fields {
                if mentions_moment(&schema["properties"][key], field, depth + 1)? {
                    return Ok(true);
                }
            }
        }
        _ => {}
    }
    Ok(false)
}
fn scrub(value: &mut Value, schema: &Value, kind: &str, node: &str, path: &str, removed: &mut Vec<Value>, depth: usize) -> Result<()> {
    depth_limit(depth)?;
    match value {
        Value::Object(fields) => {
            for key in fields.keys().cloned().collect::<Vec<_>>() {
                let setting = if path.is_empty() { key.clone() } else { format!("{path}.{key}") };
                let field_schema = &schema["properties"][&key];
                let Some(field) = fields.get_mut(&key) else { continue };
                if let Some(reason) = episode_setting(kind, &key, field, field_schema) {
                    fields.remove(&key);
                    removed.push(json!({"node":node,"setting":setting,"reason":reason}));
                } else if !field.is_array() && mentions_moment(field_schema, field, depth + 1)? {
                    fields.remove(&key);
                    removed.push(json!({"node":node,"setting":setting,"reason":"episode_moment"}));
                } else {
                    let had_items = field.as_array().is_some_and(|a| !a.is_empty());
                    scrub(field, field_schema, kind, node, &setting, removed, depth + 1)?;
                    if had_items && field.as_array().is_some_and(Vec::is_empty) {
                        fields.remove(&key);
                    }
                }
            }
        }
        Value::Array(items) => {
            let before = items.len();
            let mut kept = vec![];
            for (i, mut item) in std::mem::take(items).into_iter().enumerate() {
                // Placement rows also hold chosen treatments. Their moment/source fields are
                // scrubbed individually; exception rows are editorial decisions and disappear whole.
                if (matches!(kind, "media.place" | "audio.place") && path == "items") || !mentions_moment(&schema["items"], &item, depth + 1)? {
                    scrub(&mut item, &schema["items"], kind, node, &format!("{path}.{i}"), removed, depth + 1)?;
                    kept.push(item);
                }
            }
            let count = before - kept.len();
            *items = kept;
            if count > 0 {
                removed.push(json!({"node":node,"setting":path,"reason":"episode_moment","count":count}));
            }
        }
        _ => {}
    }
    Ok(())
}
/// "Save as workflow": preserve chosen rules/settings, remove episode inputs and results. Missing
/// fresh inputs remain saveable drafts in the existing graph format, listed by `required_bindings`.
pub fn recipe(value: &Value, id: &str, name: &str, registry: &[NodeType]) -> Result<(Graph, Vec<Value>)> {
    if id.starts_with(PREFIX) {
        return Err(fault("id", "invalid_id", "Saved workflows cannot use the direct- prefix"));
    }
    let mut graph = graph_definition::parse(value)?;
    graph.id = id.into();
    graph.name = name.into();
    graph.validate_structure()?;
    let mut removed = vec![];
    for node in &mut graph.nodes {
        let ty = registry
            .iter()
            .find(|t| t.id == node.node_type)
            .ok_or_else(|| fault("type", "unknown_node_type", "Cannot sanitize settings for an unknown step"))?;
        if let Some(settings) = node.settings.as_object_mut() {
            if let Some(key) = node_registry::contract(&node.node_type).and_then(|c| c.ai_point)
                && settings.remove(key).is_some()
            {
                removed.push(json!({"node":node.id,"setting":key,"reason":"ai_result"}));
            }
            // Between spoken quotes has no meaning on new footage. Whole/first/last remain reusable scope rules.
            if node.node_type == "judgment.edit" && settings.get("scope").is_some_and(|v| v == "between") {
                settings.remove("scope");
                removed.push(json!({"node":node.id,"setting":"scope","reason":"episode_moment"}));
            }
            if node.node_type == "export.plan" && settings.get("range").is_some_and(|v| v == "custom") {
                settings.remove("range");
                removed.push(json!({"node":node.id,"setting":"range","reason":"episode_moment"}));
            }
        }
        scrub(&mut node.settings, &ty.settings_schema, &node.node_type, &node.id, "", &mut removed, 0)?;
    }
    Ok((graph, removed))
}
fn missing_settings(value: &Value, schema: &Value, node: &str, path: &str, missing: &mut Vec<Value>, depth: usize) -> Result<()> {
    depth_limit(depth)?;
    if let Some(fields) = value.as_object() {
        for key in schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            if !fields.contains_key(key) {
                let setting = if path.is_empty() { key.to_owned() } else { format!("{path}.{key}") };
                missing.push(json!({"node":node,"setting":setting,"reason":"fresh_input"}));
            }
        }
        for (key, field) in fields {
            let setting = if path.is_empty() { key.clone() } else { format!("{path}.{key}") };
            missing_settings(field, &schema["properties"][key], node, &setting, missing, depth + 1)?;
        }
    } else if let Some(items) = value.as_array() {
        for (i, item) in items.iter().enumerate() {
            missing_settings(item, &schema["items"], node, &format!("{path}.{i}"), missing, depth + 1)?;
        }
    }
    Ok(())
}
/// Fresh inputs needed before the saved draft can run, including adapter requirements not encoded in schemas.
pub fn required_bindings(graph: &Graph, registry: &[NodeType]) -> Result<Vec<Value>> {
    let mut missing = vec![];
    for node in &graph.nodes {
        let ty = registry.iter().find(|t| t.id == node.node_type).ok_or_else(|| fault("type", "unknown_node_type", "Unknown workflow step"))?;
        missing_settings(&node.settings, &ty.settings_schema, &node.id, "", &mut missing, 0)?;
        let connected = |port: &str| graph.edges.iter().any(|e| e.to.node == node.id && e.to.port == port);
        let semantic = match node.node_type.as_str() {
            "assemble.sequence" if node.settings.get("moments").is_none() && !connected("paper_edit") => Some("moments"),
            "media.import" if node.settings.get("paths").is_none() && node.settings.get("manifest").is_none() => Some("paths"),
            "media.place" if node.settings.get("items").is_none() && !(node.settings["from_plan"] == true && connected("plan")) => Some("items"),
            "graphic.place" if node.settings.get("when").is_none() && !connected("chapters") => Some("when"),
            "graphic.create" if node.settings.get("when").is_none() && node.settings["mode"] != "reusable_design" => Some("when"),
            "subject.cutout" if node.settings["clips"].as_array().is_none_or(Vec::is_empty) && node.settings.get("when").is_none() => Some("clips"),
            "clip.stabilize" if node.settings["clips"].as_array().is_none_or(Vec::is_empty) && !connected("footage_log") => Some("clips"),
            _ => None,
        };
        if let Some(setting) = semantic {
            missing.push(json!({"node":node.id,"setting":setting,"reason":"fresh_input"}));
        }
        if matches!(node.node_type.as_str(), "media.place" | "audio.place") && node.settings["from_plan"] != true {
            for (i, item) in node.settings["items"].as_array().into_iter().flatten().enumerate() {
                if item.get("item").is_none() && item.get("name").is_none() {
                    missing.push(json!({"node":node.id,"setting":format!("items.{i}.item"),"reason":"fresh_input"}));
                }
                if item.get("when").is_none() && item.get("when_seconds").is_none() {
                    missing.push(json!({"node":node.id,"setting":format!("items.{i}.when_seconds"),"reason":"fresh_input"}));
                }
            }
        }
        if node.node_type == "shot.frame" && node.settings["two_up"]["mode"] == "composed" {
            for side in ["left", "right"] {
                if node.settings["two_up"][side].as_str().is_none_or(|s| s.trim().is_empty()) {
                    missing.push(json!({"node":node.id,"setting":format!("two_up.{side}"),"reason":"fresh_input"}));
                }
            }
        }
        if node.node_type == "assemble.sequence"
            && node.settings["layout"].as_str().is_some_and(|layout| layout != "single")
            && node.settings["second_source"].as_str().is_none_or(|s| s.trim().is_empty())
            && (connected("paper_edit")
                || node.settings["moments"].as_array().is_none_or(|rows| rows.iter().any(|row| row["with"].as_str().is_none_or(|s| s.trim().is_empty()))))
        {
            missing.push(json!({"node":node.id,"setting":"second_source","reason":"fresh_input"}));
        }
        if node.node_type == "clip.key" && node.settings["background"]["type"] == "media" && node.settings["background"].get("item").is_none() {
            missing.push(json!({"node":node.id,"setting":"background.item","reason":"fresh_input"}));
        }
        if node.node_type == "subject.cutout" && node.settings["background"] == "replace" && node.settings.get("background_item").is_none() {
            missing.push(json!({"node":node.id,"setting":"background_item","reason":"fresh_input"}));
        }
    }
    Ok(missing)
}
fn merge_settings(target: &mut Value, supplied: &Value, depth: usize) -> Result<()> {
    depth_limit(depth)?;
    if let (Some(target), Some(supplied)) = (target.as_object_mut(), supplied.as_object()) {
        for (key, value) in supplied {
            if key == "decided_for" {
                return Err(fault("bindings", "episode_result", "Fresh bindings cannot carry a saved decision fingerprint; decide again on the new episode"));
            }
            if let Some(existing) = target.get_mut(key) {
                merge_settings(existing, value, depth + 1)?;
            } else {
                let mut fresh = if value.is_object() { json!({}) } else { Value::Null };
                merge_settings(&mut fresh, value, depth + 1)?;
                target.insert(key.clone(), fresh);
            }
        }
    } else {
        // Bound any new arrays/objects too, rather than cloning arbitrarily nested request data.
        match supplied {
            Value::Object(_) => {
                *target = json!({});
                merge_settings(target, supplied, depth + 1)?;
            }
            Value::Array(items) => {
                let mut fresh = vec![];
                for item in items {
                    let mut value = Value::Null;
                    merge_settings(&mut value, item, depth + 1)?;
                    fresh.push(value);
                }
                *target = Value::Array(fresh);
            }
            _ => *target = supplied.clone(),
        }
    }
    Ok(())
}
/// Bind explicit fresh episode inputs to a reusable graph (including older unsanitized saves).
/// A successful result is compiled and runnable, never an invalid graph with its required paths simply erased.
/// Bindings are `{step_id:{setting:value}}`; nested objects merge so chosen style values survive.
pub fn bind_recipe(value: &Value, bindings: &Value, registry: &[NodeType]) -> Result<Graph> {
    let original = graph_definition::parse(value)?;
    let (mut graph, _) = recipe(value, &original.id, &original.name, registry)?;
    if bindings.to_string().len() > super::execution::MAX_BYTES {
        return Err(fault("bindings", "limit", "Fresh bindings exceed 4 MiB"));
    }
    let bindings = bindings.as_object().ok_or_else(|| fault("bindings", "invalid_binding", "Supply fresh inputs as step_id: settings objects"))?;
    for (id, settings) in bindings {
        let node =
            graph.nodes.iter_mut().find(|n| &n.id == id).ok_or_else(|| fault("bindings", "unknown_node", "Fresh inputs name an unknown workflow step"))?;
        if !settings.is_object() {
            return Err(fault("bindings", "invalid_binding", "Each step's fresh inputs must be an object"));
        }
        if let Some(key) = node_registry::contract(&node.node_type).and_then(|c| c.ai_point)
            && settings.get(key).is_some()
        {
            return Err(fault("bindings", "episode_result", "Saved AI results cannot be rebound; make fresh decisions on the new episode"));
        }
        let mut supplied = json!({});
        merge_settings(&mut supplied, settings, 0)?;
        if matches!(node.node_type.as_str(), "media.place" | "audio.place")
            && let Some(rows) = supplied["items"].as_array_mut()
        {
            // Fresh rows name new footage/moments; retain each corresponding template's visual
            // or sound treatment. A new row count replaces the old count rather than keeping extras.
            for (i, row) in rows.iter_mut().enumerate() {
                let mut styled = node.settings["items"].get(i).cloned().unwrap_or_else(|| json!({}));
                merge_settings(&mut styled, row, 0)?;
                *row = styled;
            }
        }
        merge_settings(&mut node.settings, &supplied, 0)?;
    }
    let missing = required_bindings(&graph, registry)?;
    if let Some(first) = missing.first() {
        return Err(fault(
            "bindings",
            "missing_binding",
            &format!("Supply fresh {}.{} before running this workflow", first["node"].as_str().unwrap_or(""), first["setting"].as_str().unwrap_or("")),
        ));
    }
    graph.compile("fresh-project", registry)?;
    Ok(graph)
}
/// Read-only `plan_direct` (graph), `recipe` (graph, id, name), and `bind_recipe` (graph, bindings).
/// Nothing is saved, started, or exported by these operations.
/// A proposal that does not plan or compile returns `valid: false` with the errors, for the assistant to retry.
pub fn execute(s: &crate::Session, p: &Value, op: &str) -> Value {
    let planned = if op == "plan_direct" {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
        plan(&p["graph"], now).map(|(graph, inserted)| (graph, json!({"inserted":inserted})))
    } else if op == "bind_recipe" {
        bind_recipe(&p["graph"], &p["bindings"], &node_registry::catalog()).map(|graph| (graph, json!({"rebound":true})))
    } else {
        recipe(&p["graph"], p["id"].as_str().unwrap_or(""), p["name"].as_str().unwrap_or(""), &node_registry::catalog())
            .map(|(graph, removed)| (graph, json!({"removed":removed})))
    };
    let (graph, mut out) = match planned {
        Ok(planned) => planned,
        Err(e) => return json!({"ok":true,"contract_version":CONTRACT,"valid":false,"errors":[e],"graph":null}),
    };
    let mut errors: Vec<_> = graph.compile(s.path.as_deref().unwrap_or("unsaved-project"), &node_registry::catalog()).err().into_iter().collect();
    out["ok"] = json!(true);
    out["contract_version"] = json!(CONTRACT);
    let required = match required_bindings(&graph, &node_registry::catalog()) {
        Ok(required) => required,
        Err(e) => {
            errors.push(e);
            vec![]
        }
    };
    if errors.is_empty() && !required.is_empty() {
        errors.push(fault("bindings", "missing_binding", "Supply the listed fresh episode inputs before running this workflow"));
    }
    out["valid"] = json!(errors.is_empty() && required.is_empty());
    out["required_bindings"] = json!(required);
    out["errors"] = json!(errors);
    out["graph"] = json!(graph);
    out
}
