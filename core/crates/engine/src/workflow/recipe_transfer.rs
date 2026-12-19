//! Explicit, read-only source selection followed by a guarded import into the current
//! project's existing workflow library. Source projects are never opened or activated.
use super::{Library, MAX_JOURNAL_BYTES, error, lock, path, project_path, read, write};
use crate::{
    Session,
    workflow::{
        graph_definition::{self, Graph, Result},
        graph_direct, node_registry,
    },
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
};

struct Source {
    chosen: String,
    file: PathBuf,
    sha256: String,
    graphs: BTreeMap<String, Graph>,
}
fn required_text<'a>(p: &'a Value, key: &str) -> Result<&'a str> {
    p[key].as_str().filter(|s| !s.trim().is_empty()).ok_or_else(|| error("invalid_request", key, format!("Supply {key}")))
}
fn regular_file(path: &Path) -> Result<fs::Metadata> {
    let metadata = fs::metadata(path).map_err(|e| error("source_io", "path", e.to_string()))?;
    if !metadata.is_file() {
        return Err(error("invalid_source", "path", "Choose a regular project or workflow JSON file"));
    }
    Ok(metadata)
}
fn validate_library(library: &mut Library) -> Result<()> {
    if library.version != 1 || library.graphs.len() > 64 {
        return Err(error("invalid_source", "library", "Workflow libraries must be version 1 with at most 64 graphs"));
    }
    for (id, graph) in &mut library.graphs {
        // Use the same graph parser/migration and per-graph bounds as an ordinary workflow load.
        *graph = graph_definition::parse(&serde_json::to_value(&*graph).map_err(|e| error("invalid_source", "graph", e.to_string()))?)?;
        if id != &graph.id {
            return Err(error("invalid_source", "library", "Workflow map key must match its graph ID"));
        }
    }
    Ok(())
}
fn source(p: &Value) -> Result<Source> {
    let chosen = required_text(p, "path")?;
    let selected = Path::new(chosen);
    if chosen.len() > 4096 || !selected.is_absolute() {
        return Err(error("invalid_source_path", "path", "Choose an absolute project or workflow JSON file"));
    }
    let extension = selected.extension().and_then(|s| s.to_str()).unwrap_or("");
    let file = if assembly_format::is_project_extension(extension) {
        // Validate existence only: the project may be large, and opening it would replace the active episode.
        regular_file(selected)?;
        PathBuf::from(format!("{chosen}.fcgraphs.json"))
    } else if extension.eq_ignore_ascii_case("json") || extension.eq_ignore_ascii_case("workflow") {
        selected.to_owned()
    } else {
        return Err(error("invalid_source_path", "path", "Choose a saved .assembly project or workflow .json/.workflow file"));
    };
    if regular_file(&file)?.len() > MAX_JOURNAL_BYTES as u64 {
        return Err(error("limit", "path", "Workflow source exceeds 32 MiB"));
    }
    let handle = File::open(&file).map_err(|e| error("source_io", "path", e.to_string()))?;
    if !handle.metadata().map_err(|e| error("source_io", "path", e.to_string()))?.is_file() {
        return Err(error("invalid_source", "path", "Workflow source must be a regular file"));
    }
    let mut bytes = vec![];
    handle.take((MAX_JOURNAL_BYTES + 1) as u64).read_to_end(&mut bytes).map_err(|e| error("source_io", "path", e.to_string()))?;
    if bytes.len() > MAX_JOURNAL_BYTES {
        return Err(error("limit", "path", "Workflow source exceeds 32 MiB"));
    }
    let value: Value = serde_json::from_slice(&bytes).map_err(|e| error("invalid_source", "path", e.to_string()))?;
    let graphs = if value.get("format").is_some() {
        let graph = graph_definition::parse(&value)?;
        BTreeMap::from([(graph.id.clone(), graph)])
    } else {
        let mut library: Library = serde_json::from_value(value).map_err(|e| error("invalid_source", "library", e.to_string()))?;
        validate_library(&mut library)?;
        library.graphs
    };
    Ok(Source { chosen: chosen.into(), file, sha256: format!("{:x}", Sha256::digest(&bytes)), graphs })
}
// Catalog schemas are trusted and shallow; preserve validation of every present value while
// permitting the unbound required settings that a reusable draft intentionally omits.
fn relax_required(schema: &mut Value, depth: usize) -> Result<()> {
    if depth > 32 {
        return Err(error("limit", "settings", "Workflow settings schema exceeds the supported nesting limit"));
    }
    match schema {
        Value::Object(fields) => {
            fields.remove("required");
            for value in fields.values_mut() {
                relax_required(value, depth + 1)?;
            }
        }
        Value::Array(items) => {
            for value in items {
                relax_required(value, depth + 1)?;
            }
        }
        _ => {}
    }
    Ok(())
}
fn validate_transfer(graph: &Graph, registry: &[node_registry::NodeType]) -> Result<()> {
    if !graph.skills.is_empty() || graph.nodes.iter().any(|n| !n.skills.is_empty()) {
        return Err(error(
            "unsupported_recipe_dependency",
            "skills",
            "This workflow uses embedded skills; transferring embedded skill packages between projects is not supported yet",
        ));
    }
    for node in &graph.nodes {
        let mut ty = registry
            .iter()
            .find(|t| t.id == node.node_type)
            .cloned()
            .ok_or_else(|| error("unknown_node_type", "graph", format!("Unsupported workflow step {}", node.node_type)))?;
        if ty.version != node.type_version {
            return Err(error("unsupported_version", "type_version", format!("Workflow step {} uses an unsupported node version", node.id)));
        }
        relax_required(&mut ty.settings_schema, 0)?;
        ty.validate_settings(&node.settings)
            .map_err(|e| error("invalid_settings", format!("nodes.{}.settings", node.id), format!("Unsupported source settings: {e}")))?;
        if node.node_type == "graphic.place" && node.settings["design"].as_str().is_some_and(|design| !design.trim().is_empty()) {
            return Err(error(
                "unsupported_recipe_dependency",
                "design",
                "Importing workflows with saved show design references is not supported yet; inline style settings can be transferred",
            ));
        }
        if node.node_type == "color.apply" && node.settings["look"].as_str().is_some_and(|look| look.trim().starts_with("lib:")) {
            return Err(error(
                "unsupported_recipe_dependency",
                "look",
                "Importing workflows with project-local LUT references is not supported yet; built-in looks can be transferred",
            ));
        }
        if node.settings["style_kit"].as_str().is_some_and(|path| !path.trim().is_empty()) {
            return Err(error(
                "unsupported_recipe_dependency",
                "style_kit",
                "Importing workflows with external style-kit files is not supported yet; inline style settings can be transferred",
            ));
        }
    }
    Ok(())
}
fn target_guards(s: &Session, p: &Value) -> Result<()> {
    if p["expected_session_id"].as_str() != Some(s.assistant_session_id.as_str())
        || p["expected_project_epoch"].as_u64() != Some(s.assistant_project_epoch)
        || p["expected_project_path"].as_str() != Some(project_path(s)?)
        || p["expected_project_revision"].as_u64() != Some(s.revision)
    {
        return Err(error("stale_project", "expected_project_path", "Refresh the current project's identity and revision before importing a workflow"));
    }
    Ok(())
}
fn reject_same_source(source: &Path, destination: &Path) -> Result<()> {
    let from = fs::canonicalize(source).map_err(|e| error("source_io", "path", e.to_string()))?;
    let to = match fs::canonicalize(destination) {
        Ok(path) => path,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let parent = destination.parent().ok_or_else(|| error("journal_io", "library", "Project library needs a parent folder"))?;
            fs::canonicalize(parent)
                .map_err(|e| error("journal_io", "library", e.to_string()))?
                .join(destination.file_name().ok_or_else(|| error("journal_io", "library", "Project library needs a filename"))?)
        }
        Err(e) => return Err(error("journal_io", "library", e.to_string())),
    };
    if from == to {
        return Err(error("same_source", "path", "Choose a workflow from a different file; the selected source is this project's library"));
    }
    #[cfg(unix)]
    if let (Ok(a), Ok(b)) = (fs::metadata(&from), fs::metadata(&to)) {
        use std::os::unix::fs::MetadataExt;
        if a.dev() == b.dev() && a.ino() == b.ino() {
            return Err(error("same_source", "path", "The selected source aliases this project's workflow library"));
        }
    }
    Ok(())
}

