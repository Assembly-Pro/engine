//! Readable property paths on every layer kind: match ids and display names in any case/spacing,
//! `camera/zoom`, bare indexes, dotted effect ids, path tails (`fill/color`), group paths for the
//! group commands, `#hex` colours, and errors that list what is there.

use serde_json::{Value, json};

use crate::Session;

fn new(s: &mut Session, cmd: &str, p: Value) -> u64 {
    let r = s.execute(cmd, p).unwrap();
    r["layer"].as_u64().or_else(|| r.as_u64()).unwrap_or_else(|| s.state.selected_layers[0].0)
}

/// `prop.get` by path → the property's match id.
fn get(s: &mut Session, layer: u64, path: &str) -> String {
    let r = s.execute("prop.get", json!({"layer": layer, "path": path})).unwrap_or_else(|e| panic!("{path}: {e}"));
    r["match"].as_str().unwrap().to_string()
}

fn set(s: &mut Session, layer: u64, path: &str, v: Value) -> Value {
    s.execute("prop.set", json!({"layer": layer, "path": path, "value": v})).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn err(s: &mut Session, layer: u64, path: &str) -> String {
    s.execute("prop.get", json!({"layer": layer, "path": path})).unwrap_err().to_string()
}

fn session() -> Session {
    let mut s = Session::default();
    s.execute("comp.new", json!({"name": "P", "width": 200, "height": 100, "duration": 2})).unwrap();
    s
}

#[test]
fn transform_names_on_every_layer_kind() {
    let mut s = session();
    let kinds = [
        ("layer.newSolid", json!({"name": "S", "color": "#ff0000"})),
        ("layer.newText", json!({"text": "Hi"})),
        ("layer.newShape", json!({"kind": "rect"})),
        ("layer.newNull", json!({})),
        ("layer.newAdjustment", json!({})),
        ("layer.newPrimitive", json!({"kind": "cube"})),
    ];
    for (cmd, p) in kinds {
        let l = new(&mut s, cmd, p);
        for (path, m) in [
            ("transform/anchor", "anchor"),
            ("transform/anchorPoint", "anchor"),
            ("Transform/Anchor Point", "anchor"),
            ("transform/anchor_point", "anchor"),
            ("TRANSFORM/POSITION", "position"),
            ("transform.opacity", "opacity"),
            ("Opacity", "opacity"),
        ] {
            if cmd == "layer.newShape" && path == "Opacity" {
                continue; // ambiguous on shapes (layer, group and fill opacity): see below
            }
            assert_eq!(get(&mut s, l, path), m, "{cmd} {path}");
        }
        assert_eq!(set(&mut s, l, "transform/anchorPoint", json!([5, 6])), json!([5.0, 6.0, 0.0]), "{cmd}");
    }
    let cam = new(&mut s, "layer.newCamera", json!({}));
    for (path, m) in [
        ("transform/pointOfInterest", "poi"),
        ("transform/Point of Interest", "poi"),
        ("transform/poi", "poi"),
        ("camera/zoom", "zoom"),
        ("Camera Options/Zoom", "zoom"),
        ("cameraOptions/zoom", "zoom"),
        ("zoom", "zoom"),
        ("camera/focusDistance", "focusDistance"),
    ] {
        assert_eq!(get(&mut s, cam, path), m, "camera {path}");
    }
    set(&mut s, cam, "camera/zoom", json!(500));
    let light = new(&mut s, "layer.newLight", json!({"kind": "Spot"}));
    assert_eq!(get(&mut s, light, "transform/pointOfInterest"), "poi");
    assert_eq!(get(&mut s, light, "light/intensity"), "intensity");
    assert_eq!(set(&mut s, light, "light/color", json!("#00ff00")), json!([0.0, 1.0, 0.0, 1.0]));
}

#[test]
fn text_effects_masks_and_shapes() {
    let mut s = session();
    let t = new(&mut s, "layer.newText", json!({"text": "Hi"}));
    for path in ["text/sourceText", "Text/Source Text", "sourceText", "text/source_text"] {
        assert_eq!(get(&mut s, t, path), "sourceText", "{path}");
    }
    s.execute("prop.setExpression", json!({"layer": t, "path": "sourceText", "expression": "'x'"})).unwrap();

    // Effects: by instance name, display/param names, bare index, `#n`, dotted spec id.
    let sl = new(&mut s, "layer.newSolid", json!({"name": "Sky", "color": "#000000"}));
    s.execute("effect.apply", json!({"effect": "Gradient Ramp", "layers": [sl]})).unwrap();
    s.execute("effect.apply", json!({"effect": "Gaussian Blur", "layers": [sl]})).unwrap();
    for path in [
        "effects/Gradient Ramp/startColor",
        "effects/gradient ramp/Start Color",
        "effects/1/start_color",
        "effects/#1/startColor",
        "effects/ec.generate.gradientramp/startColor",
        "startColor",
    ] {
        assert_eq!(get(&mut s, sl, path), "startColor", "{path}");
    }
    assert_eq!(get(&mut s, sl, "effects/Gradient Ramp/Start of Ramp"), "start");
    assert_eq!(get(&mut s, sl, "effects/2/blurriness"), "blurriness");
    assert_eq!(get(&mut s, sl, "effects/ec.blur.gaussian/blurriness"), "blurriness");
    assert_eq!(set(&mut s, sl, "effects/Gradient Ramp/endColor", json!("#ff00ff")), json!([1.0, 0.0, 1.0, 1.0]));

    // Masks: `masks/1/path`, by name, `mask#1`.
    s.execute("layer.addMask", json!({"layer": sl, "shape": "rect", "rect": [0, 0, 50, 50]})).unwrap();
    for path in ["masks/1/path", "masks/Mask 1/Mask Path", "masks/mask#1/path", "masks/mask 1/maskPath", "mask/path"] {
        assert_eq!(get(&mut s, sl, path), "path", "{path}");
    }
    assert_eq!(get(&mut s, sl, "masks/1/feather"), "feather");

    // Shapes: tails reach into contents; ambiguous tails list the candidates.
    let sh = new(&mut s, "layer.newShape", json!({"kind": "rect", "fill": "#ffffff", "stroke": "#000000", "strokeWidth": 4}));
    assert_eq!(get(&mut s, sh, "fill/color"), "color");
    assert_eq!(get(&mut s, sh, "Fill 1/Color"), "color");
    assert_eq!(get(&mut s, sh, "stroke/width"), "width");
    assert_eq!(get(&mut s, sh, "stroke/Stroke Width"), "width");
    assert_eq!(get(&mut s, sh, "stroke/opacity"), "opacity");
    assert_eq!(get(&mut s, sh, "rect/size"), "size");
    assert_eq!(set(&mut s, sh, "fill/color", json!("#0000ff")), json!([0.0, 0.0, 1.0, 1.0]));
    let e = err(&mut s, sh, "color");
    assert!(e.contains("matches 2 properties"), "{e}");
    assert!(e.contains("contents/group/contents/fill/color") && e.contains("stroke/color"), "{e}");

    // Group commands take paths: an outline-only shape without a uid lookup.
    s.execute("prop.removeGroup", json!({"layer": sh, "path": "fill"})).unwrap();
    assert!(err(&mut s, sh, "fill/color").contains("no property"));
    assert_eq!(get(&mut s, sh, "stroke/color"), "color");
    s.execute("prop.renameGroup", json!({"layer": sh, "prop": "stroke", "name": "Outline"})).unwrap();
    assert_eq!(get(&mut s, sh, "Outline/width"), "width");
}

#[test]
fn old_paths_still_work_and_errors_list_names() {
    let mut s = session();
    let l = new(&mut s, "layer.newSolid", json!({"name": "A", "color": "#ffffff"}));
    s.execute("effect.apply", json!({"effect": "Gaussian Blur", "layers": [l]})).unwrap();
    let r = s.execute("layer.tree", json!({"layer": l})).unwrap();
    let uid = r["properties"]["children"].as_array().unwrap().iter().find(|c| c["match"] == "transform").unwrap()["children"][1]["uid"].as_u64().unwrap();
    // uid path, bare uid, `prop` uid, match ids and `#n`.
    for p in [json!({"path": format!("@{uid}")}), json!({"prop": uid}), json!({"path": "transform/position"}), json!({"path": "effects/#1/blurriness"})] {
        let mut q = p.clone();
        q["layer"] = json!(l);
        s.execute("prop.get", q).unwrap_or_else(|e| panic!("{p}: {e}"));
    }
    let e = err(&mut s, l, "transform/pointOfIntrest");
    assert!(e.contains("`pointOfIntrest`") && e.contains("anchor (Anchor Point)") && e.contains("opacity"), "{e}");
    let e = err(&mut s, l, "efects/1/blurriness");
    assert!(e.contains("transform") && e.contains("effects"), "{e}");
    let e = err(&mut s, l, "transform");
    assert!(e.contains("is a group") && e.contains("position"), "{e}");
    let e = err(&mut s, l, "effects/Gaussian Blur/radius");
    assert!(e.contains("blurriness"), "{e}");
}

#[test]
fn hex_colours_in_leaders_and_paint() {
    let mut s = session();
    s.execute("paint.options", json!({"color": "#ff0000", "background": "#0000ff"})).unwrap();
    assert_eq!(s.state.paint.color, [1.0, 0.0, 0.0, 1.0]);
    assert_eq!(s.state.paint.background, [0.0, 0.0, 1.0, 1.0]);
}

#[test]
fn group_commands_take_path_through_the_checked_channel() {
    let mut s = session();
    let r = s.execute_checked("layer.newShape", json!({"kind": "rect"})).unwrap();
    let l = r["layer"].as_u64().unwrap_or(s.state.selected_layers[0].0);
    s.execute_checked("prop.removeGroup", json!({"layer": l, "path": "fill"})).unwrap();
    assert!(err(&mut s, l, "fill/color").contains("fill"));
}

#[test]
fn duplicated_group_tail_is_ambiguous() {
    let mut s = session();
    let l = new(&mut s, "layer.newShape", json!({"kind": "rect", "fill": "#ffffff", "stroke": "#000000", "strokeWidth": 4}));
    s.execute("prop.duplicateGroup", json!({"layer": l, "prop": "stroke"})).unwrap();
    let e = err(&mut s, l, "stroke/width");
    assert!(e.contains("matches 2"), "{e}");
    assert_eq!(get(&mut s, l, "stroke#2/width"), "width");
}

#[test]
fn z_rotation_animator_index_and_leaf_errors() {
    let mut s = session();
    let l = new(&mut s, "layer.newText", json!({"text": "Hi"}));
    s.execute("layer.setSwitch", json!({"layers": [l], "switch": "threeD", "value": true})).unwrap();
    for p in ["transform/Z Rotation", "transform/zRotation", "transform/rotation"] {
        assert_eq!(get(&mut s, l, p), "rotation", "{p}");
    }
    s.execute("layer.addTextAnimator", json!({"layer": l, "properties": ["opacity"]})).unwrap();
    assert_eq!(get(&mut s, l, "text/animators/1/properties/opacity"), "opacity");
    let e = err(&mut s, l, "transform/position/x");
    assert!(e.contains("no parts"), "{e}");
    let e = s.execute_checked("paint.options", json!({"color": "red"})).unwrap_err().to_string();
    assert!(e.contains("not a colour"), "{e}");
}
