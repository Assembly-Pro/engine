//! The high-level motion helpers through the graphic wrapper (podcast.graphic.command): a nested
//! composition in one command, outline-only shapes, keys on many layers in one command, text
//! presets with timing, a comp added by name, safe-area alignment.
use assembly_engine::Session;
use serde_json::{Value, json};

fn setup() -> (Session, u64) {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":640,"height":360,"fps":30,"video":2})).unwrap();
    let scene = json!({"version":1,"width":640,"height":360,"fps":30,"duration":4,"source":{"prompt":"card"},"layers":[
        {"key":"plate","name":"Plate","kind":"rect","rect":[380,96],"position":[320,270],"fill":[0.1,0.2,0.4,1]}]});
    let item = s.execute("podcast.graphic.importScene", json!({"scene":scene,"time":0})).unwrap()["item"].as_u64().unwrap();
    (s, item)
}

fn g(s: &mut Session, item: u64, path: Option<Value>, commands: Value) -> Result<Vec<Value>, String> {
    let mut p = json!({"item":item,"commands":commands});
    if let Some(path) = path {
        p["compPath"] = path;
    }
    s.execute("podcast.graphic.command", p).map(|r| r["results"].as_array().unwrap().clone()).map_err(|e| e.to_string())
}

#[test]
fn nested_comp_shapes_keys_presets_and_alignment_in_few_commands() {
    let (mut s, item) = setup();
    let undo = s.history.undo.len();
    let r = g(&mut s, item, None, json!([{"id":"comp.new","params":{"name":"Card","background":"#17171b","width":320,"height":160}}])).unwrap();
    let (comp, layer) = (r[0]["comp"].as_u64().unwrap(), r[0]["layer"].as_u64().unwrap());
    assert!(comp > 0);
    assert_eq!(s.history.undo.len(), undo + 1, "one undo step");
    // Inside the new composition: an outline-only ring, a text with a preset, keys on both at once.
    let r = g(
        &mut s,
        item,
        Some(json!([layer])),
        json!([
            {"id":"layer.newShape","params":{"kind":"ellipse","size":[100,100],"stroke":"#ffffff","strokeWidth":6,"fill":false,"name":"Ring"}},
            {"id":"layer.newText","params":{"text":"48 MP","size":40,"name":"Value"}},
            {"id":"layer.applyTextPreset","params":{"layer":"Value","preset":"popIn","time":0.5,"duration":0.6}},
            {"id":"prop.animate","params":{"layers":["Ring","Value"],"props":{"transform/opacity":[[0,0],[0.4,100]]},"ease":"easy","stagger":0.1}},
            {"id":"layer.align","params":{"layers":["Value"],"edge":"top","to":"titleSafe"}},
        ]),
    )
    .unwrap();
    assert_eq!(r[3]["keys"], 4);
    let inspected = s.execute("podcast.graphic.inspect", json!({"item":item})).unwrap();
    let text = inspected.to_string();
    assert!(text.contains("\"Ring\"") && text.contains("Pop In"), "nested layers and the preset animator are saved");
    // The root rejects comp.new that would open or not nest.
    for bad in [json!({"name":"X","open":true}), json!({"name":"X","asLayer":false})] {
        let e = g(&mut s, item, None, json!([{"id":"comp.new","params":bad}])).unwrap_err();
        assert!(e.contains("asLayer"), "{e}");
    }
    // The nested composition added again by name.
    let r = g(&mut s, item, None, json!([{"id":"layer.addItem","params":{"item":"Card"}}])).unwrap();
    assert!(r[0]["layer"].as_u64().is_some());
    // The catalog says how comp.new behaves inside a graphic.
    let cat = s.execute("podcast.graphic.commands", json!({})).unwrap();
    let row = cat.as_array().unwrap().iter().find(|c| c["id"] == "comp.new").unwrap().clone();
    assert!(row["params"].as_str().unwrap().contains("asLayer forced"));
    assert!(cat.as_array().unwrap().iter().any(|c| c["id"] == "prop.animate"));
}

/// A grid in one command, its rows and cell texts keyed by name pattern, through the wrapper (one Undo).
#[test]
fn grid_and_layer_patterns_through_the_wrapper() {
    let (mut s, item) = setup();
    let undo = s.history.undo.len();
    let r = g(
        &mut s,
        item,
        None,
        json!([
            {"id":"layer.newGrid","params":{"name":"Px","rows":3,"cols":3,"cell":[40,40],"gap":4,"fill":[["#ff0000","#00ff00"]],"text":[1,2,3,4,5,6,7,8,9],"textSize":16}},
            {"id":"prop.animate","params":{"layers":["Px row*"],"path":"transform/opacity","keys":[[0,0],[0.5,100]],"stagger":0.2}},
            {"id":"prop.animate","params":{"layers":[["Px r1c*"],["Px r2c*","Px r3c*"]],"path":"transform/opacity","keys":[[1,0],[1.5,100]],"stagger":0.5}},
            {"id":"layer.timing","params":{"layers":["Px r3*"],"out":3.0}},
        ]),
    )
    .unwrap();
    assert_eq!((r[0]["shapes"].as_array().unwrap().len(), r[0]["texts"].as_array().unwrap().len()), (3, 9), "{r:?}");
    assert_eq!((r[1]["keys"].as_u64(), r[2]["keys"].as_u64()), (Some(6), Some(18)));
    assert_eq!(s.history.undo.len(), undo + 1, "one Undo for the whole batch");
    let text = s.execute("podcast.graphic.inspect", json!({"item":item,"compact":true})).unwrap().to_string();
    assert!(text.contains("Px row 3") && text.contains("Px r3c3"), "{text}");
    // A pattern that matches nothing is refused by the wrapper, like an unknown name.
    let e = g(&mut s, item, None, json!([{"id":"layer.timing","params":{"layers":["Nope*"],"out":2.0}}])).unwrap_err();
    assert!(e.contains("Unknown composition layer"), "{e}");
}
