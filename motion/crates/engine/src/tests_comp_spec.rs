//! Comp specs: one document in, the same composition out (Assembly Pro Engine `docs/comp-spec.md`).
use super::*;
use crate::Session;
use assembly_motion_render::{NoFootage, RenderOpts, Renderer};

fn scene_ref(c: &str, l: &Layer) -> J {
    json!({"comp": c, "layer": l.name})
}

/// The scene document a reference names, read from `p`.
fn scenes(p: &Project) -> impl Fn(&J) -> Option<Arc<J>> + '_ {
    move |r: &J| {
        let c = p.find_by_name(r["comp"].as_str()?)?.as_comp()?;
        match &c.layer_by_name(r["layer"].as_str()?)?.source {
            LayerSource::Scene3d(s) => Some(s.scene.clone()),
            _ => None,
        }
    }
}

fn frames(p: &Project, root: ItemId) -> Vec<Vec<[f32; 4]>> {
    let c = p.comp(root).unwrap();
    let r = Renderer::new(p, &NoFootage, RenderOpts { scale: 0.25, ..Default::default() });
    (0..5).map(|i| r.comp_frame(root, Tick(c.duration.0 * i / 5)).data).collect()
}

/// toSpec → fromSpec: onto the old project it rebuilds it exactly; fresh, it renders the same
/// pixels and writes the same spec back.
fn round_trip(p: &Project, root: ItemId, fresh_pixels: bool) -> J {
    let spec = to_spec(p, root, &scene_ref).unwrap();
    let (same_p, r) = from_spec(&spec, Some((p, root)), &scenes(p)).unwrap();
    assert_eq!(r, root);
    if same_p != *p {
        let (a, b) = (same_p.to_json(), p.to_json());
        if let Ok(d) = std::env::var("EC_COMP_SPEC_DIFF") {
            std::fs::write(format!("{d}/a.json"), &a).unwrap();
            std::fs::write(format!("{d}/b.json"), &b).unwrap();
        }
        let at = a.chars().zip(b.chars()).position(|(x, y)| x != y).unwrap_or(0);
        panic!(
            "rebuilt project differs at {at}:\n{}\n---\n{}",
            &a[at.saturating_sub(600)..(at + 300).min(a.len())],
            &b[at.saturating_sub(600)..(at + 300).min(b.len())]
        );
    }
    let (fresh, fr) = from_spec(&spec, None, &scenes(p)).unwrap();
    assert_eq!(to_spec(&fresh, fr, &scene_ref).unwrap(), spec, "a fresh build writes the same spec");
    // Grain, wiggles and dissolves are seeded by layer ids and uids, which only a build onto the
    // source graphic keeps (that build is the project itself, so its pixels are equal).
    if fresh_pixels {
        assert!(frames(&fresh, fr) == frames(p, root), "pixel-equal stills");
    }
    spec
}

fn id(v: serde_json::Value) -> u64 {
    v["layer"].as_u64().unwrap()
}

