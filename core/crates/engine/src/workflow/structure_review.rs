//! A run checkpoint between structural edits and finishing. This is execution
//! state, not another workflow format or runner.
use super::{Graph, Result, Snapshot, Status, error};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StructureReview {
    pub after_nodes: BTreeSet<String>,
    pub nodes: BTreeSet<String>,
    pub approved: bool,
}

fn finishing(kind: &str) -> bool {
    matches!(
        kind,
        "graphic.create"
            | "map.prepare"
            | "scene.plan"
            | "lecture.scenes.plan"
            | "lecture.band.plan"
            | "lecture.chapters.plan"
            | "subject.cutout"
            | "clip.stabilize"
    )
}
pub(super) fn structural(kind: &str) -> bool {
    matches!(kind, "judgment.edit" | "assemble.sequence" | "multicam.build" | "multicam.switch" | "shot.frame")
}
/// The originating tool of an apply step; never walk past a non-plumbing tool.
pub(super) fn source_type<'a>(graph: &'a Graph, id: &'a str) -> &'a str {
    let mut at = id;
    for _ in 0..graph.nodes.len() {
        let Some(node) = graph.nodes.iter().find(|n| n.id == at) else { return "" };
        if !matches!(node.node_type.as_str(), "native.apply" | "review.native") {
            return &node.node_type;
        }
        let Some(edge) = graph.edges.iter().find(|e| e.to.node == at) else { return "" };
        at = &edge.from.node;
    }
    ""
}
/// Recommend a checkpoint only when a structural edit is followed by expensive
/// finishing. Cheap graphs and standalone finishing keep their existing reviews.
pub fn recommendation(graph: &Graph) -> Option<Value> {
    if !graph.nodes.iter().any(|n| finishing(&n.node_type)) {
        return None;
    }
    let after: Vec<_> = graph
        .nodes
        .iter()
        .filter(|n| n.node_type == "cuts.apply" || (n.node_type == "native.apply" && structural(source_type(graph, &n.id))))
        .map(|n| n.id.clone())
        .collect();
    (!after.is_empty()).then(|| json!({"after_nodes":after}))
}
impl StructureReview {
    pub fn new(graph: &Graph, value: &Value) -> Result<Self> {
        let after = value["after_nodes"]
            .as_array()
            .filter(|a| !a.is_empty() && a.len() <= graph.nodes.len())
            .ok_or_else(|| error("invalid_checkpoint", "structure_review.after_nodes", "Choose the structural apply steps to review"))?;
        if value.as_object().is_none_or(|o| o.len() != 1) {
            return Err(error("invalid_checkpoint", "structure_review", "Only after_nodes is accepted; approval is a separate action"));
        }
        let mut nodes = BTreeSet::new();
        for id in after {
            let id = id.as_str().ok_or_else(|| error("invalid_checkpoint", "after_nodes", "Expected step IDs"))?;
            let node = graph.nodes.iter().find(|n| n.id == id).ok_or_else(|| error("invalid_checkpoint", "after_nodes", "Unknown structural step"))?;
            if !matches!(node.node_type.as_str(), "native.apply" | "cuts.apply") || !nodes.insert(id.to_owned()) {
                return Err(error("invalid_checkpoint", "after_nodes", "Choose distinct applied timeline steps"));
            }
        }
        let after_nodes = nodes.clone();
        for _ in 0..graph.nodes.len() {
            let before = nodes.len();
            for edge in &graph.edges {
                if nodes.contains(&edge.to.node) {
                    nodes.insert(edge.from.node.clone());
                }
            }
            if nodes.len() == before {
                break;
            }
        }
        if recommendation(graph)
            .is_some_and(|r| r["after_nodes"].as_array().is_some_and(|after| after.iter().filter_map(Value::as_str).any(|id| !nodes.contains(id))))
        {
            return Err(error("invalid_checkpoint", "structure_review", "Include every structural apply step before finishing"));
        }
        if graph.nodes.iter().any(|n| nodes.contains(&n.id) && (finishing(&n.node_type) || matches!(n.node_type.as_str(), "graphic.place" | "export.apply"))) {
            return Err(error("invalid_checkpoint", "structure_review", "Finishing cannot be a prerequisite of structural review; reorder those steps"));
        }
        Ok(Self { after_nodes, nodes, approved: false })
    }
    pub fn ready(&self, snap: &Snapshot) -> bool {
        self.nodes.iter().all(|id| snap.run.states.get(id).is_some_and(|s| s.status == Status::Succeeded))
    }
    pub fn permits(&self, id: &str) -> bool {
        self.approved || self.nodes.contains(id)
    }
    pub fn validate(&self, snap: &Snapshot) -> Result<()> {
        let rebuilt = Self::new(&snap.graph, &json!({"after_nodes":self.after_nodes}))?;
        if rebuilt.nodes != self.nodes || (self.approved && !self.ready(snap)) {
            return Err(error("invalid_journal", "structure_review", "Structural checkpoint no longer matches the run"));
        }
        Ok(())
    }
}
