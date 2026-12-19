//! The demo lessons' shared visual language, as shorthand commands for the scene files
//! (`demo_scenes/scene-NN.json`). `demo.rs` expands each `kit.*` entry into ordinary motion
//! graphics commands before running a scene, so a built scene holds nothing special: every layer
//! and expression is one the user can open and change.
//!
//! The language (apps/editor/docs/motion-lessons-v2-pitch-20261103.md, section 3): **dotted line =
//! where it should go, dashed outline = what should be there, vermilion crosshair = where to grab.**
//! Hint layers are named `Hint ...`; they fade in at the freeze (`from`, seconds) and pulse.
//! `demo.light` turns their eye off when the lesson is solved (and back on when it is not).
//!
//! | Entry | Params | Builds |
//! |---|---|---|
//! | `kit.header` | `n`, `label` | the eyebrow: vermilion square + "01   LABEL" (JetBrains Mono) |
//! | `kit.payoff` | `line`, `pillar`, `at`? (6) | the product line + pillar label, fading in at `at` |
//! | `kit.dotted` | `name`, `vertices`, `from`, `color`?, `width`? | a dotted path (round dots) |
//! | `kit.ghost` | `name`, `kind` (ellipse/rect/rounded), `size`, `position`, `from`, `color`?, `width`?, `dash`?, `hideNear`?, `showNear`? | a dashed outline |
//! | `kit.grab` | `name`, `position`, `from` | the vermilion crosshair (ring + two bars) |
//! | `kit.hint` | `layers`, `from`, `opacity`?, `hideNear`?, `showNear`? | the hint behaviour on existing layers |
//!
//! `hideNear` / `showNear`: `{"layer": "Ball", "within": 40}`: the hint hides (or only shows)
//! while that layer's anchor is within `within` px of the hint's own position (live feedback,
//! never the verdict: only `demo.check` decides).

use serde_json::{Value, json};

/// The one accent and the stroke colour of hints (BRAND.md section 7).
pub const VERMILION: &str = "#FF5C38";
const PAPER: &str = "#FBFAF8";
const INK_INVERSE: [f64; 3] = [0.957, 0.949, 0.933];

fn op(id: &str, params: Value) -> Value {
    json!({"id": id, "params": params})
}

/// "Hint X" for "X"; names already starting with "Hint" stay.
fn hint_name(p: &Value) -> String {
    let n = p["name"].as_str().unwrap_or("hint");
    if n.starts_with("Hint") { n.to_string() } else { format!("Hint {n}") }
}

fn f(p: &Value, key: &str, default: f64) -> f64 {
    p[key].as_f64().unwrap_or(default)
}

/// The opacity expression of a hint: pulse, optionally hidden / shown near a layer.
fn hint_expression(p: &Value) -> String {
    let pulse = "value * (0.65 + 0.35 * Math.sin(time * 5))";
    let near = |cond: &Value, hide: bool| {
        let layer = cond["layer"].as_str().unwrap_or_default().replace('"', "");
        let within = cond["within"].as_f64().unwrap_or(40.0);
        let (yes, no) = if hide { ("0", pulse) } else { (pulse, "0") };
        format!(
            "var L = thisComp.layer(\"{layer}\");\nvar d = length(L.toComp(L.transform.anchorPoint), thisLayer.transform.position);\nd < {within} ? {yes} : {no}"
        )
    };
    if p["hideNear"].is_object() {
        near(&p["hideNear"], true)
    } else if p["showNear"].is_object() {
        near(&p["showNear"], false)
    } else {
        pulse.to_string()
    }
}

/// Fade-in keys at `from` (0 to `opacity` over 0.3 s) and the hint expression, on `layer`.
fn hint_behaviour(layer: &str, p: &Value, out: &mut Vec<Value>) {
    let from = f(p, "from", 0.0);
    let to = f(p, "opacity", 80.0);
    out.push(op("prop.addKey", json!({"layer": layer, "path": "transform/opacity", "time": from, "value": 0})));
    out.push(op("prop.addKey", json!({"layer": layer, "path": "transform/opacity", "time": from + 0.3, "value": to})));
    out.push(op("prop.setExpression", json!({"layer": layer, "path": "transform/opacity", "expression": hint_expression(p)})));
}

fn stroke(layer: &str, key: &str, value: Value) -> Value {
    op("prop.set", json!({"layer": layer, "path": format!("contents/group/contents/stroke/{key}"), "value": value}))
}