fn built() -> (Session, ItemId) {
    let mut s = Session::new();
    s.execute("comp.new", json!({"name": "Main", "width": 640, "height": 360, "duration": 3})).unwrap();
    let root = s.active_comp_id().unwrap();
    let scene = id(s.execute("layer.newScene3d", json!({"scene": {"version": 2, "source": {"embedded": {"code": "x"}}}})).unwrap());
    let sky = id(s.execute("layer.newSolid", json!({"name": "Sky", "color": "#f2a65a", "width": 640, "height": 360})).unwrap());
    s.execute("effect.apply", json!({"effect": "Gradient Ramp", "layers": [sky]})).unwrap();
    s.execute("prop.set", json!({"layer": sky, "path": "effects/#1/startColor", "value": "#33407a"})).unwrap();
    s.execute("effect.apply", json!({"effect": "Gaussian Blur", "layers": [sky]})).unwrap();
    s.execute("effect.apply", json!({"effect": "Gaussian Blur", "layers": [sky]})).unwrap();
    let sun =
        id(s.execute("layer.newShape", json!({"kind": "ellipse", "size": [120, 120], "position": [320, 200], "fill": "#ffe2a8", "name": "Sun"})).unwrap());
    let ring = id(s
        .execute("layer.newShape", json!({"kind": "rect", "size": [200, 100], "position": [320, 180], "stroke": "#ffffff", "strokeWidth": 6, "name": "Ring"}))
        .unwrap());
    s.execute("prop.addKey", json!({"layer": ring, "path": "transform/scale", "time": 0.2, "value": [50, 50]})).unwrap();
    s.execute("prop.addKey", json!({"layer": ring, "path": "transform/scale", "time": 1.1, "value": [100, 100]})).unwrap();
    s.execute("keys.selectAll", json!({"layers": [ring]})).unwrap();
    s.execute("keys.easyEase", json!({})).unwrap();
    s.execute("prop.addKey", json!({"layer": ring, "path": "transform/opacity", "time": 0, "value": 0})).unwrap();
    s.execute("prop.addKey", json!({"layer": ring, "path": "transform/opacity", "time": 0.5, "value": 100})).unwrap();
    let title = id(s
        .execute("layer.newText", json!({"text": "Hello", "position": [80, 300], "size": 40, "fill": "#1f1a16", "font": "DM Sans", "style": "Bold"}))
        .unwrap());
    s.execute("prop.setExpression", json!({"layer": title, "path": "transform/rotation", "expression": "time * 10"})).unwrap();
    s.execute("layer.addMask", json!({"layer": sky, "shape": "ellipse", "rect": [40, 40, 300, 200]})).unwrap();
    s.execute("layer.setParent", json!({"layers": [title], "parent": sun})).unwrap();
    s.execute("layer.setTrackMatte", json!({"layer": ring, "matte": sun})).unwrap();
    s.execute("layer.timing", json!({"layers": [sun], "in": 0.5, "out": 2.5})).unwrap();
    s.execute("layer.newNull", json!({})).unwrap();
    s.execute("layer.scene3d.useCompCamera", json!({"layer": scene, "on": true})).unwrap();
    // A precomp.
    let card =
        id(s.execute("layer.newShape", json!({"kind": "rounded", "size": [200, 120], "position": [320, 180], "fill": "#17171b", "name": "Card"})).unwrap());
    let label = id(s.execute("layer.newText", json!({"text": "48 MP", "position": [320, 190], "size": 30})).unwrap());
    let pre = s.execute("layer.precompose", json!({"layers": [card, label], "name": "Spec card", "mode": "move"})).unwrap();
    s.execute("layer.setSwitch", json!({"layers": [pre["layer"]], "switch": "threeD", "value": true})).unwrap();
    (s, root)
}

#[test]
fn a_command_built_comp_round_trips_exactly() {
    let (s, root) = built();
    let spec = round_trip(&s.project, root, true);
    let main = &spec["comps"]["Main"];
    let layer = |n: &str| main["layers"].as_array().unwrap().iter().find(|l| l["name"] == n).unwrap().clone();
    // Readable: kinds, names, hex colors, eases, effects by name, references by name.
    assert_eq!(layer("Sun")["shape"][0]["group"]["contents"][1]["fill"]["color"], "#ffe2a8");
    assert_eq!(layer("Ring")["scale"]["keys"][0], json!([0.2002, [50.0, 50.0], "ease"]));
    assert_eq!(layer("Ring")["track_matte"]["layer"], "Sun");
    assert_eq!(layer("Hello")["parent"], "Sun");
    assert_eq!(layer("Hello")["text"]["fill"], "#1f1a16");
    assert_eq!(layer("Hello")["rotation"]["expr"], "time * 10");
    assert_eq!(layer("Sky")["effects"][0]["Gradient Ramp"]["startColor"], "#33407a");
    assert!(layer("Sky")["effects"][2].get("Gaussian Blur").is_some());
    assert_eq!(layer("Spec card")["comp"], "Spec card");
    assert!(spec["comps"]["Spec card"]["layers"].as_array().is_some_and(|l| l.len() == 2));
    let raw = s.project.to_json_compact().len();
    let small = spec.to_string().len();
    assert!(small * 8 < raw, "spec {small} B vs project {raw} B");
}

