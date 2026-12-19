//! Data-only starting graphs. Adapter availability always comes from the registry.
//! Gain intentionally requires an actual track and level before it can run.
//! Installed packs (`pack.rs`) add templates; a pack template with a bundled id replaces the bundled one.
use super::{graph_definition::Graph, pack};
use std::path::PathBuf;

/// The bundled templates plus those of the installed packs.
pub fn catalog() -> Result<Vec<Graph>, String> {
    with_packs(&pack::dirs())
}

/// The bundled templates plus those in `dirs`, in pack and file-name order.
pub fn with_packs(dirs: &[PathBuf]) -> Result<Vec<Graph>, String> {
    let mut out = bundled().map_err(|e| format!("bundled templates: {e}"))?;
    for path in pack::files(dirs, "templates", "json") {
        let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let graph: Graph = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        match out.iter_mut().find(|g| g.id == graph.id) {
            Some(slot) => *slot = graph,
            None => out.push(graph),
        }
    }
    Ok(out)
}

/// The templates built into the engine.
pub fn bundled() -> Result<Vec<Graph>, serde_json::Error> {
    [
        include_str!("templates/blank.json"),
        include_str!("templates/track-gain.json"),
        include_str!("templates/guided-composition.json"),
        include_str!("templates/recorded-lecture.json"),
        include_str!("templates/lecture-series.json"),
        include_str!("templates/lecture-band.json"),
        include_str!("templates/lecture-chapters.json"),
        include_str!("templates/teaser.json"),
        include_str!("templates/map.json"),
        include_str!("templates/footage-to-rough-cut.json"),
    ]
    .into_iter()
    .map(serde_json::from_str)
    .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn lecture_navigation_templates_compile_with_registered_ports() {
        let registry = super::super::node_registry::catalog();
        let templates = super::bundled().expect("bundled templates parse");
        for id in ["lecture-series", "lecture-band", "lecture-chapters"] {
            let mut graph = templates.iter().find(|graph| graph.id == id).expect("lecture template exists").clone();
            // Templates deliberately require the user to choose real input files.
            // Compilation checks the graph after those explicit selections exist.
            for node in &mut graph.nodes {
                for key in ["path", "transcript_path"] {
                    if node.settings.get(key).and_then(serde_json::Value::as_str) == Some("") {
                        node.settings[key] = serde_json::json!("/explicit/user-selected-input.json");
                    }
                }
            }
            graph.compile("navigation-template-check", &registry).expect("lecture template compiles");
        }
    }
}
