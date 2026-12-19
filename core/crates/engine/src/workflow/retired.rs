//! Retired step types: how `appa.workflow` files that name a removed tool keep loading.
//!
//! Versioning: the file format stays `version: 1`. Retiring a tool never changes the file shape, so every file that
//! loaded before still loads. [`migrate`] runs on every load (`graph_definition::parse` and the saved library):
//! - a retired id with a faithful replacement is rewritten in place (equivalent settings, same port names);
//! - one without stays exactly as written and reports its [`Retired::message`]: the library `load` op lists it under
//!   `retired_steps`, the `catalog` op lists every retired id under `retired`, and starting the workflow fails with
//!   the `retired_node_type` fault carrying the message. The workflow opens and says what happened; nothing is lost.
//!
//! Additive: append rows to [`RETIRED`], never edit or remove one. A row only takes effect once its id has left the
//! catalog, so a lane can list a tool here before (or in the same change as) removing it.
use super::{
    graph_definition::Graph,
    node_registry::{self, NodeType},
};
use serde_json::{Value, json};

pub struct Retired {
    pub id: &'static str,
    pub retired_on: &'static str,
    /// Shown on the step when it cannot be rewritten (and as the note when it is).
    pub message: &'static str,
    /// Faithful rewrite of node `i` in place: type, settings, and edges if port names change.
    pub migrate: Option<fn(&mut Graph, usize)>,
}

const BUGGIN_GG: &str = "This step was removed on 2026-11-04: Buggin/GG tools were retired.";
const ASSEMBLE: &str = "This step was removed on 2026-11-04: use Assemble sequence instead.";
const TEASER: &str = "This step was removed on 2026-11-04: the teaser choice screens were retired; build teasers with Pick moments and Assemble sequence.";

/// The one table of retired step types. Other retirements append here.
pub const RETIRED: &[Retired] = &[
    Retired {
        id: "cuts.suggest",
        retired_on: "2026-11-04",
        message: "Suggest cuts became Suggest cleanup cuts on 2026-11-04, set to use the saved analysis cuts.",
        migrate: Some(cuts_suggest),
    },
    Retired { id: "buggin.setup.plan", retired_on: "2026-11-04", message: BUGGIN_GG, migrate: None },
    Retired { id: "buggin.target", retired_on: "2026-11-04", message: BUGGIN_GG, migrate: None },
    Retired { id: "buggin.prepare", retired_on: "2026-11-04", message: BUGGIN_GG, migrate: None },
    Retired { id: "gg.setup.plan", retired_on: "2026-11-04", message: BUGGIN_GG, migrate: None },
    Retired { id: "gg.target", retired_on: "2026-11-04", message: BUGGIN_GG, migrate: None },
    Retired { id: "gg.prepare", retired_on: "2026-11-04", message: BUGGIN_GG, migrate: None },
    // roughcut.plan maps 1:1. assembly.plan and montage.plan read their content from retired teaser screens and the
    // retired montage-plan file at run time, so nothing in the file carries over: they load and say so.
    Retired { id: "roughcut.plan", retired_on: "2026-11-04", message: ASSEMBLE, migrate: Some(roughcut_plan) },
    Retired { id: "assembly.plan", retired_on: "2026-11-04", message: ASSEMBLE, migrate: None },
    Retired { id: "montage.plan", retired_on: "2026-11-04", message: ASSEMBLE, migrate: None },
    Retired { id: "teaser.brief", retired_on: "2026-11-04", message: TEASER, migrate: None },
    Retired { id: "teaser.hooks", retired_on: "2026-11-04", message: TEASER, migrate: None },
    Retired { id: "teaser.story", retired_on: "2026-11-04", message: TEASER, migrate: None },
    Retired { id: "teaser.visuals", retired_on: "2026-11-04", message: TEASER, migrate: None },
    Retired { id: "teaser.music", retired_on: "2026-11-04", message: TEASER, migrate: None },
];

/// The retirement row for `id`, if the id is retired and no longer in `registry`.
pub fn find(id: &str, registry: &[NodeType]) -> Option<&'static Retired> {
    if registry.iter().any(|t| t.id == id) {
        return None;
    }
    RETIRED.iter().find(|r| r.id == id)
}

/// Rewrite every retired step that has a faithful replacement. Others are left exactly as written.
pub fn migrate(graph: &mut Graph) {
    let registry = node_registry::catalog();
    for i in 0..graph.nodes.len() {
        if let Some(rewrite) = find(&graph.nodes[i].node_type, &registry).and_then(|r| r.migrate) {
            rewrite(graph, i);
        }
    }
}

/// The steps still naming a retired tool, with the message to show on each.
pub fn notices(graph: &Graph) -> Vec<Value> {
    let registry = node_registry::catalog();
    graph
        .nodes
        .iter()
        .filter_map(|n| find(&n.node_type, &registry).map(|r| json!({"node":n.id,"type":n.node_type,"retired_on":r.retired_on,"message":r.message})))
        .collect()
}