#[test]
fn shape_groups_text_animators_and_more_round_trip() {
    let mut s = Session::new();
    s.execute("comp.new", json!({"name": "Shapes", "width": 400, "height": 400, "duration": 2, "frameRate": 29.97})).unwrap();
    let root = s.active_comp_id().unwrap();
    let sh = id(s.execute("layer.newShape", json!({"kind": "none", "name": "Parts"})).unwrap());
    for kind in ["group", "polygon", "star", "trim", "repeater", "stroke", "gfill", "wiggle"] {
        s.execute("layer.addShapeItem", json!({"layer": sh, "kind": kind})).unwrap();
    }
    s.execute("shape.newPath", json!({"layer": sh, "vertices": [[0, 0], [100, 30], [40, 90]], "closed": true, "fill": "#3a2747", "space": "comp"})).unwrap();
    let t = id(s.execute("layer.newText", json!({"text": "Ripple"})).unwrap());
    s.execute("layer.addTextAnimator", json!({"layer": t, "properties": ["position", "fillColor"]})).unwrap();
    s.execute("layer.addTextSelector", json!({"layer": t, "kind": "wiggly"})).unwrap();
    s.execute("layer.newCamera", json!({})).unwrap();
    s.execute("layer.newLight", json!({"kind": "spot"})).unwrap();
    let a = id(s.execute("layer.newAdjustment", json!({})).unwrap());
    s.execute("effect.apply", json!({"effect": "Glow", "layers": [a]})).unwrap();
    s.execute("layer.setBlendMode", json!({"layers": [t], "mode": "Screen"})).unwrap();
    round_trip(&s.project, root, false);
}

/// Applying a spec to the project it came from changes only what differs: one edited layer,
/// every other layer (ids and property uids) untouched.
#[test]
fn applying_an_edited_spec_changes_only_what_differs() {
    let (s, root) = built();
    let p = &s.project;
    let mut spec = to_spec(p, root, &scene_ref).unwrap();
    let layers = spec["comps"]["Main"]["layers"].as_array_mut().unwrap();
    let sun = layers.iter_mut().find(|l| l["name"] == "Sun").unwrap();
    sun["position"] = json!([300, 150]);
    sun["shape"][0]["group"]["contents"][1]["fill"]["color"] = json!("#ff0000");
    let (q, _) = from_spec(&spec, Some((p, root)), &scenes(p)).unwrap();
    let (old, new) = (p.comp(root).unwrap(), q.comp(root).unwrap());
    for (a, b) in old.layers.iter().zip(&new.layers) {
        assert_eq!(a.id, b.id);
        assert_eq!(a == b, a.name != "Sun", "{}", a.name);
    }
    let sun = new.layer_by_name("Sun").unwrap();
    assert_eq!(sun.props.prop("transform/position").unwrap().value, Value::Vec3([300.0, 150.0, 0.0]));
    assert_eq!(sun.props.prop("transform/position").unwrap().uid, old.layer_by_name("Sun").unwrap().props.prop("transform/position").unwrap().uid);
    // Every other composition is untouched too.
    assert!(p.items.iter().filter(|(i, _)| **i != root).all(|(i, it)| q.item(*i) == Some(it)));
}

#[test]
fn merge_patches_layers_by_name() {
    let (s, root) = built();
    let p = &s.project;
    let mut spec = to_spec(p, root, &scene_ref).unwrap();
    merge(
        &mut spec,
        &json!({"comps": {"Main": {"background": "#102030", "layers": [
            {"name": "Sun", "opacity": 50},
            {"name": "Ring", "delete": true},
            {"name": "Caption", "text": {"text": "New", "size": 30, "fill": "#ffffff"}, "position": [20, 40], "opacity": {"keys": [[0, 0], [0.4, 100, "ease"]]}}
        ]}}}),
    )
    .unwrap();
    let (q, _) = from_spec(&spec, Some((p, root)), &scenes(p)).unwrap();
    let c = q.comp(root).unwrap();
    assert_eq!(c.layers[0].name, "Caption", "new layers go on top");
    assert!(c.layer_by_name("Ring").is_none());
    assert_eq!(c.layer_by_name("Sun").unwrap().props.prop("transform/opacity").unwrap().value, Value::Scalar(50.0));
    let cap = c.layer_by_name("Caption").unwrap();
    assert_eq!(cap.props.prop("transform/opacity").unwrap().keys.len(), 2);
    assert_eq!(cap.props.prop("text/sourceText").unwrap().value.as_text().unwrap().text, "New");
    assert_eq!(c.background, [16.0 / 255.0, 32.0 / 255.0, 48.0 / 255.0]);
}

