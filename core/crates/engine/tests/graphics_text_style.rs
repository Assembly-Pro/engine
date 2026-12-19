//! Native text styling and typing through `podcast.graphic.command`: `mergeKey` makes a typing
//! session one Undo, the Drop Shadow layer style is allowed, and `text_document` reports the
//! Source Text style and one caret per character boundary for the on-picture editor.
use assembly_engine::Session;
use assembly_motion_engine as ec;
use assembly_project::ItemId;
use assembly_time::Tick;
use serde_json::{Value, json};

fn graphic() -> (Session, ItemId, u64) {
    let mut e = ec::Session::new();
    let root = e.execute("comp.new", json!({"name":"Root","width":320,"height":180,"frameRate":30,"duration":3})).unwrap()["comp"].as_u64().unwrap();
    let text = e.execute("layer.newText", json!({"text":"Text","position":[40,90],"justify":"left"})).unwrap()["layer"].as_u64().unwrap();
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":320,"height":180,"fps":30})).unwrap();
    let v = assembly_engine::podcast_composition::import_composition(&mut s, &json!({"project":&*e.project,"comp":root,"time":0})).unwrap();
    (s, ItemId(v["item"].as_u64().unwrap()), text)
}

fn run(s: &mut Session, item: ItemId, merge: Option<&str>, ops: Value) {
    let mut p = json!({"item":item.0,"commands":ops});
    if let Some(key) = merge {
        p["mergeKey"] = json!(key);
    }
    s.execute("podcast.graphic.command", p).unwrap();
}

fn doc(s: &Session, item: ItemId, layer: u64) -> Value {
    assembly_engine::podcast_graphics::text_document(s, item, Tick::ZERO, &[], layer).unwrap()
}

#[test]
fn typing_with_a_merge_key_is_one_undo_and_styles_reach_the_document() {
    let (mut s, item, text) = graphic();
    let d = doc(&s, item, text);
    assert_eq!(d["text"], "Text");
    assert_eq!(d["carets"].as_array().unwrap().len(), 5, "one caret per character boundary");
    assert!(d["carets"][4][0].as_f64().unwrap() > d["carets"][0][0].as_f64().unwrap());
    assert_eq!(d["shadow"], Value::Null);
    let before = s.history.undo.len();
    // A typing session: replace the placeholder, then add characters, under one key.
    run(&mut s, item, Some("typing:1"), json!([{"id":"layer.setText","params":{"layer":text,"range":[0,4],"text":"Hi"}}]));
    run(&mut s, item, Some("typing:1"), json!([{"id":"layer.setText","params":{"layer":text,"range":[2,2],"text":" there"}}]));
    assert_eq!(doc(&s, item, text)["text"], "Hi there");
    assert_eq!(s.history.undo.len(), before + 1, "one Undo for the typing session");
    // A different key (a new session) or no key is a new step.
    run(&mut s, item, Some("typing:2"), json!([{"id":"layer.setText","params":{"layer":text,"range":[8,8],"text":"!"}}]));
    run(&mut s, item, None, json!([{"id":"layer.setText","params":{"layer":text,"size":40,"fauxBold":true}}]));
    assert_eq!(s.history.undo.len(), before + 3);
    let d = doc(&s, item, text);
    assert_eq!((d["style"]["size"].as_f64(), d["style"]["faux_bold"].as_bool()), (Some(40.0), Some(true)));
    // Drop Shadow layer style: add, then switch off.
    run(&mut s, item, None, json!([{"id":"layer.style.dropShadow","params":{"layers":[text]}}]));
    assert_eq!(doc(&s, item, text)["shadow"], true);
    run(&mut s, item, None, json!([{"id":"prop.set","params":{"layer":text,"path":"layerStyles/dropShadow/distance","time":0.0,"value":12.0}}]));
    run(&mut s, item, None, json!([{"id":"layer.style.toggle","params":{"layer":text,"style":"dropShadow","value":false}}]));
    assert_eq!(doc(&s, item, text)["shadow"], false);
    s.execute("edit.undo", json!({})).unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(doc(&s, item, text)["text"], "Hi there");
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(doc(&s, item, text)["text"], "Text", "Undo takes back the whole typing session");
}
