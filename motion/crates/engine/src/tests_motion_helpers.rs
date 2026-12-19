//! High-level motion helpers that replace multi-command recipes: `comp.new` asLayer,
//! `layer.newShape` fill:false, `prop.animate`, text presets with time/duration/stagger and
//! `layer.align` to the safe areas. Each is one undo step.

use assembly_motion_keyframe::Interp;
use assembly_motion_project::{LayerId, LayerSource};
use assembly_motion_time::Tick;
use serde_json::{Value, json};

use crate::Session;

fn session() -> Session {
    let mut s = Session::default();
    s.execute_checked("comp.new", json!({"name": "Main", "width": 1080, "height": 1920, "frameRate": 30, "duration": 12})).unwrap();
    s
}

fn layer_id(v: &Value) -> u64 {
    v["layer"].as_u64().unwrap()
}

#[test]
fn comp_new_as_layer_nests_in_the_active_comp_in_one_step() {
    let mut s = session();
    let main = s.active_comp_id().unwrap();
    let undo = s.history.undo.len();
    let r = s.execute_checked("comp.new", json!({"name": "Screen", "asLayer": true, "background": "#0b0b0d", "height": 2340})).unwrap();
    let (cid, lid) = (r["comp"].as_u64().unwrap(), layer_id(&r));
    assert_eq!(s.active_comp_id(), Some(main), "the outer composition stays active");
    let inner = s.project.comp(assembly_motion_project::ItemId(cid)).unwrap();
    assert_eq!((inner.width, inner.height, inner.frame_rate.as_f64(), inner.duration.seconds().round()), (1080, 2340, 30.0, 12.0));
    assert_eq!(inner.layers.len(), 1, "background solid");
    assert!(matches!(inner.layers[0].source, LayerSource::Solid { .. }));
    let l = s.active_comp().unwrap().layer(LayerId(lid)).unwrap();
    assert!(matches!(l.source, LayerSource::Comp { item } if item.0 == cid));
    assert_eq!(l.name, "Screen");
    assert_eq!(s.history.undo.len(), undo + 1, "one undo step");
    assert!(s.undo());
    assert!(s.project.comp(assembly_motion_project::ItemId(cid)).is_none() && s.active_comp().unwrap().layers.is_empty());
    // Without asLayer nothing changes: a 1920x1080 comp that opens.
    let r = s.execute_checked("comp.new", json!({"name": "Plain"})).unwrap();
    assert!(r.get("layer").is_none());
    assert_eq!(s.active_comp().unwrap().width, 1920);
    // A comp added as a layer by name.
    s.execute_checked("comp.open", json!({"comp": main.0})).unwrap();
    let r = s.execute_checked("layer.addItem", json!({"item": "Plain"})).unwrap();
    assert!(r["layer"].as_u64().is_some());
}

#[test]
fn new_shape_fill_false_is_outline_only() {
    let mut s = session();
    let fills = |s: &Session, id: u64| {
        let l = s.active_comp().unwrap().layer(LayerId(id)).unwrap();
        let g = l.props.group("contents/#1/contents").unwrap();
        g.children.iter().map(|c| c.match_id().to_string()).collect::<Vec<_>>()
    };
    let a = layer_id(&s.execute_checked("layer.newShape", json!({"kind": "ellipse", "stroke": "#ffffff", "strokeWidth": 8, "fill": false})).unwrap());
    let b = layer_id(&s.execute_checked("layer.newShape", json!({"kind": "ellipse", "stroke": "#ffffff", "strokeWidth": 8})).unwrap());
    assert!(!fills(&s, a).iter().any(|m| m == "fill"), "{:?}", fills(&s, a));
    assert!(fills(&s, a).iter().any(|m| m == "stroke"));
    assert!(fills(&s, b).iter().any(|m| m == "fill"), "default keeps its Fill");
}