pub(super) fn execute(s: &mut Session, p: &Value, op: &str) -> Result<Value> {
    if op == "inspect_recipe_source" {
        let source = source(p)?;
        let graphs: Vec<_> = source.graphs.values().map(|g| json!({"id":g.id,"name":g.name})).collect();
        return Ok(json!({"ok":true,"contract_version":super::CONTRACT,"path":source.chosen,"source_sha256":source.sha256,"graphs":graphs}));
    }
    if op != "import_recipe" {
        return Err(error("unsupported_operation", "op", op));
    }
    graph_direct::validate_scope(p)?;
    target_guards(s, p)?;
    let source = source(p)?;
    if p["source_sha256"].as_str() != Some(source.sha256.as_str()) {
        return Err(error("source_changed", "source_sha256", "The source workflow file changed; inspect it again before importing"));
    }
    let selected = source
        .graphs
        .get(required_text(p, "source_graph_id")?)
        .ok_or_else(|| error("missing_graph", "source_graph_id", "Choose one of the inspected source workflows"))?;
    let registry = node_registry::catalog();
    validate_transfer(selected, &registry)?;
    let (graph, removed) = graph_direct::recipe(
        &serde_json::to_value(selected).map_err(|e| error("serialization", "graph", e.to_string()))?,
        required_text(p, "id")?,
        required_text(p, "name")?,
        &registry,
    )?;
    let required_bindings = graph_direct::required_bindings(&graph, &registry)?;
    let mut errors: Vec<_> = graph.compile(project_path(s)?, &registry).err().into_iter().collect();
    if errors.is_empty() && !required_bindings.is_empty() {
        errors.push(error("missing_binding", "bindings", "Supply the listed fresh episode inputs before running this workflow"));
    }
    let valid = errors.is_empty() && required_bindings.is_empty();
    let expected_revision = p["expected_library_revision"]
        .as_u64()
        .ok_or_else(|| error("invalid_request", "expected_library_revision", "Refresh the current workflow library revision"))?;
    let file = path(s, ".fcgraphs.json")?;
    reject_same_source(&source.file, Path::new(&file))?;
    let _guard = lock(&file)?;
    // Check again under the destination lock, before any write through a possible path alias.
    reject_same_source(&source.file, Path::new(&file))?;
    let mut library = read::<Library>(s, &file)?.unwrap_or(Library { version: 1, revision: 0, graphs: BTreeMap::new() });
    validate_library(&mut library)?;
    let duplicate = library.graphs.get(&graph.id).is_some_and(|saved| saved == &graph);
    if !duplicate {
        if library.graphs.contains_key(&graph.id) || library.graphs.values().any(|g| g.name == graph.name) {
            return Err(error("recipe_conflict", "id", "A workflow with this ID or exact name already exists; choose a new ID and name"));
        }
        if library.revision != expected_revision {
            return Err(error("revision_conflict", "expected_library_revision", "Refresh the destination workflow library before importing"));
        }
        if library.graphs.len() >= 64 {
            return Err(error("limit", "library", "At most 64 saved workflows per project"));
        }
        library.revision = library.revision.checked_add(1).ok_or_else(|| error("limit", "library_revision", "Workflow library revision exhausted"))?;
        library.graphs.insert(graph.id.clone(), graph.clone());
        write(s, &file, &library)?;
    }
    Ok(json!({"ok":true,"contract_version":super::CONTRACT,"scope":"project","graph":graph,"removed":removed,
        "required_bindings":required_bindings,"valid":valid,"errors":errors,"library_revision":library.revision,
        "project_path":project_path(s)?,"duplicate":duplicate}))
}