/// Frame times that aren't short decimals are written as exact fractions and read back.
#[test]
fn times_are_short_decimals_or_exact_fractions() {
    let frame = |n: i64, r: FrameRate| Tick::from_rational(n * r.den, 1, r.num);
    assert_eq!(secs(frame(15, FrameRate::FPS_30)), json!(0.5));
    assert_eq!(secs(frame(535, FrameRate::FPS_30)), json!("107/6"));
    assert_eq!(secs(frame(1, FrameRate::FPS_29_97)), json!("1001/30000"));
    for t in [frame(535, FrameRate::FPS_30), frame(7, FrameRate::FPS_29_97), Tick(-12345)] {
        assert_eq!(tick(&secs(t)).unwrap(), t);
    }
    assert_eq!(tick(&json!(17.833333333333332)).unwrap(), frame(535, FrameRate::FPS_30), "old specs still load");
}

/// A misspelled layer or composition name is an error, not a new layer or comp.
#[test]
fn merge_refuses_names_it_cannot_match() {
    let (s, root) = built();
    let spec = to_spec(&s.project, root, &scene_ref).unwrap();
    for patch in [
        json!({"comps": {"Main": {"layers": [{"name": "Snu", "opacity": 50}]}}}),
        json!({"comps": {"Main": {"layers": [{"name": "Snu", "delete": true}]}}}),
        json!({"comps": {"Mian": {"background": "#000000"}}}),
    ] {
        let err = merge(&mut spec.clone(), &patch).unwrap_err();
        assert!(err.contains("to merge into"), "{err}");
    }
}

/// A spec written by hand (an agent) builds in one go: kinds, names, eases, effects by name,
/// display-name property paths.
#[test]
fn a_hand_written_spec_builds() {
    let spec = json!({"root": "Lower third", "comps": {"Lower third": {"size": [1920, 1080], "fps": 30, "duration": 5, "layers": [
        {"name": "Name", "text": {"text": "Ada Lovelace", "font": "DM Sans", "style": "Bold", "size": 64, "fill": "#ffffff"}, "position": [160, 900],
         "opacity": {"keys": [[0, 0], [0.4, 100, "ease"]]}, "parent": "Bar"},
        {"name": "Bar", "shape": [{"rect": {"size": [600, 120], "roundness": 12}}, {"fill": {"color": "#17171b"}}], "Anchor Point": [-300, 0], "position": [160, 900],
         "scale": {"keys": [[0, [0, 100]], [0.5, [100, 100], "ease"]]}, "effects": [{"Drop Shadow": {"distance": 8}}], "in": 0.1},
        {"name": "Bg", "solid": {"color": "#000000", "size": [1920, 1080]}, "opacity": 40, "blendMode": "Multiply"}
    ]}}});
    let (p, root) = from_spec(&spec, None, &|_| None).unwrap();
    let c = p.comp(root).unwrap();
    let bar = c.layer_by_name("Bar").unwrap();
    assert_eq!(c.layer_by_name("Name").unwrap().parent, Some(bar.id));
    assert_eq!(bar.props.prop("transform/anchor").unwrap().value, Value::Vec3([-300.0, 0.0, 0.0]));
    assert_eq!(bar.props.group("effects").unwrap().children.len(), 1);
    assert_eq!(bar.in_point, Tick::from_seconds_f64(0.1));
    assert_eq!(c.layer_by_name("Bg").unwrap().blend_mode, assembly_motion_color::BlendMode::Multiply);
    let key = &bar.props.prop("transform/scale").unwrap().keys[1];
    assert_eq!(key.in_interp, assembly_motion_keyframe::Interp::Bezier);
    // It loads as a project and reads back as the same spec.
    assembly_motion_project::Project::from_json(&p.to_file_json().unwrap()).unwrap();
    let again = to_spec(&p, root, &scene_ref).unwrap();
    assert_eq!(from_spec(&again, Some((&p, root)), &|_| None).unwrap().0, p);
}