#[test]
fn prop_animate_keys_many_layers_eased_and_staggered_in_one_step() {
    let mut s = session();
    let a = layer_id(&s.execute_checked("layer.newSolid", json!({"name": "A", "width": 100, "height": 100})).unwrap());
    let b = layer_id(&s.execute_checked("layer.newSolid", json!({"name": "B", "width": 100, "height": 100})).unwrap());
    let undo = s.history.undo.len();
    let r = s
        .execute_checked(
            "prop.animate",
            json!({"layers": [a, "B"], "props": {"transform/opacity": [[1, 0], [1.5, 100]], "transform/scale": [[1, [70, 70]], [1.5, [100, 100]]]}, "ease": "easy", "stagger": 0.5}),
        )
        .unwrap();
    assert_eq!(r["keys"], 8);
    assert_eq!(s.history.undo.len(), undo + 1, "one undo step");
    let comp = s.active_comp().unwrap();
    let keys = |id: u64, path: &str| comp.layer(LayerId(id)).unwrap().props.prop(path).unwrap().keys.clone();
    let ka = keys(a, "transform/opacity");
    let kb = keys(b, "transform/opacity");
    assert_eq!(ka.iter().map(|k| k.time).collect::<Vec<_>>(), [Tick::from_seconds_f64(1.0), Tick::from_seconds_f64(1.5)]);
    assert_eq!(kb.iter().map(|k| k.time).collect::<Vec<_>>(), [Tick::from_seconds_f64(1.5), Tick::from_seconds_f64(2.0)], "staggered");
    assert!(ka.iter().chain(&kb).all(|k| k.in_interp == Interp::Bezier && k.out_interp == Interp::Bezier), "eased");
    assert_eq!(keys(b, "transform/scale").len(), 2);
    assert!(s.undo());
    assert!(s.active_comp().unwrap().layer(LayerId(a)).unwrap().props.prop("transform/opacity").unwrap().keys.is_empty());
    // One path; hold keys; a bad path on any layer rolls everything back.
    s.execute_checked("prop.animate", json!({"layer": a, "path": "transform/rotation", "keys": [[0, 0], [1, 90]], "ease": "hold"})).unwrap();
    let k = &s.active_comp().unwrap().layer(LayerId(a)).unwrap().props.prop("transform/rotation").unwrap().keys;
    assert!(k.iter().all(|k| k.out_interp == Interp::Hold));
    let before = s.project.clone();
    let e = s.execute_checked("prop.animate", json!({"layers": [a, b], "path": "transform/nope", "keys": [[0, 1]]})).unwrap_err();
    assert!(e.to_string().contains("nope"), "{e}");
    assert!(s.project.same_content(&before));
    assert!(s.execute_checked("prop.animate", json!({"layer": a, "path": "transform/opacity", "keys": [[0, 1]], "ease": "bouncy"})).is_err());
    // A CSS timing function shapes every segment: `ease` (CSS's) at 50 % time is 80.24 % of the way.
    s.execute_checked("prop.animate", json!({"layer": a, "path": "transform/opacity", "keys": [[0, 0], [1, 100], [2, 0]], "ease": "ease"})).unwrap();
    let pr = s.active_comp().unwrap().layer(LayerId(a)).unwrap().props.prop("transform/opacity").unwrap().clone();
    let v = |t: f64| pr.value_at(Tick::from_seconds_f64(t)).components()[0];
    assert!((v(0.5) - 80.24).abs() < 0.05 && (v(1.5) - 19.76).abs() < 0.05, "{} {}", v(0.5), v(1.5));
}

#[test]
fn text_presets_take_time_duration_and_stagger() {
    let mut s = session();
    let t1 = layer_id(&s.execute_checked("layer.newText", json!({"text": "One", "size": 60})).unwrap());
    let t2 = layer_id(&s.execute_checked("layer.newText", json!({"text": "Two", "size": 60})).unwrap());
    let undo = s.history.undo.len();
    s.execute_checked("layer.applyTextPreset", json!({"layers": [t1, t2], "preset": "popIn", "time": 2, "duration": 0.9, "stagger": 0.25})).unwrap();
    assert_eq!(s.history.undo.len(), undo + 1, "one undo step");
    let comp = s.active_comp().unwrap();
    let scale_keys = |id: u64| {
        let l = comp.layer(LayerId(id)).unwrap();
        l.props.prop("text/animators/#1/properties/scale").unwrap().keys.iter().map(|k| (k.time.seconds() * 100.0).round() / 100.0).collect::<Vec<_>>()
    };
    assert_eq!(scale_keys(t1), [2.0, 2.6, 2.9], "0.45 s preset stretched to 0.9 s");
    assert_eq!(scale_keys(t2), [2.25, 2.85, 3.15], "next layer 0.25 s later");
    // typeOn is the Typewriter preset; slideUp exists.
    let r = s.execute_checked("layer.applyTextPreset", json!({"layer": t1, "preset": "typeOn"})).unwrap();
    assert_eq!(r["animators"].as_array().unwrap().len(), 1);
    s.execute_checked("layer.applyTextPreset", json!({"layer": t2, "preset": "slideUp"})).unwrap();
}

#[test]
fn align_to_title_safe() {
    let mut s = session();
    let a = layer_id(&s.execute_checked("layer.newSolid", json!({"width": 100, "height": 100})).unwrap());
    s.execute_checked("layer.align", json!({"layers": [a], "edge": "left", "to": "titleSafe"})).unwrap();
    s.execute_checked("layer.align", json!({"layers": [a], "edge": "bottom", "to": "actionSafe"})).unwrap();
    let p = s.active_comp().unwrap().layer(LayerId(a)).unwrap().props.prop("transform/position").unwrap().value.to_json();
    // Title safe 20% (10% each side), action safe 10% (5% each side) by default.
    assert_eq!((p[0].as_f64().unwrap(), p[1].as_f64().unwrap()), (108.0 + 50.0, 1920.0 - 96.0 - 50.0));
}

