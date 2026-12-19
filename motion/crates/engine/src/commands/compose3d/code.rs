//! Layer ▸ New ▸ Code: a comp-sized layer whose pixels a script draws (the host runs it; in
//! Assembly Pro the sandboxed script helper, see Assembly Pro Engine `compose3d.addCodeLayer`).

use assembly_motion_project::code::{CodeLayer, MIN_WHY_CHARS};
use assembly_motion_project::{LayerSource, build};
use serde_json::{Value, json};

use crate::commands::layer::insert_layer;
use crate::commands::{CommandSpec, bad, comp_id, has_comp, str_p};
use crate::{EngineError, Result, Session, cmd};

/// Longest script accepted (bytes).
pub const MAX_CODE_BYTES: usize = 1_000_000;

fn new_code(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "layer.newCode";
    let cid = comp_id(s, p)?;
    let code = str_p(p, "code").filter(|c| !c.trim().is_empty()).ok_or_else(|| bad(CMD, "`code` must be the script (an ES module with render(frame, ctx))"))?;
    if code.len() > MAX_CODE_BYTES {
        return Err(bad(CMD, "code exceeds 1 MB"));
    }
    let comp = s.project.comp(cid).ok_or(EngineError::NoComp)?.clone();
    // Engine-first rule (Assembly Pro): code only for what layers, animators and effects can't do, with the reason.
    let why = str_p(p, "why").map(str::trim).filter(|w| w.chars().count() >= MIN_WHY_CHARS).ok_or_else(|| {
        bad(CMD, "`why` must say what the layers, text/shape animators and effects can't do here (code layers are for what they can't express)")
    })?;
    let name = str_p(p, "name").map(str::trim).filter(|n| !n.is_empty()).unwrap_or("Code").to_string();
    let mut layer = CodeLayer::new(code);
    layer.why = why.to_string();
    let source = LayerSource::Code(Box::new(layer));
    let id = s.edit("New Code Layer", None, |proj, st| {
        let l = build::layer(proj, &comp, &name, source, (comp.width, comp.height), None);
        insert_layer(proj, st, cid, l)
    })?;
    Ok(json!({"layer": id.0}))
}

pub(super) fn specs() -> Vec<CommandSpec> {
    vec![cmd!(
        "layer.newCode",
        "Code Layer",
        [],
        None,
        "{code: ES module script (render(frame, ctx) draws a 2D canvas or Three.js; CLIP-CONTRACT.md), why: what the layers and effects can't do here (required, a few words), name?, comp?} a comp-sized, transparent layer the host renders every frame; returns layer",
        has_comp,
        new_code
    )]
}

#[cfg(test)]
mod tests {
    use assembly_motion_project::LayerSource;
    use serde_json::json;

    use crate::Session;

    #[test]
    fn new_code_adds_a_comp_sized_code_layer_with_one_undo() {
        let mut s = Session::new();
        s.execute("comp.new", json!({"name": "C", "width": 320, "height": 180})).unwrap();
        let why = "a flock of 2000 boids";
        let layer = s.execute("layer.newCode", json!({"code": "export function render() {}", "name": "Dots", "why": why})).unwrap()["layer"].as_u64().unwrap();
        let comp = s.project.comp(s.state.active_comp.unwrap()).unwrap();
        let l = comp.layers.iter().find(|l| l.id.0 == layer).unwrap();
        assert_eq!(l.name, "Dots");
        let LayerSource::Code(c) = &l.source else { panic!("not a code layer") };
        assert_eq!((c.code.as_str(), c.why.as_str()), ("export function render() {}", why));
        assert_eq!(assembly_motion_render::source_size(&s.project, l), (320, 180));
        let code = "export function render() {}";
        for bad in [
            json!({"why": why}),
            json!({"code": "  ", "why": why}),
            json!({"code": 3, "why": why}),
            json!({"code": "x".repeat(super::MAX_CODE_BYTES + 1), "why": why}),
            // Engine-first: no reason, or a token one, is refused.
            json!({"code": code}),
            json!({"code": code, "why": "   because   "}),
            json!({"code": code, "why": 7}),
        ] {
            assert!(s.execute("layer.newCode", bad).is_err());
        }
        s.execute("edit.undo", json!({})).unwrap();
        assert!(s.project.comp(s.state.active_comp.unwrap()).unwrap().layers.iter().all(|l| l.id.0 != layer));
    }
}