/// Every retired id no longer in the catalog, for the `catalog` op.
pub fn view() -> Vec<Value> {
    let registry = node_registry::catalog();
    RETIRED
        .iter()
        .filter(|r| find(r.id, &registry).is_some())
        .map(|r| json!({"id":r.id,"retired_on":r.retired_on,"message":r.message,"migrated":r.migrate.is_some()}))
        .collect()
}

/// `cuts.suggest` -> `cleanup.suggest` with only the saved analysis cuts on: the same output, ports and settings.
fn cuts_suggest(graph: &mut Graph, i: usize) {
    let node = &mut graph.nodes[i];
    let mut settings = json!({"saved_cuts":true,"cut_pauses":false,"cut_fillers":false,"cut_repeats":false,"cut_restarts":false});
    for key in ["include_pacing", "max_duration_seconds"] {
        if let Some(value) = node.settings.get(key) {
            settings[key] = value.clone();
        }
    }
    node.node_type = "cleanup.suggest".into();
    node.type_version = "1".into();
    node.settings = settings;
}

/// `roughcut.plan` -> `assemble.sequence`: the same ports (project, paper_edit, sync_map) and no settings.
fn roughcut_plan(graph: &mut Graph, i: usize) {
    let node = &mut graph.nodes[i];
    node.node_type = "assemble.sequence".into();
    node.type_version = "1".into();
    node.settings = json!({});
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflow::graph_definition::parse;

    fn graph(nodes: Value, edges: Value) -> Value {
        json!({"format":"appa.workflow","version":1,"id":"old","name":"Old file","nodes":nodes,"edges":edges,"outputs":[]})
    }
    fn node(id: &str, ty: &str, settings: Value) -> Value {
        json!({"id":id,"type":ty,"type_version":"1","settings":settings,"skills":[]})
    }

    #[test]
    fn cuts_suggest_loads_as_cleanup_with_saved_cuts_and_compiles() {
        let file = graph(
            json!([
                node("source", "episode.context", json!({})),
                node("suggest", "cuts.suggest", json!({"include_pacing":true,"max_duration_seconds":120})),
                node("review", "review.cuts", json!({})),
                node("project", "project.context", json!({})),
                node("prior", "cuts.version", json!({"sequence":0})),
            ]),
            json!([
                {"from":{"node":"source","port":"context"},"to":{"node":"suggest","port":"context"}},
                {"from":{"node":"suggest","port":"suggestions"},"to":{"node":"review","port":"suggestions"}},
                {"from":{"node":"project","port":"project"},"to":{"node":"prior","port":"project"}},
                {"from":{"node":"prior","port":"history"},"to":{"node":"suggest","port":"history"}},
            ]),
        );
        let g = parse(&file).unwrap();
        let step = &g.nodes[1];
        assert_eq!(step.node_type, "cleanup.suggest");
        assert_eq!(
            step.settings,
            json!({"saved_cuts":true,"include_pacing":true,"max_duration_seconds":120,"cut_pauses":false,"cut_fillers":false,"cut_repeats":false,"cut_restarts":false})
        );
        assert!(notices(&g).is_empty());
        g.compile("p", &node_registry::catalog()).expect("migrated file compiles with the same edges");
        assert_eq!(parse(&serde_json::to_value(&g).unwrap()).unwrap(), g, "migration is stable");
    }

    #[test]
    fn retired_tools_without_a_replacement_still_load_and_say_why() {
        let file = graph(json!([node("project", "project.context", json!({})), node("prep", "buggin.prepare", json!({}))]), json!([]));
        let g = parse(&file).expect("a file naming a retired tool still loads");
        assert_eq!(g.nodes[1].node_type, "buggin.prepare", "kept exactly as written");
        let shown = notices(&g);
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0]["node"], "prep");
        assert_eq!(shown[0]["message"], BUGGIN_GG);
        let fault = g.compile("p", &node_registry::catalog()).unwrap_err();
        assert_eq!((fault.code.as_str(), fault.message.as_str()), ("retired_node_type", BUGGIN_GG));
        assert!(view().iter().any(|r| r["id"] == "gg.target"));
    }

    #[test]
    fn roughcut_plan_loads_as_assemble_sequence_with_the_same_edges() {
        let file = graph(
            json!([
                node("project", "project.context", json!({})),
                node("log", "footage.log", json!({})),
                node("cut", "roughcut.plan", json!({})),
                node("old", "assembly.plan", json!({})),
            ]),
            json!([
                {"from":{"node":"project","port":"project"},"to":{"node":"cut","port":"project"}},
                {"from":{"node":"log","port":"sync_map"},"to":{"node":"cut","port":"sync_map"}},
            ]),
        );
        let g = parse(&file).unwrap();
        assert_eq!((g.nodes[2].node_type.as_str(), &g.nodes[2].settings), ("assemble.sequence", &json!({})));
        assert_eq!(g.nodes[3].node_type, "assembly.plan", "no faithful rewrite: kept as written");
        assert_eq!(notices(&g).len(), 1);
        assert_eq!(parse(&serde_json::to_value(&g).unwrap()).unwrap(), g, "migration is stable");
    }
}