#[test]
fn helper_review_fixes() {
    let mut s = session();
    // prop.animate takes the prop.addKey {time, value} key shape too.
    let a = layer_id(&s.execute_checked("layer.newSolid", json!({"name": "A", "width": 100, "height": 100})).unwrap());
    let r = s
        .execute_checked("prop.animate", json!({"layer": a, "path": "transform/opacity", "keys": [{"time": 0, "value": 0}, {"time": 1, "value": 100}]}))
        .unwrap();
    assert_eq!(r["keys"], 2);
    // A one-sided ease on Auto Bezier keys matches keys.easyEaseIn (keeps the other side's automatic ease).
    let b = layer_id(&s.execute_checked("layer.newSolid", json!({"name": "B", "width": 100, "height": 100})).unwrap());
    let keys3 = json!([[0, 0], [1, 100], [2, 30]]);
    for id in [a, b] {
        s.execute_checked("prop.animate", json!({"layer": id, "path": "transform/rotation", "keys": keys3})).unwrap();
        s.execute_checked("keys.selectAll", json!({"layers": [id]})).unwrap();
        s.execute_checked("keys.interpolation", json!({"interpolation": "autoBezier"})).unwrap();
    }
    s.execute_checked("keys.selectAll", json!({"layers": [b]})).unwrap();
    s.execute_checked("keys.easyEaseIn", json!({})).unwrap();
    s.execute_checked("prop.animate", json!({"layer": a, "path": "transform/rotation", "keys": keys3, "ease": "in"})).unwrap();
    let comp = s.active_comp().unwrap();
    let rot = |id: u64| {
        comp.layer(LayerId(id))
            .unwrap()
            .props
            .prop("transform/rotation")
            .unwrap()
            .keys
            .iter()
            .map(|k| (k.in_ease.clone(), k.out_ease.clone()))
            .collect::<Vec<_>>()
    };
    assert_eq!(rot(a), rot(b));
    // fill:false needs a stroke; a stroke colour alone gets a 2 px stroke.
    let e = s.execute_checked("layer.newShape", json!({"kind": "rect", "fill": false})).unwrap_err();
    assert!(e.to_string().contains("stroke"), "{e}");
    let o = layer_id(&s.execute_checked("layer.newShape", json!({"kind": "rect", "fill": false, "stroke": "#ffffff"})).unwrap());
    let l = s.active_comp().unwrap().layer(LayerId(o)).unwrap();
    assert!(l.props.group("contents/#1/contents").unwrap().children.iter().any(|c| c.match_id() == "stroke"));
    // Text preset errors name the layer and list the presets.
    let t = layer_id(&s.execute_checked("layer.newText", json!({"text": "Y", "size": 60})).unwrap());
    let e = s.execute_checked("layer.applyTextPreset", json!({"layers": [t, "A"], "preset": "popIn"})).unwrap_err().to_string();
    assert!(e.contains("\"A\"") && e.contains("not a text layer"), "{e}");
    let e = s.execute_checked("layer.applyTextPreset", json!({"layer": t, "preset": "wobble"})).unwrap_err().to_string();
    assert!(e.contains("popIn") && e.contains("typewriter"), "{e}");
    // comp.new asLayer + open is a contradiction, not silently ignored.
    assert!(s.execute_checked("comp.new", json!({"asLayer": true, "open": true})).is_err());
}