/// CSS timing functions on keys: the curve shapes the segment the key starts (CSS keyframe
/// semantics), y may overshoot, and the spec reads back to the same project.
#[test]
fn css_curves_on_keys() {
    let spec = json!({"root": "C", "comps": {"C": {"size": [400, 300], "fps": 30, "duration": 2, "layers": [
        {"name": "T", "null": true,
         "opacity": {"keys": [[0, 0, "cubic-bezier(.2,.8,.2,1)"], [1, 100]]},
         "position": {"keys": [[0, [200, 200], "cubic-bezier(.34,1.56,.64,1)"], [1, [200, 100]]]},
         "rotation": {"keys": [[0, 0, "ease-in-out"], [1, 90]]}}
    ]}}});
    let (p, root) = from_spec(&spec, None, &|_| None).unwrap();
    let l = p.comp(root).unwrap().layer_by_name("T").unwrap();
    let at = |path: &str, s: f64| l.props.prop(path).unwrap().value_at(Tick::from_seconds_f64(s)).components();
    // CSS: cubic-bezier(.2,.8,.2,1) at 50 % time is 94.61 % of the way (solved by hand).
    assert!((at("transform/opacity", 0.5)[0] - 94.608).abs() < 0.01, "{:?}", at("transform/opacity", 0.5));
    // The overshoot passes y = 100 (back past the end) before settling.
    let ys: Vec<f64> = (1..30).map(|i| at("transform/position", i as f64 / 30.0)[1]).collect();
    assert!(ys.iter().cloned().fold(f64::MAX, f64::min) < 95.0, "{ys:?}");
    assert!((at("transform/rotation", 0.5)[0] - 45.0).abs() < 0.01);
    let again = to_spec(&p, root, &scene_ref).unwrap();
    assert_eq!(from_spec(&again, Some((&p, root)), &|_| None).unwrap().0, p);
    let bad = from_spec(
        &json!({"comps": {"C": {"size": [100, 100], "duration": 1, "layers": [{"name": "x", "null": true, "opacity": {"keys": [[0, 0, "cubic-bezier(2,0,1,1)"], [1, 1]]}}]}}}),
        None,
        &|_| None,
    );
    assert!(bad.unwrap_err().contains("cubic-bezier(x1,y1,x2,y2)"));
}

/// `"anchor": "center"` / `"top"`: `position` places that point of the text's box, no baseline guessing.
#[test]
fn named_anchors_place_the_content_box() {
    let spec = json!({"comps": {"C": {"size": [400, 300], "duration": 1, "layers": [
        {"name": "Mid", "text": {"text": "Hello", "font": "DM Sans", "size": 48, "fill": "#ffffff"}, "anchor": "center", "position": [200, 150]},
        {"name": "Top", "text": {"text": "Hello", "font": "DM Sans", "size": 48, "fill": "#ffffff"}, "Anchor Point": "Top Left", "position": [10, 20]}
    ]}}});
    let (p, root) = from_spec(&spec, None, &|_| None).unwrap();
    let c = p.comp(root).unwrap();
    for (name, f, want) in [("Mid", [0.5, 0.5], [200.0, 150.0]), ("Top", [0.0, 0.0], [10.0, 20.0])] {
        let l = c.layer_by_name(name).unwrap();
        let doc = match &l.props.prop("text/sourceText").unwrap().value {
            Value::Text(d) => d.clone(),
            v => panic!("{v:?}"),
        };
        let [x0, y0, x1, y1] = line_boxes(&doc);
        let a = l.props.prop("transform/anchor").unwrap().value.as_vec3();
        let pos = l.props.prop("transform/position").unwrap().value.as_vec3();
        // Comp-space point of the box (scale 100 %, no rotation): position + (box point - anchor).
        let got = [pos[0] + x0 + (x1 - x0) * f[0] - a[0], pos[1] + y0 + (y1 - y0) * f[1] - a[1]];
        assert!((got[0] - want[0]).abs() < 1e-6 && (got[1] - want[1]).abs() < 1e-6, "{name}: {got:?}");
        assert!(a[1] != 0.0, "{name}: the anchor moved off the baseline");
    }
    // Line boxes, not ink: a descender doesn't move a centred title.
    let mid = |t: &str| {
        let spec = json!({"comps": {"C": {"size": [400, 300], "duration": 1, "layers": [{"name": "T", "text": {"text": t, "size": 48}, "anchor": "center", "position": [200, 150]}]}}});
        let (p, root) = from_spec(&spec, None, &|_| None).unwrap();
        p.comp(root).unwrap().layer_by_name("T").unwrap().props.prop("transform/anchor").unwrap().value.as_vec3()[1]
    };
    assert!((mid("Ha") - mid("gy")).abs() < 1e-9, "{} {}", mid("Ha"), mid("gy"));
    let bad = |at: &str| {
        from_spec(&json!({"comps": {"C": {"size": [100, 100], "duration": 1, "layers": [{"name": "x", "null": true, "anchor": at}]}}}), None, &|_| None)
    };
    assert!(bad("middle-ish").unwrap_err().contains("top-left"));
}