/// The commands `cmd` stands for: itself unless it is a `kit.*` entry.
pub fn expand(cmd: &Value) -> Vec<Value> {
    let p = &cmd["params"];
    let mut out = vec![];
    match cmd["id"].as_str().unwrap_or_default() {
        "kit.header" => {
            let n = p["n"].as_u64().unwrap_or(0);
            let label = p["label"].as_str().unwrap_or_default();
            out.push(op("layer.newShape", json!({"kind": "rect", "name": "Eyebrow mark", "size": [16, 16], "position": [104, 92], "fill": VERMILION})));
            out.push(op(
                "layer.newText",
                json!({"text": format!("{n:02}   {label}"), "name": "Eyebrow", "position": [128, 100], "size": 26, "font": "JetBrains Mono", "style": "Medium", "fill": INK_INVERSE, "tracking": 160, "justify": "left"}),
            ));
            out.push(op("prop.set", json!({"layer": "Eyebrow", "path": "transform/opacity", "value": 70})));
        }
        "kit.payoff" => {
            let at = f(p, "at", 6.0);
            let line = p["line"].as_str().unwrap_or_default();
            let pillar = p["pillar"].as_str().unwrap_or_default();
            out.push(op(
                "layer.newText",
                json!({"text": line, "name": "Headline", "position": [960, 250], "size": 92, "font": "Space Grotesk", "style": "Bold", "fill": [0.984, 0.98, 0.973], "tracking": -10, "justify": "center"}),
            ));
            out.push(op(
                "layer.newText",
                json!({"text": pillar, "name": "Pillar", "position": [960, 316], "size": 26, "font": "JetBrains Mono", "style": "Medium", "fill": [1.0, 0.361, 0.22], "tracking": 260, "justify": "center"}),
            ));
            for (layer, y) in [("Headline", 250.0), ("Pillar", 316.0)] {
                out.push(op("prop.addKey", json!({"layer": layer, "path": "transform/opacity", "time": at, "value": 0})));
                out.push(op("prop.addKey", json!({"layer": layer, "path": "transform/opacity", "time": at + 0.6, "value": 100})));
                out.push(op("prop.addKey", json!({"layer": layer, "path": "transform/position", "time": at, "value": [960, y + 24.0]})));
                out.push(op("prop.addKey", json!({"layer": layer, "path": "transform/position", "time": at + 0.6, "value": [960, y]})));
                out.push(op("prop.select", json!({"layer": layer, "path": "transform/position", "selectKeys": true})));
                out.push(op("keys.easyEase", json!({})));
            }
        }
        "kit.dotted" => {
            let name = hint_name(p);
            // A new path goes into the selected shape layer, so select none first.
            out.push(op("layer.select", json!({"layers": []})));
            out.push(op(
                "shape.newPath",
                json!({"name": name, "vertices": p["vertices"], "closed": false, "fill": false, "stroke": p["color"].as_str().unwrap_or(PAPER), "strokeWidth": f(p, "width", 6.0)}),
            ));
            out.push(stroke(&name, "cap", json!(2)));
            out.push(stroke(&name, "join", json!(2)));
            out.push(stroke(&name, "dashes/dash", json!(0.5)));
            out.push(stroke(&name, "dashes/gap", json!(f(p, "gap", 22.0))));
            hint_behaviour(&name, p, &mut out);
        }
        "kit.ghost" => {
            let name = hint_name(p);
            let dash = p["dash"].as_array().cloned().unwrap_or_else(|| vec![json!(10), json!(9)]);
            out.push(op(
                "layer.newShape",
                json!({"kind": p["kind"].as_str().unwrap_or("ellipse"), "name": name, "size": p["size"], "position": p["position"], "stroke": p["color"].as_str().unwrap_or(PAPER), "strokeWidth": f(p, "width", 4.0)}),
            ));
            out.push(op("prop.set", json!({"layer": name, "path": "contents/group/contents/fill/opacity", "value": 0})));
            if !dash.is_empty() {
                out.push(stroke(&name, "dashes/dash", dash.first().cloned().unwrap_or(json!(10))));
                out.push(stroke(&name, "dashes/gap", dash.get(1).cloned().unwrap_or(json!(9))));
            }
            hint_behaviour(&name, p, &mut out);
        }
        "kit.grab" => {
            let name = hint_name(p);
            let at = p["position"].as_array().cloned().unwrap_or_default();
            let (x, y) = (at.first().and_then(Value::as_f64).unwrap_or(0.0), at.get(1).and_then(Value::as_f64).unwrap_or(0.0));
            out.push(op(
                "layer.newShape",
                json!({"kind": "ellipse", "name": name, "size": [46, 46], "position": [x, y], "stroke": VERMILION, "strokeWidth": 4}),
            ));
            out.push(op("prop.set", json!({"layer": name, "path": "contents/group/contents/fill/opacity", "value": 0})));
            let mut layers = vec![name.clone()];
            for (suffix, size) in [("h", [76, 4]), ("v", [4, 76])] {
                let bar = format!("{name} {suffix}");
                out.push(op("layer.newShape", json!({"kind": "rect", "name": bar, "size": size, "position": [x, y], "fill": VERMILION})));
                layers.push(bar);
            }
            for l in &layers {
                hint_behaviour(l, &json!({"from": f(p, "from", 0.0), "opacity": 100}), &mut out);
            }
        }
        "kit.hint" => {
            let layers: Vec<String> = p["layers"].as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
            for l in &layers {
                hint_behaviour(l, p, &mut out);
            }
        }
        _ => out.push(cmd.clone()),
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kit_entries_expand_to_plain_commands() {
        let ghost = expand(
            &json!({"id": "kit.ghost", "params": {"name": "Ghost", "kind": "ellipse", "size": [76, 76], "position": [960, 678], "from": 1.6, "hideNear": {"layer": "Ball", "within": 40}}}),
        );
        assert!(ghost.iter().all(|c| !c["id"].as_str().unwrap().starts_with("kit.")));
        assert_eq!(ghost[0]["params"]["name"], "Hint Ghost");
        let expr = ghost.last().unwrap()["params"]["expression"].as_str().unwrap().to_string();
        assert!(expr.contains("thisComp.layer(\"Ball\")") && expr.contains("d < 40 ? 0 : value"), "{expr}");
        let other = json!({"id": "prop.set", "params": {}});
        assert_eq!(expand(&other), vec![other]);
    }
}