#[test]
fn new_grid_builds_rows_of_cells_and_cell_texts_in_one_step() {
    use assembly_motion_keyframe::Value as KV;
    let mut s = session();
    let undo = s.history.undo.len();
    let pattern = json!([["#ff0000", "#00ff00"], ["#00ff00", "#0000ff"]]);
    let r = s
        .execute_checked(
            "layer.newGrid",
            json!({"name": "Px", "rows": 3, "cols": 4, "cell": [72, 72], "gap": 12, "position": [540, 960], "fill": pattern,
                   "text": [1, 2, 3, 4, "five"], "textSize": 30, "textOffset": [0, 12]}),
        )
        .unwrap();
    assert_eq!(s.history.undo.len(), undo + 1, "one undo step");
    assert_eq!(r["shapes"].as_array().unwrap().len(), 3, "one shape layer per row");
    assert_eq!(r["texts"].as_array().unwrap().len(), 5, "texts only where given");
    let comp = s.active_comp().unwrap();
    let by = |n: &str| comp.layers.iter().find(|l| l.name == n).unwrap_or_else(|| panic!("no layer {n}"));
    let row2 = by("Px row 2");
    assert_eq!(row2.props.prop("transform/position").unwrap().value, KV::Vec3([540.0, 960.0, 0.0]), "row 2 is the middle row");
    let cells: Vec<_> = row2.props.group("contents").unwrap().groups().collect();
    assert_eq!(cells.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(), ["r2c1", "r2c2", "r2c3", "r2c4"]);
    let colour = |g: &assembly_motion_project::PropGroup| g.sub("contents").unwrap().sub("fill").unwrap().get("color").unwrap().value.clone();
    // Row 2 uses the pattern's second row, tiled: green, blue, green, blue.
    assert_eq!(colour(cells[0]), KV::Color([0.0, 1.0, 0.0, 1.0]));
    assert_eq!(colour(cells[1]), KV::Color([0.0, 0.0, 1.0, 1.0]));
    assert_eq!(colour(cells[2]), KV::Color([0.0, 1.0, 0.0, 1.0]));
    let rect = cells[0].sub("contents").unwrap().sub("rect").unwrap();
    assert_eq!(rect.get("position").unwrap().value, KV::Vec2([-126.0, 0.0]), "cell centres 84 px apart around the row centre");
    assert_eq!(rect.get("size").unwrap().value, KV::Vec2([72.0, 72.0]));
    // Text r1c1 sits on the top-left cell centre plus the offset; r2c1 is the fifth value.
    assert_eq!(by("Px r1c1").props.prop("transform/position").unwrap().value, KV::Vec3([540.0 - 126.0, 960.0 - 84.0 + 12.0, 0.0]));
    match &by("Px r2c1").props.prop("text/sourceText").unwrap().value {
        KV::Text(d) => assert_eq!(d.text, "five"),
        v => panic!("{v:?}"),
    }
    assert!(s.undo());
    assert!(s.active_comp().unwrap().layers.is_empty(), "undo removes the whole grid");
    // Bad input is refused, nothing is made.
    assert!(s.execute_checked("layer.newGrid", json!({"rows": 0, "cols": 2, "fill": "#fff"})).is_err());
    assert!(s.execute_checked("layer.newGrid", json!({"rows": 2, "cols": 2})).is_err(), "nothing to draw");
    assert!(s.execute_checked("layer.newGrid", json!({"rows": 2, "cols": 2, "fill": "#fff", "per": "diagonal"})).is_err());
    assert!(s.active_comp().unwrap().layers.is_empty());
    // A list: one column of texts, no cells.
    let r = s.execute_checked("layer.newGrid", json!({"name": "List", "rows": 3, "cols": 1, "cell": [600, 80], "text": ["a", "b", "c"]})).unwrap();
    assert_eq!((r["shapes"].as_array().unwrap().len(), r["texts"].as_array().unwrap().len()), (0, 3));
}

#[test]
fn layer_patterns_and_groups_stagger_prop_animate() {
    let mut s = session();
    s.execute_checked("layer.newGrid", json!({"name": "G", "rows": 2, "cols": 3, "fill": "#ffffff", "text": [[1, 2, 3], [4, 5, 6]]})).unwrap();
    let first_key = |s: &Session, n: &str| {
        let l = s.active_comp().unwrap().layers.iter().find(|l| l.name == n).unwrap();
        l.props.prop("transform/opacity").unwrap().keys[0].time.seconds()
    };
    // A pattern: one stagger step per layer it matches, oldest first.
    s.execute_checked("prop.animate", json!({"layers": ["G row*"], "path": "transform/opacity", "keys": [[1, 0], [2, 100]], "stagger": 0.5})).unwrap();
    assert_eq!((first_key(&s, "G row 1"), first_key(&s, "G row 2")), (1.0, 1.5));
    // Nested entries key their layers together: each text row starts at once, rows staggered.
    let r = s
        .execute_checked("prop.animate", json!({"layers": [["G r1c*"], ["G r2c*"]], "path": "transform/opacity", "keys": [[3, 0], [4, 100]], "stagger": 0.5}))
        .unwrap();
    assert_eq!(r["layers"].as_array().unwrap().len(), 6);
    assert_eq!([first_key(&s, "G r1c1"), first_key(&s, "G r1c3"), first_key(&s, "G r2c1"), first_key(&s, "G r2c3")], [3.0, 3.0, 3.5, 3.5]);
    // Patterns work wherever `layers` is taken; an exact name wins over a pattern; no match is an error.
    s.execute_checked("layer.timing", json!({"layers": ["G r2*"], "in": 1.0})).unwrap();
    assert!(s.execute_checked("layer.timing", json!({"layers": ["Nope*"], "in": 1.0})).is_err());
}