/// Path properties take SVG path data: a string or `{"d": ..}`, curves and arcs included.
#[test]
fn paths_take_svg_path_data() {
    let layer = |path: J| json!({"comps": {"C": {"size": [200, 200], "duration": 1, "layers": [{"name": "S", "shape": [{"path": {"path": path}}, {"stroke": {"color": "#ffffff"}}]}]}}});
    let path = |spec: J| {
        let (p, root) = from_spec(&spec, None, &|_| None).unwrap();
        let l = p.comp(root).unwrap().layer_by_name("S").unwrap();
        let g = l.props.group("contents").unwrap();
        let pg = g
            .children
            .iter()
            .find_map(|c| match c {
                Node::Group(g) => Some(g),
                _ => None,
            })
            .unwrap();
        match &pg.get("path").unwrap().value {
            Value::Path(sp) => sp.clone(),
            v => panic!("{v:?}"),
        }
    };
    let a = path(layer(json!("M40 220 C80 40 160 40 200 120")));
    assert_eq!(a.vertices, [[40.0, 220.0], [200.0, 120.0]]);
    assert_eq!(a.out_tangents[0], [40.0, -180.0]);
    assert_eq!(a.in_tangents[1], [-40.0, -80.0]);
    assert!(!a.closed);
    let b = path(layer(json!({"d": "m10 10 h50 v50 z"})));
    assert!(b.closed && b.vertices.len() == 3, "{b:?}");
    assert!(path(layer(json!({"d": "M0 0 A 20 20 0 0 1 40 0"}))).vertices.len() >= 2);
    assert!(from_spec(&layer(json!("M0 0 L1 1 M5 5 L6 6")), None, &|_| None).unwrap_err().contains("subpaths"));
}

/// CSS-style words: `justify` in any case, popups by any case or the start of a name.
#[test]
fn justify_and_popups_take_short_names() {
    let spec = json!({"comps": {"C": {"size": [200, 200], "duration": 1, "layers": [
        {"name": "T", "text": {"text": "Hi", "justify": "center"}},
        {"name": "S", "shape": [{"rect": {"size": [50, 50]}}, {"stroke": {"color": "#ffffff", "cap": "round", "join": "ROUND"}}]},
        {"name": "Q", "shape": [{"rect": {"size": [50, 50]}}, {"stroke": {"color": "#ffffff", "cap": "square"}}]}
    ]}}});
    let (p, root) = from_spec(&spec, None, &|_| None).unwrap();
    let again = to_spec(&p, root, &scene_ref).unwrap().to_string();
    let t = p.comp(root).unwrap().layer_by_name("T").unwrap();
    match &t.props.prop("text/sourceText").unwrap().value {
        Value::Text(d) => assert_eq!(d.justify, assembly_motion_keyframe::Justify::Center),
        v => panic!("{v:?}"),
    }
    for want in ["Round Cap", "Round Join", "Projecting Cap"] {
        assert!(again.contains(want), "{want}: {again}");
    }
    let bad = json!({"comps": {"C": {"size": [200, 200], "duration": 1, "layers": [{"name": "T", "text": {"text": "Hi", "justify": "middle"}}]}}});
    assert!(from_spec(&bad, None, &|_| None).unwrap_err().contains("justify"));
}

#[test]
fn bad_specs_say_what_is_wrong() {
    let one = |l: J| from_spec(&json!({"comps": {"C": {"size": [100, 100], "duration": 1, "layers": [l]}}}), None, &|_| None).unwrap_err();
    assert!(one(json!({"name": "x"})).contains("exactly one of"));
    assert!(one(json!({"name": "x", "null": true, "wobble": 3})).contains("no setting `wobble`"));
    assert!(one(json!({"name": "x", "shape": [{"blob": {}}]})).contains("unknown `contents` item `blob`"));
    assert!(one(json!({"name": "x", "null": true, "parent": "nobody"})).contains("no layer `nobody`"));
    assert!(one(json!({"name": "x", "comp": "C"})).contains("inside itself"));
    assert!(one(json!({"name": "x", "scene3d": {"scene": {}}})).contains("compose3d.addSceneLayer"));
    assert!(from_spec(&json!({"format": "other", "comps": {}}), None, &|_| None).is_err());
}

