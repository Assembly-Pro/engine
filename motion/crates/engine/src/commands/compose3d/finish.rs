//! Finish (lane: finishing): one adjustment layer on top of a comp with a subtle grade, bloom and
//! grain. It sits above every layer, so it finishes 3D Scene layers and 2D layers together (an
//! industry-standard adjustment layer; each effect stays editable or removable).

use serde_json::{Value, json};

use crate::commands::{CommandSpec, comp_id, has_comp};
use crate::{Result, Session, cmd};

/// (effect, [(parameter, value)]): subtle on purpose, a starting point to tune.
const FINISH: &[(&str, &[(&str, f64)])] = &[
    ("ec.color.lumetri", &[("basicCorrection/tone/contrast", 8.0), ("basicCorrection/saturation", 104.0)]),
    ("ec.stylize.glow", &[("threshold", 95.0), ("radius", 30.0), ("intensity", 0.25)]),
    ("ec.noise.addgrain", &[("tweaking/intensity", 0.15), ("tweaking/size", 1.0)]),
];

fn new_finish(s: &mut Session, p: &Value) -> Result<Value> {
    let comp = comp_id(s, p)?.0;
    let name = p.get("name").and_then(Value::as_str).unwrap_or("Finish");
    // Nothing selected: the new layer goes on top of the comp.
    s.state.selected_layers.clear();
    let mut steps = vec![json!({"command": "layer.newAdjustment", "params": {"comp": comp, "name": name}})];
    for (i, (effect, params)) in FINISH.iter().enumerate() {
        steps.push(json!({"command": "effect.apply", "params": {"comp": comp, "layers": ["$1.layer"], "effect": effect}}));
        for (k, v) in *params {
            let path = format!("effects/#{}/{k}", i + 1);
            steps.push(json!({"command": "prop.set", "params": {"comp": comp, "layer": "$1.layer", "path": path, "value": v}}));
        }
    }
    let r = s.execute("engine.batch", json!({"steps": steps, "label": "New Finish Layer"}))?;
    Ok(json!({"layer": r["results"][0]["layer"]}))
}

pub(super) fn specs() -> Vec<CommandSpec> {
    vec![cmd!(
        "layer.newFinish",
        "Finish",
        // ponytail: no menu entry yet (menus.rs is outside this lane); reachable by id (assistant, control, graphic command).
        [],
        None,
        "{comp?, name? (default Finish)} → {layer}: adjustment layer on top with a subtle grade (Lumetri), bloom (Glow) and grain (Add Grain) over every layer below, 3D Scene layers included",
        has_comp,
        new_finish
    )]
}

#[cfg(test)]
mod tests {
    use assembly_motion_render::RenderOpts;
    use assembly_motion_time::Tick;
    use serde_json::json;

    use crate::Session;

    #[test]
    fn finish_is_one_subtle_adjustment_layer_on_top() {
        let mut s = Session::default();
        assert!(s.execute("layer.newFinish", json!({})).is_err(), "no comp");
        s.execute("comp.new", json!({"name": "C", "width": 64, "height": 36})).unwrap();
        s.execute("layer.newSolid", json!({"name": "Grey", "color": "#808080"})).unwrap();
        s.execute("layer.newSolid", json!({"name": "Top", "color": "#3366cc", "width": 32, "height": 36})).unwrap();
        // The bottom layer is selected: Finish still goes on top of everything.
        s.execute("layer.select", json!({"layers": ["Grey"]})).unwrap();
        let cid = s.active_comp_id().unwrap();
        let before = s.render(cid, Tick::ZERO, RenderOpts::default());
        let undo = s.history.undo.len();
        let lid = s.execute_checked("layer.newFinish", json!({})).unwrap()["layer"].as_u64().unwrap();
        assert_eq!(s.history.undo.len(), undo + 1, "one undo step");
        let comp = s.active_comp().unwrap();
        let top = &comp.layers[0];
        assert_eq!((top.id.0, top.name.as_str(), top.switches.adjustment), (lid, "Finish", true));
        let fx: Vec<_> = top.effects().unwrap().groups().map(|g| g.match_id.clone()).collect();
        assert_eq!(fx, ["ec.color.lumetri", "ec.stylize.glow", "ec.noise.addgrain"]);
        assert_eq!(top.props.prop("effects/#2/threshold").unwrap().value.as_f64(), 95.0);
        // Visible but subtle.
        let after = s.render(cid, Tick::ZERO, RenderOpts::default());
        let n = before.data.len() as f32 * 3.0;
        let diff: f32 = before.data.iter().zip(&after.data).map(|(a, b)| (0..3).map(|c| (a[c] - b[c]).abs()).sum::<f32>()).sum::<f32>() / n;
        assert!(diff > 0.002 && diff < 0.08, "mean change {diff}");
        assert!(s.undo());
        assert_eq!(s.active_comp().unwrap().layers.len(), 2);
    }
}
