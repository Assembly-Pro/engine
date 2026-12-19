//! Review modes (docs/framework-and-design-space.md, "Toolkit, graphics and the outside world", 2026-11-04). A run-level
//! mode (Careful / Normal / Overnight) and an optional per-step `review` (`now` / `end` / `auto`) decide when each review
//! point is shown. Both are optional graph fields (`review_mode`, `reviews`), so files without them keep today's behavior.
use super::{
    graph_definition::Graph,
    node_registry::{self, Grammar},
};
use serde::{Deserialize, Serialize};

/// When one step's review is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Review {
    /// Stop right there.
    Now,
    /// Collected into one review at the end, in run order.
    End,
    /// Approved and applied by the runner without stopping (a trusted step; never set by the AI planner).
    Auto,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Stop at every AI decision step, plus a final review; per-step trust (`end`, `auto`) is ignored.
    Careful,
    /// AI decision steps review now, plain tools collect into the end review; per-step settings are honored.
    #[default]
    Normal,
    /// Run straight through and review everything at the end (only `auto` steps skip it).
    Overnight,
}
/// Reusable designs are always reviewed, whatever the mode (graphic.create is built by the graphics lane).
const ALWAYS_REVIEWED: &[&str] = &["graphic.create"];
/// Only plain timeline edits may skip the stop; forms, cut lists, artifacts and exports always wait for a person.
const AUTO_ELIGIBLE: &[&str] = &["review.native", "native.apply"];

/// The tool a review point belongs to: walk upstream through review/apply plumbing to the step that made the proposal.
fn tool_of<'a>(graph: &'a Graph, id: &'a str) -> &'a str {
    let mut at = id;
    for _ in 0..graph.nodes.len() {
        let Some(node) = graph.nodes.iter().find(|n| n.id == at) else { break };
        if node_registry::contract(&node.node_type).is_none_or(|c| c.grammar != Grammar::Plumbing) {
            break;
        }
        let Some(edge) = graph.edges.iter().find(|e| e.to.node == at) else { break };
        at = &edge.from.node;
    }
    at
}
/// The effective review timing of a waiting review point `id`.
pub fn timing(graph: &Graph, id: &str) -> Review {
    let tool = tool_of(graph, id);
    let node_type = |id: &str| graph.nodes.iter().find(|n| n.id == id).map_or("", |n| n.node_type.as_str());
    let star = node_registry::contract(node_type(tool)).is_some_and(|c| c.ai_point.is_some());
    let explicit = graph.reviews.get(id).or_else(|| graph.reviews.get(tool)).copied();
    let mode = graph.review_mode.unwrap_or_default();
    let default = if star { Review::Now } else { Review::End };
    let timing = match mode {
        Mode::Careful => default,
        Mode::Normal => explicit.unwrap_or(default),
        Mode::Overnight => explicit.filter(|r| *r == Review::Auto).unwrap_or(Review::End),
    };
    if timing == Review::Auto && (ALWAYS_REVIEWED.contains(&node_type(tool)) || !AUTO_ELIGIBLE.contains(&node_type(id))) {
        return if mode == Mode::Overnight { Review::End } else { default };
    }
    timing
}