/// Hostile specs are refused instead of overflowing the stack or allocating huge frames: a
/// nesting cycle that does not pass through the root, nesting deeper than 64, and canvas sizes,
/// rates and durations that `comp.new` would not allow.
#[test]
fn hostile_specs_are_refused() {
    let comp = |layers: J| json!({"size": [100, 100], "duration": 1, "layers": layers});
    let build = |comps: J| from_spec(&json!({"root": "R", "comps": comps}), None, &|_| None);
    let cycle = build(
        json!({"R": comp(json!([{"name": "a", "comp": "A"}])), "A": comp(json!([{"name": "b", "comp": "B"}])), "B": comp(json!([{"name": "a2", "comp": "A"}]))}),
    );
    assert!(cycle.unwrap_err().contains("inside itself"));
    let mut chain = serde_json::Map::new();
    for i in 0..80 {
        let k = if i == 0 { "R".to_string() } else { format!("C{i}") };
        chain.insert(k, comp(if i < 79 { json!([{"name": format!("l{i}"), "comp": format!("C{}", i + 1)}]) } else { json!([]) }));
    }
    assert!(build(J::Object(chain)).unwrap_err().contains("deep"));
    let canvas = |c: J| build(json!({"R": c})).unwrap_err();
    assert!(canvas(json!({"size": [1_000_000, 100], "duration": 1})).contains("30000"));
    assert!(canvas(json!({"size": [0, 100], "duration": 1})).contains("30000"));
    assert!(canvas(json!({"size": [100, 100], "duration": 1, "fps": [0, 1]})).contains("fps"));
    assert!(canvas(json!({"size": [100, 100], "duration": -1})).contains("duration"));
    assert!(canvas(comp(json!([{"name": "s", "solid": {"size": [100_000, 100_000]}}]))).contains("solid size"));
    // A shared precomp (a diamond) is not a cycle.
    let shared = build(
        json!({"R": comp(json!([{"name": "a", "comp": "A"}, {"name": "b", "comp": "B"}])), "A": comp(json!([{"name": "c", "comp": "C"}])), "B": comp(json!([{"name": "c2", "comp": "C"}])), "C": comp(json!([]))}),
    );
    assert!(shared.is_ok(), "{shared:?}");
}

/// The phone-photo showcase graphic (2026-11-14 benchmark): set `EC_COMP_SPEC_FIXTURE` to an
/// The motion engine project file (its root composition is item 1) to check a real graphic.
#[test]
fn a_real_graphic_round_trips_when_given() {
    let Ok(path) = std::env::var("EC_COMP_SPEC_FIXTURE") else { return };
    let p = Project::from_json(&std::fs::read_to_string(path).unwrap()).unwrap();
    let root = std::env::var("EC_COMP_SPEC_ROOT").ok().and_then(|r| r.parse().ok()).map_or(ItemId(1), ItemId);
    let spec = round_trip(&p, root, false);
    // Without the seeded Finish grain a fresh build is pixel-equal too.
    let mut plain = p.clone();
    plain.comp_mut(root).unwrap().layers.retain(|l| l.name != "Finish");
    plain.items.retain(|_, i| i.name != "Finish");
    round_trip(&plain, root, true);
    if let Ok(out) = std::env::var("EC_COMP_SPEC_OUT") {
        std::fs::write(out, serde_json::to_string_pretty(&spec).unwrap()).unwrap();
    }
}

