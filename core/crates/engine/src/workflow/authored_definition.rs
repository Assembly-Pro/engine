//! Small authored graph, compiled into the existing version-one execution plan.
use super::{
    execution::{InputRef, Plan, Step},
    skills::SkillPackage,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Definition {
    pub version: u32,
    pub id: String,
    pub name: String,
    pub input: String,
    pub steps: Vec<Node>,
    pub skills: BTreeMap<String, SkillPackage>,
    pub outputs: BTreeMap<String, InputRef>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Node {
    pub id: String,
    pub capability: String,
    pub capability_version: String,
    pub dependencies: Vec<String>,
    pub inputs: Vec<InputRef>,
    pub outputs: BTreeMap<String, String>,
    pub settings: Value,
    pub skills: Vec<String>,
    pub review: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SuggestSettings {
    pub include_pacing: bool,
    pub max_duration_seconds: f64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Fault {
    pub code: String,
    pub field: String,
    pub message: String,
}
pub type Result<T> = std::result::Result<T, Fault>;
pub fn fault(code: &str, field: impl Into<String>, message: impl Into<String>) -> Fault {
    Fault { code: code.into(), field: field.into(), message: message.into() }
}
pub fn capabilities() -> Value {
    json!([
        {"id":"episode.context","version":"1","inputs":[],"outputs":{"context":"transcript-analysis"}},
        {"id":"cuts.suggest","version":"1","settings_schema":{"type":"object","additionalProperties":false,"required":["include_pacing","max_duration_seconds"],"properties":{"include_pacing":{"type":"boolean","default":false},"max_duration_seconds":{"type":"number","minimum":0.001,"maximum":43200.0}}},"inputs":["transcript-analysis"],"outputs":{"suggestions":"cut-suggestions"}},
        {"id":"cuts.apply","version":"1","inputs":["cut-suggestions"],"outputs":{"result":"native-cut-result"},"review":"required"}
    ])
}
fn identity(value: &str) -> bool {
    !value.is_empty() && value.len() <= 128 && value.bytes().all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}
fn fields(v: &Value, allowed: &[&str], field: &str) -> Result<()> {
    let object = v.as_object().ok_or_else(|| fault("invalid_definition", field, "Expected an object"))?;
    for key in object.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(fault("unsupported_field", format!("{field}.{key}"), "Unsupported field"));
        }
    }
    Ok(())
}
pub fn parse(v: &Value) -> Result<Definition> {
    if v.to_string().len() > super::execution::MAX_BYTES {
        return Err(fault("limit", "definition", "Definition exceeds 4 MiB"));
    }
    fields(v, &["version", "id", "name", "input", "steps", "skills", "outputs"], "definition")?;
    if let Some(nodes) = v["steps"].as_array() {
        for (i, node) in nodes.iter().enumerate() {
            let path = format!("steps.{}", node["id"].as_str().map(str::to_owned).unwrap_or(i.to_string()));
            fields(node, &["id", "capability", "capability_version", "dependencies", "inputs", "outputs", "settings", "skills", "review"], &path)?;
            if let Some(inputs) = node["inputs"].as_array() {
                for (j, input) in inputs.iter().enumerate() {
                    fields(input, &["step", "output", "kind"], &format!("{path}.inputs.{j}"))?;
                }
            }
            serde_json::from_value::<Node>(node.clone()).map_err(|e| fault("invalid_definition", &path, e.to_string()))?;
        }
    }
    if let Some(outputs) = v["outputs"].as_object() {
        for (key, output) in outputs {
            fields(output, &["step", "output", "kind"], &format!("outputs.{key}"))?;
        }
    }
    if let Some(skills) = v["skills"].as_object() {
        for (id, package) in skills {
            let path = format!("skills.{id}");
            fields(package, &["metadata", "digest", "files"], &path)?;
            let metadata = &package["metadata"];
            fields(
                metadata,
                &[
                    "id",
                    "name",
                    "description",
                    "source",
                    "input_tags",
                    "goal_tags",
                    "required_capabilities",
                    "optional_capabilities",
                    "output_kinds",
                    "license",
                    "references",
                ],
                &format!("{path}.metadata"),
            )?;
            let source = &metadata["source"];
            let source_fields: &[&str] = match source["kind"].as_str() {
                Some("local") => &["kind", "path"],
                Some("github") => &["kind", "repository", "commit", "package_path"],
                _ => &["kind"],
            };
            fields(source, source_fields, &format!("{path}.metadata.source"))?;
            fields(&metadata["license"], &["status", "identifier", "evidence"], &format!("{path}.metadata.license"))?;
        }
    }
    let definition: Definition = serde_json::from_value(v.clone()).map_err(|e| fault("invalid_definition", "definition", e.to_string()))?;
    definition.compile("validation")?;
    Ok(definition)
}
impl Definition {
    pub fn node(&self, capability: &str) -> Result<&Node> {
        self.steps.iter().find(|s| s.capability == capability).ok_or_else(|| fault("missing_capability", "steps", capability))
    }
    pub fn settings(&self) -> Result<SuggestSettings> {
        let node = self.node("cuts.suggest")?;
        let path = format!("steps.{}.settings", node.id);
        let settings: SuggestSettings = serde_json::from_value(node.settings.clone()).map_err(|e| fault("invalid_settings", &path, e.to_string()))?;
        if !settings.max_duration_seconds.is_finite() || !(0.001..=43200.0).contains(&settings.max_duration_seconds) {
            return Err(fault("invalid_settings", format!("{path}.max_duration_seconds"), "Use 0.001–43200 seconds"));
        }
        Ok(settings)
    }
    pub fn compile(&self, project_id: &str) -> Result<Plan> {
        if self.version != 1 {
            return Err(fault("unsupported_version", "version", "Only definition version 1 is supported"));
        }
        if !identity(&self.id) {
            return Err(fault("invalid_id", "id", "Use 1–128 letters, digits, dots, underscores or hyphens"));
        }
        if self.name.trim().is_empty() || self.name.len() > 256 {
            return Err(fault("invalid_name", "name", "Use 1–256 characters"));
        }
        if self.input != "episode" {
            return Err(fault("unsupported_input", "input", "Bind the episode input explicitly at start"));
        }
        if self.steps.len() != 3 {
            return Err(fault("unsupported_graph", "steps", "Version 1 requires context, suggestions and reviewed Apply"));
        }
        let mut ids = BTreeMap::new();
        let mut caps = BTreeSet::new();
        for node in &self.steps {
            let field = format!("steps.{}", node.id);
            if !identity(&node.id) || ids.insert(&node.id, node).is_some() {
                return Err(fault("invalid_id", format!("{field}.id"), "Invalid or duplicate step ID"));
            }
            if !["episode.context", "cuts.suggest", "cuts.apply"].contains(&node.capability.as_str()) {
                return Err(fault("missing_capability", format!("{field}.capability"), "No installed adapter for this capability"));
            }
            if !caps.insert(&node.capability) {
                return Err(fault("unsupported_graph", format!("{field}.capability"), "Use each capability once"));
            }
            if node.capability_version != "1" {
                return Err(fault("unsupported_version", format!("{field}.capability_version"), "Only version 1 is installed"));
            }
            let expected = match node.capability.as_str() {
                "episode.context" => ("context", "transcript-analysis"),
                "cuts.suggest" => ("suggestions", "cut-suggestions"),
                _ => ("result", "native-cut-result"),
            };
            if node.outputs != BTreeMap::from([(expected.0.into(), expected.1.into())]) {
                return Err(fault("type_mismatch", format!("{field}.outputs"), "Output ports must match the capability catalog"));
            }
            if node.capability == "cuts.apply" {
                if node.review.as_deref() != Some("required") {
                    return Err(fault("review_required", format!("{field}.review"), "Native Apply requires human review"));
                }
            } else if node.review.is_some() {
                return Err(fault("unsupported_field", format!("{field}.review"), "Only Apply has a review phase"));
            }
            if node.capability != "cuts.suggest" && node.settings != json!({}) {
                return Err(fault("invalid_settings", format!("{field}.settings"), "This capability takes no settings"));
            }
            let mut skill_ids = BTreeSet::new();
            for id in &node.skills {
                if !skill_ids.insert(id) || !self.skills.contains_key(id) {
                    return Err(fault("missing_skill", format!("{field}.skills"), format!("Unknown or duplicate skill: {id}")));
                }
            }
        }
        for node in &self.steps {
            let field = format!("steps.{}", node.id);
            let mut seen = BTreeSet::new();
            for dep in &node.dependencies {
                if dep == &node.id || !ids.contains_key(dep) || !seen.insert(dep) {
                    return Err(fault("invalid_reference", format!("{field}.dependencies"), format!("Unknown, duplicate or self dependency: {dep}")));
                }
            }
            for (i, input) in node.inputs.iter().enumerate() {
                if !node.dependencies.contains(&input.step) || ids.get(&input.step).and_then(|s| s.outputs.get(&input.output)) != Some(&input.kind) {
                    return Err(fault("type_mismatch", format!("{field}.inputs.{i}"), "Unknown source, undeclared dependency or incompatible output type"));
                }
            }
        }
        let plan = Plan {
            project_id: project_id.into(),
            steps: self
                .steps
                .iter()
                .map(|n| Step {
                    id: n.id.clone(),
                    capability: n.capability.clone(),
                    capability_version: n.capability_version.clone(),
                    dependencies: n.dependencies.clone(),
                    inputs: n.inputs.clone(),
                    outputs: n.outputs.clone(),
                    instructions: json!({"settings":n.settings,"skills":n.skills}),
                    native_apply: n.capability == "cuts.apply",
                })
                .collect(),
        };
        plan.validate().map_err(|e| fault("invalid_graph", "steps", e))?;
        for (cap, upstream) in [("episode.context", None), ("cuts.suggest", Some("episode.context")), ("cuts.apply", Some("cuts.suggest"))] {
            let node = self.node(cap)?;
            let expected_deps = upstream.map(|c| self.node(c).map(|n| vec![n.id.clone()])).transpose()?.unwrap_or_default();
            if node.dependencies != expected_deps || node.inputs.len() != expected_deps.len() {
                return Err(fault("unsupported_graph", format!("steps.{}.inputs", node.id), "Connect context → suggestions → reviewed Apply"));
            }
        }
        self.settings()?;
        if self.skills.len() > 16 {
            return Err(fault("limit", "skills", "At most 16 selected instruction snapshots"));
        }
        for (id, package) in &self.skills {
            if id != &package.metadata.id {
                return Err(fault("invalid_skill", format!("skills.{id}"), "Key must match skill identity"));
            }
            package.verify_digest().map_err(|e| fault("invalid_skill", format!("skills.{id}"), e))?;
            for required in &package.metadata.required_capabilities {
                if !["episode.context", "cuts.suggest", "cuts.apply"].contains(&required.as_str()) {
                    return Err(fault("missing_capability", format!("skills.{id}.required_capabilities"), required));
                }
            }
        }
        let apply = self.node("cuts.apply")?;
        if self.outputs.len() != 1
            || self.outputs.get("edited_episode") != Some(&InputRef { step: apply.id.clone(), output: "result".into(), kind: "native-cut-result".into() })
        {
            return Err(fault("invalid_reference", "outputs.edited_episode", "Export the Apply result as edited_episode"));
        }
        Ok(plan)
    }
}
