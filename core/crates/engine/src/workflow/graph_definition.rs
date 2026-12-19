//! Canonical editable graph, compiled to the existing typed execution plan.
use super::{
    execution::{InputRef, MAX_BYTES, Plan, Step},
    node_registry::{Effect, NodeType},
    skills::SkillPackage,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Graph {
    pub format: String,
    pub version: u32,
    pub id: String,
    pub name: String,
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    pub outputs: Vec<Output>,
    #[serde(default)]
    pub layout: Layout,
    #[serde(default)]
    pub skills: BTreeMap<String, SkillPackage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<Group>,
    /// Per-step review timing by step id (review modes, 2026-11-04). Optional; absent = the mode's defaults.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub reviews: BTreeMap<String, super::review_mode::Review>,
    /// Run-level review mode; absent = Normal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_mode: Option<super::review_mode::Mode>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Node {
    pub id: String,
    #[serde(rename = "type")]
    pub node_type: String,
    pub type_version: String,
    pub settings: Value,
    pub skills: Vec<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Endpoint {
    pub node: String,
    pub port: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Edge {
    pub from: Endpoint,
    pub to: Endpoint,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Output {
    pub name: String,
    pub node: String,
    pub port: String,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Layout {
    pub positions: BTreeMap<String, Position>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Position {
    pub x: f64,
    pub y: f64,
}
/// Presentation/semantic grouping of nodes for the canvas; never read by the compiler.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Group {
    pub id: String,
    pub name: String,
    pub kind: GroupKind,
    pub nodes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<String>,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub enum GroupKind {
    #[serde(rename = "director")]
    Director,
    #[serde(rename = "stage")]
    Stage,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Fault {
    pub field: String,
    pub code: String,
    pub message: String,
}
pub type Result<T> = std::result::Result<T, Fault>;
fn fault(field: impl Into<String>, code: &str, message: impl Into<String>) -> Fault {
    Fault { field: field.into(), code: code.into(), message: message.into() }
}
fn identity(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}
fn fields(value: &Value, allowed: &[&str], path: &str) -> Result<()> {
    let object = value.as_object().ok_or_else(|| fault(path, "invalid_definition", "Expected object"))?;
    for key in object.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(fault(format!("{path}.{key}"), "unsupported_field", "Unsupported field"));
        }
    }
    Ok(())
}
pub fn parse(value: &Value) -> Result<Graph> {
    if value.to_string().len() > MAX_BYTES {
        return Err(fault("graph", "limit", "Graph exceeds 4 MiB"));
    }
    if let Some(packages) = value["skills"].as_object() {
        for (id, package) in packages {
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
            let allowed: &[&str] = if source["kind"] == "github" { &["kind", "repository", "commit", "package_path"] } else { &["kind", "path"] };
            fields(source, allowed, &format!("{path}.metadata.source"))?;
            fields(&metadata["license"], &["status", "identifier", "evidence"], &format!("{path}.metadata.license"))?;
        }
    }
    let mut graph: Graph = serde_json::from_value(value.clone()).map_err(|e| fault("graph", "invalid_definition", e.to_string()))?;
    super::retired::migrate(&mut graph);
    graph.validate_structure()?;
    Ok(graph)
}
impl Graph {
    /// Empty and partially connected graphs remain saveable drafts.
    pub fn validate_structure(&self) -> Result<()> {
        if self.format != "appa.workflow" {
            return Err(fault("format", "unsupported_format", "Expected appa.workflow"));
        }
        if self.version != 1 {
            return Err(fault("version", "unsupported_version", "Only graph version 1 is supported"));
        }
        if !identity(&self.id) {
            return Err(fault("id", "invalid_id", "Use 1–128 letters, digits, dots, underscores or hyphens"));
        }
        if self.name.trim().is_empty() || self.name.len() > 256 {
            return Err(fault("name", "invalid_name", "Use a nonempty name up to 256 bytes"));
        }
        if self.nodes.len() > 64
            || self.edges.len() > 256
            || self.outputs.len() > 256
            || self.layout.positions.len() > 64
            || self.skills.len() > 16
            || self.groups.len() > 16
        {
            return Err(fault("graph", "limit", "Graph exceeds node, edge, output, layout or group bounds"));
        }
        let mut ids = BTreeSet::new();
        for (i, n) in self.nodes.iter().enumerate() {
            if !identity(&n.id) || !ids.insert(n.id.as_str()) {
                return Err(fault(format!("nodes.{i}.id"), "invalid_id", "Invalid or duplicate node ID"));
            }
            if n.skills.len() > 16 {
                return Err(fault(format!("nodes.{i}.skills"), "limit", "At most 16 skill references per node"));
            }
        }
        if let Some(id) = self.reviews.keys().find(|id| !ids.contains(id.as_str())) {
            return Err(fault(format!("reviews.{id}"), "invalid_reference", "Review timing names an unknown step"));
        }
        let mut destinations = BTreeSet::new();
        for (i, e) in self.edges.iter().enumerate() {
            for (side, end) in [("from", &e.from), ("to", &e.to)] {
                if !ids.contains(end.node.as_str()) || !identity(&end.port) {
                    return Err(fault(format!("edges.{i}.{side}"), "invalid_reference", "Unknown node or invalid port identity"));
                }
            }
            if !destinations.insert((&e.to.node, &e.to.port)) {
                return Err(fault(format!("edges.{i}.to"), "duplicate_input", "Each destination input accepts one edge"));
            }
        }
        let mut names = BTreeSet::new();
        for (i, o) in self.outputs.iter().enumerate() {
            if !identity(&o.name) || !names.insert(&o.name) || !ids.contains(o.node.as_str()) || !identity(&o.port) {
                return Err(fault(format!("outputs.{i}"), "invalid_reference", "Invalid or duplicate exported output"));
            }
        }
        for (id, p) in &self.layout.positions {
            if !ids.contains(id.as_str()) || !p.x.is_finite() || !p.y.is_finite() {
                return Err(fault(format!("layout.positions.{id}"), "invalid_layout", "Positions require a known node and finite coordinates"));
            }
        }
        // Declared groups (director, stage) are presentation-only: validated here, never compiled into the plan.
        // Membership is exclusive per kind: a node may sit in one director and one stage at once.
        let mut group_ids = BTreeSet::new();
        let mut members = BTreeSet::new();
        for (i, g) in self.groups.iter().enumerate() {
            if !identity(&g.id) || !group_ids.insert(g.id.as_str()) {
                return Err(fault(format!("groups.{i}.id"), "invalid_id", "Invalid or duplicate group ID"));
            }
            if g.name.trim().is_empty() || g.name.len() > 256 {
                return Err(fault(format!("groups.{i}.name"), "invalid_name", "Use a nonempty name up to 256 bytes"));
            }
            if g.nodes.is_empty() {
                return Err(fault(format!("groups.{i}.nodes"), "invalid_group", "A group needs at least one member"));
            }
            for member in &g.nodes {
                if !ids.contains(member.as_str()) {
                    return Err(fault(format!("groups.{i}.nodes"), "invalid_reference", "Group member is not a node"));
                }
                if !members.insert((g.kind, member.as_str())) {
                    return Err(fault(format!("groups.{i}.nodes"), "duplicate_membership", "A node belongs to at most one group per kind"));
                }
            }
            if let Some(root) = &g.root
                && !g.nodes.iter().any(|n| n == root)
            {
                return Err(fault(format!("groups.{i}.root"), "invalid_reference", "Group root must be a member"));
            }
        }
        // Cycle checks apply even to drafts; independent roots and unused outputs are allowed.
        let mut resolved = BTreeSet::new();
        loop {
            let before = resolved.len();
            for n in &self.nodes {
                if self.edges.iter().filter(|e| e.to.node == n.id).all(|e| resolved.contains(e.from.node.as_str())) {
                    resolved.insert(n.id.as_str());
                }
            }
            if resolved.len() == self.nodes.len() {
                break;
            }
            if before == resolved.len() {
                return Err(fault("edges", "cycle", "Graph contains a cycle"));
            }
        }
        Ok(())
    }
    pub fn compile(&self, project_id: &str, registry: &[NodeType]) -> Result<Plan> {
        self.validate_structure()?;
        if self.nodes.is_empty() {
            return Err(fault("nodes", "empty_graph", "Add nodes before starting this draft"));
        }
        for (id, package) in &self.skills {
            if id != &package.metadata.id {
                return Err(fault(format!("skills.{id}"), "invalid_skill", "Skill key must match metadata ID"));
            }
            package.verify_digest().map_err(|e| fault(format!("skills.{id}"), "invalid_skill", e))?;
        }
        let mut types = BTreeMap::new();
        for (i, n) in self.nodes.iter().enumerate() {
            let ty = registry.iter().find(|t| t.id == n.node_type).ok_or_else(|| match super::retired::find(&n.node_type, registry) {
                Some(retired) => fault(format!("nodes.{i}.type"), "retired_node_type", retired.message),
                None => fault(format!("nodes.{i}.type"), "unknown_node_type", &n.node_type),
            })?;
            if ty.version != n.type_version {
                return Err(fault(format!("nodes.{i}.type_version"), "unsupported_version", "Node version is unavailable"));
            }
            ty.validate_settings(&n.settings).map_err(|e| fault(format!("nodes.{i}.settings"), "invalid_settings", e))?;
            let mut selected = BTreeSet::new();
            for id in &n.skills {
                if !selected.insert(id) {
                    return Err(fault(format!("nodes.{i}.skills"), "invalid_skill", "Duplicate skill reference"));
                }
                let package = self.skills.get(id).ok_or_else(|| fault(format!("nodes.{i}.skills"), "missing_skill", id))?;
                if package.metadata.id != *id {
                    return Err(fault(format!("nodes.{i}.skills"), "invalid_skill", "Skill key must match metadata ID"));
                }
                package.verify_digest().map_err(|e| fault(format!("nodes.{i}.skills"), "invalid_skill", e))?;
                for required in &package.metadata.required_capabilities {
                    if !registry.iter().any(|t| &t.id == required && t.executable()) {
                        return Err(fault(format!("nodes.{i}.skills"), "missing_capability", required));
                    }
                }
            }
            types.insert(n.id.as_str(), ty);
        }
        for (i, e) in self.edges.iter().enumerate() {
            let from = types
                .get(e.from.node.as_str())
                .and_then(|t| t.outputs.iter().find(|p| p.name == e.from.port))
                .ok_or_else(|| fault(format!("edges.{i}.from.port"), "invalid_port", "Unknown output port"))?;
            let to = types
                .get(e.to.node.as_str())
                .and_then(|t| t.inputs.iter().find(|p| p.name == e.to.port))
                .ok_or_else(|| fault(format!("edges.{i}.to.port"), "invalid_port", "Unknown input port"))?;
            if from.kind != to.kind {
                return Err(fault(format!("edges.{i}"), "type_mismatch", "Connected ports have different kinds"));
            }
        }
        for (i, o) in self.outputs.iter().enumerate() {
            if !types.get(o.node.as_str()).is_some_and(|t| t.outputs.iter().any(|p| p.name == o.port)) {
                return Err(fault(format!("outputs.{i}.port"), "invalid_port", "Unknown exported output port"));
            }
        }
        let mut steps = vec![];
        for (i, n) in self.nodes.iter().enumerate() {
            let ty = types.get(n.id.as_str()).ok_or_else(|| fault(format!("nodes.{i}"), "unknown_node_type", "Node type missing"))?;
            for port in ty.inputs.iter().filter(|p| p.required) {
                if !self.edges.iter().any(|e| e.to.node == n.id && e.to.port == port.name) {
                    return Err(fault(format!("nodes.{i}.inputs.{}", port.name), "missing_input", "Required input is not connected"));
                }
            }
            if !ty.executable() {
                return Err(fault(format!("nodes.{i}.type"), "adapter_unavailable", "Node declaration has no available installed adapter"));
            }
            let mut input_ports = BTreeMap::new();
            let mut deps = BTreeSet::new();
            for e in self.edges.iter().filter(|e| e.to.node == n.id) {
                let kind = types
                    .get(e.from.node.as_str())
                    .and_then(|t| t.outputs.iter().find(|p| p.name == e.from.port))
                    .map(|p| p.kind.clone())
                    .ok_or_else(|| fault("edges", "invalid_port", "Missing validated output port"))?;
                deps.insert(e.from.node.clone());
                input_ports.insert(e.to.port.clone(), InputRef { step: e.from.node.clone(), output: e.from.port.clone(), kind });
            }
            steps.push(Step {
                id: n.id.clone(),
                capability: n.node_type.clone(),
                capability_version: n.type_version.clone(),
                dependencies: deps.into_iter().collect(),
                inputs: input_ports.values().cloned().collect(),
                outputs: ty.outputs.iter().map(|p| (p.name.clone(), p.kind.clone())).collect(),
                instructions: json!({"settings":n.settings,"skills":n.skills,"input_ports":input_ports,"adapter":ty.adapter}),
                native_apply: matches!(ty.effect, Effect::Native | Effect::Review | Effect::Export),
            });
        }
        let plan = Plan { project_id: project_id.into(), steps };
        plan.validate().map_err(|e| fault("graph", "invalid_graph", e))?;
        Ok(plan)
    }
}