#[test]
fn code_layers_round_trip() {
    let mut s = Session::new();
    s.execute("comp.new", json!({"name": "Code", "width": 320, "height": 180, "duration": 1})).unwrap();
    let root = s.active_comp_id().unwrap();
    let code = "export function render(frame, ctx) { ctx.canvas.getContext('2d').fillRect(0, 0, 10, 10); }";
    s.execute("layer.newCode", json!({"code": code, "name": "Dots", "why": "a test pattern from code"})).unwrap();
    // Host pixels aren't available here; the rebuilt project and the rewritten spec are compared.
    let spec = round_trip(&s.project, root, false);
    let l = &spec["comps"]["Code"]["layers"][0];
    assert_eq!((&l["code"]["code"], &l["code"]["why"]), (&json!(code), &json!("a test pattern from code")));
    // A spec can't add a code layer without the reason (as layer.newCode); one the project
    // already has (made before the rule, no why) is rebuilt as it was.
    let mut added = spec.clone();
    let mut new_layer = added["comps"]["Code"]["layers"][0].clone();
    new_layer["name"] = json!("More");
    new_layer["code"] = json!({"code": "export function render() {}"});
    added["comps"]["Code"]["layers"].as_array_mut().unwrap().push(new_layer.clone());
    let e = from_spec(&added, Some((&s.project, root)), &scenes(&s.project)).unwrap_err();
    assert!(e.contains("`why`"), "{e}");
    assert!(from_spec(&added, None, &scenes(&s.project)).is_err(), "a new graphic too");
    new_layer["code"]["why"] = json!("a test pattern from code");
    *added["comps"]["Code"]["layers"].as_array_mut().unwrap().last_mut().unwrap() = new_layer;
    from_spec(&added, Some((&s.project, root)), &scenes(&s.project)).unwrap();
    let mut old = (*s.project).clone();
    let ids: Vec<ItemId> = old.comps().map(|(id, _)| *id).collect();
    for id in ids {
        for l in &mut old.comp_mut(id).unwrap().layers {
            if let LayerSource::Code(x) = &mut l.source {
                x.why.clear();
            }
        }
    }
    let spec = to_spec(&old, root, &scene_ref).unwrap();
    assert_eq!(spec["comps"]["Code"]["layers"][0]["code"].get("why"), None);
    from_spec(&spec, Some((&old, root)), &scenes(&old)).unwrap();
    // A spec written back without `why` keeps the stored reason; so does a copy of that script.
    let mut bare = round_trip(&s.project, root, false);
    let layers = bare["comps"]["Code"]["layers"].as_array_mut().unwrap();
    layers[0]["code"].as_object_mut().unwrap().remove("why");
    let mut copy = layers[0].clone();
    copy["name"] = json!("Copy");
    layers.push(copy);
    let (p, r) = from_spec(&bare, Some((&s.project, root)), &scenes(&s.project)).unwrap();
    let whys: Vec<String> =
        p.comp(r).unwrap().layers.iter().filter_map(|l| if let LayerSource::Code(x) = &l.source { Some(x.why.clone()) } else { None }).collect();
    assert_eq!(whys, ["a test pattern from code"; 2]);
}

/// A compact key on a spatial property moves on a straight path; an auto-Bezier (curved) key
/// writes `"spatial_auto": true` and reads back exactly.
#[test]
fn spatial_keys_are_straight_unless_they_say_spatial_auto() {
    let spec = json!({"root": "C", "comps": {"C": {"size": [400, 300], "fps": 30, "duration": 2, "layers": [
        {"name": "T", "null": true, "position": {"keys": [[0, [0, 0]], [1, [100, 100]], [2, [200, 0]]]}},
        {"name": "U", "null": true, "position": {"keys": [{"t": 0, "v": [0, 0], "spatial_auto": true}, {"t": 1, "v": [100, 100], "spatial_auto": true}, [2, [200, 0]]]}}
    ]}}});
    let (p, root) = from_spec(&spec, None, &|_| None).unwrap();
    let c = p.comp(root).unwrap();
    let pos = |n: &str, s: f64| c.layer_by_name(n).unwrap().props.prop("transform/position").unwrap().value_at(Tick::from_seconds_f64(s)).components();
    let keys = |n: &str| c.layer_by_name(n).unwrap().props.prop("transform/position").unwrap().keys.clone();
    assert!(keys("T").iter().all(|k| !k.spatial_auto));
    // straight segment: the half-way point lies on the line x = y
    let m = pos("T", 0.5);
    assert!((m[0] - m[1]).abs() < 1e-6, "{m:?}");
    assert_eq!(keys("U").iter().map(|k| k.spatial_auto).collect::<Vec<_>>(), [true, true, false]);
    let again = to_spec(&p, root, &scene_ref).unwrap();
    let u = &again["comps"]["C"]["layers"][1]["position"]["keys"];
    assert_eq!(u[1]["spatial_auto"], json!(true), "{u}");
    assert!(again["comps"]["C"]["layers"][0]["position"]["keys"].as_array().unwrap().iter().all(J::is_array), "straight keys stay compact: {again}");
    assert_eq!(from_spec(&again, Some((&p, root)), &|_| None).unwrap().0, p);
    // a command-built (auto-Bezier) motion path round-trips too
    let mut q = p.clone();
    let l = q.comp_mut(root).unwrap().layers.iter_mut().find(|l| l.name == "T").unwrap();
    l.props.prop_mut("transform/position").unwrap().keys.iter_mut().for_each(|k| k.spatial_auto = true);
    let s2 = to_spec(&q, root, &scene_ref).unwrap();
    let (f, fr) = from_spec(&s2, None, &|_| None).unwrap();
    let path_keys = |p: &Project, r: ItemId| p.comp(r).unwrap().layer_by_name("T").unwrap().props.prop("transform/position").unwrap().keys.clone();
    assert_eq!(path_keys(&f, fr), path_keys(&q, root));
}
