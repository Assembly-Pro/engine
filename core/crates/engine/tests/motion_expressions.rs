//! The reference motion graphics app expressions on embedded motion graphics: import/save keep them, the native commands set,
//! switch and clear them in one undo step, preview evaluates them, and broken ones stay stored
//! with their error.
use assembly_engine::{Session, podcast_graphics};
use assembly_media::FrameRequest;
use assembly_motion_engine as ec;
use assembly_project::ItemId;
use assembly_time::Tick;
use serde_json::{Value, json};

/// A 320x180 graphic with one red rectangle at 100% opacity; returns (session, item, layer).
fn graphic(expression: Option<(&str, bool)>) -> (Session, ItemId, u64) {
    let mut c = ec::Session::new();
    c.execute("comp.new", json!({"width":320,"height":180,"duration":4,"frameRate":30})).unwrap();
    let comp = c.state.active_comp.unwrap();
    let layer = c.execute("layer.newShape", json!({"kind":"rect","size":[120,80],"fill":"#FF0000","position":[160,90]})).unwrap()["layer"].as_u64().unwrap();
    if let Some((text, enabled)) = expression {
        let project = std::sync::Arc::make_mut(&mut c.project);
        project.comp_mut(comp).unwrap().layer_mut(ec::project::LayerId(layer)).unwrap().props.prop_mut("transform/opacity").unwrap().expr =
            Some(ec::project::Expression { text: text.into(), enabled });
    }
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":320,"height":180,"fps":30})).unwrap();
    let r = assembly_engine::podcast_composition::import_composition(&mut s, &json!({"project":&*c.project,"comp":comp.0})).unwrap();
    (s, ItemId(r["item"].as_u64().unwrap()), layer)
}

fn alpha(s: &Session, item: ItemId, t: f64) -> u8 {
    let frame = s.source(item).unwrap().video_frame(FrameRequest::full(Tick::from_seconds_f64(t))).unwrap().to_rgba8();
    frame[(90 * 320 + 160) * 4 + 3]
}

fn opacity(s: &Session, item: ItemId, t: f64) -> Value {
    let snapshot = podcast_graphics::motion_properties(s, item, Tick::from_seconds_f64(t)).unwrap();
    snapshot["layers"][0]["properties"].as_array().unwrap().iter().find(|p| p["matchPath"] == "transform/opacity").unwrap().clone()
}

fn edit(s: &mut Session, item: ItemId, op: &str, params: Value) -> assembly_engine::Result<Value> {
    s.execute("podcast.graphic.command", json!({"item":item.0,"commands":[{"id":op,"params":params}]}))
}

#[test]
fn imported_expression_survives_save_and_drives_preview() {
    let (mut s, item, layer) = graphic(Some(("time * 50", true)));
    // Evaluated per frame: 25% at 0.5 s, 100% at 2 s.
    assert!((63..=64).contains(&alpha(&s, item, 0.5)), "{}", alpha(&s, item, 0.5));
    assert_eq!(alpha(&s, item, 2.0), 255);
    let o = opacity(&s, item, 0.5);
    assert_eq!(o["expression"]["text"], "time * 50");
    assert_eq!(o["expression"]["value"], 25.0);
    assert_eq!(o["value"], 100.0, "pre-expression value stays separate");
    assert!(o["expression"]["error"].is_null());
    // Any later edit re-saves the composition; the expression must survive it.
    edit(&mut s, item, "layer.rename", json!({"layer":layer,"name":"Box"})).unwrap();
    assert_eq!(opacity(&s, item, 0.5)["expression"]["text"], "time * 50");
    assert!((63..=64).contains(&alpha(&s, item, 0.5)));
}

#[test]
fn set_disable_and_clear_are_single_undo_steps() {
    let (mut s, item, layer) = graphic(None);
    let path = "transform/opacity";
    let base = s.history.undo.len();
    assert_eq!(alpha(&s, item, 1.0), 255);

    edit(&mut s, item, "prop.setExpression", json!({"layer":layer,"path":path,"expression":"20"})).unwrap();
    assert_eq!(s.history.undo.len(), base + 1);
    assert!((50..=52).contains(&alpha(&s, item, 1.0)), "expression drives the rendered frame");

    edit(&mut s, item, "prop.setExpression", json!({"layer":layer,"path":path,"enabled":false})).unwrap();
    assert_eq!(s.history.undo.len(), base + 2);
    assert_eq!(opacity(&s, item, 1.0)["expression"]["enabled"], false);
    assert_eq!(alpha(&s, item, 1.0), 255, "disabled expression falls back to the property value");

    edit(&mut s, item, "layer.expressions", json!({"layers":[layer],"enabled":true})).unwrap();
    assert_eq!(opacity(&s, item, 1.0)["expression"]["enabled"], true);

    edit(&mut s, item, "prop.setExpression", json!({"layer":layer,"path":path,"expression":""})).unwrap();
    assert!(opacity(&s, item, 1.0)["expression"].is_null(), "empty text clears");
    assert_eq!(alpha(&s, item, 1.0), 255);

    s.undo().unwrap();
    assert_eq!(opacity(&s, item, 1.0)["expression"]["text"], "20");
    s.undo().unwrap();
    s.undo().unwrap();
    assert_eq!(opacity(&s, item, 1.0)["expression"]["enabled"], true);
    s.undo().unwrap();
    assert!(opacity(&s, item, 1.0)["expression"].is_null());
    assert_eq!(s.history.undo.len(), base);

    // Alt-click on the stopwatch: toggles the property's own reference on and off.
    edit(&mut s, item, "prop.setExpression", json!({"layer":layer,"path":path})).unwrap();
    assert_eq!(opacity(&s, item, 1.0)["expression"]["text"], "transform.opacity");
    edit(&mut s, item, "prop.setExpression", json!({"layer":layer,"path":path})).unwrap();
    assert!(opacity(&s, item, 1.0)["expression"].is_null());
}

#[test]
fn invalid_expressions_are_stored_with_their_error() {
    // Syntax error through the command: kept, switch left on (the reference motion graphics app 22.6), error reported,
    // the frame falls back to the pre-expression value.
    let (mut s, item, layer) = graphic(None);
    let r = edit(&mut s, item, "prop.setExpression", json!({"layer":layer,"path":"transform/opacity","expression":"time *"})).unwrap();
    assert!(r["results"][0]["error"].as_str().is_some_and(|e| e.contains("line 1")), "{r}");
    let o = opacity(&s, item, 1.0);
    assert_eq!(o["expression"]["text"], "time *");
    assert_eq!(o["expression"]["enabled"], true);
    assert!(o["expression"]["error"].as_str().is_some_and(|e| !e.is_empty()));
    assert_eq!(alpha(&s, item, 1.0), 255);

    // Runtime error on import: kept enabled, the frame falls back to the pre-expression value.
    let (s, item, _) = graphic(Some(("thisComp.layer(\"Missing\").transform.opacity", true)));
    let o = opacity(&s, item, 1.0);
    assert_eq!(o["expression"]["enabled"], true);
    assert!(o["expression"]["error"].as_str().is_some_and(|e| e.contains("Error")), "{o}");
    assert_eq!(o["expression"]["value"], 100.0);
    assert_eq!(alpha(&s, item, 1.0), 255);

    // Syntax error on import: stored as is, error shown.
    let (s, item, _) = graphic(Some(("[1, 2", true)));
    assert_eq!(opacity(&s, item, 1.0)["expression"]["text"], "[1, 2");
    assert!(opacity(&s, item, 1.0)["expression"]["error"].as_str().is_some());
}

#[test]
fn oversized_expression_command_changes_nothing() {
    let (mut s, item, layer) = graphic(None);
    let before = s.project.clone();
    let text = "1".repeat(64 * 1024 + 1);
    assert!(edit(&mut s, item, "prop.setExpression", json!({"layer":layer,"path":"transform/opacity","expression":text})).is_err());
    assert_eq!(s.project, before);
}

#[test]
fn runaway_expressions_stop_with_an_error() {
    for text in ["while (true) {}", "function f(n) { return n < 1 ? 0 : f(n - 1) + f(n - 1); } f(60)", "for (;;) { for (;;) {} }"] {
        let (s, item, _) = graphic(Some((text, true)));
        let started = std::time::Instant::now();
        let o = opacity(&s, item, 1.0);
        assert!(o["expression"]["error"].as_str().is_some(), "{text}: {o}");
        assert_eq!(alpha(&s, item, 1.0), 255, "{text}");
        assert!(started.elapsed().as_secs() < 20, "{text} took {:?}", started.elapsed());
    }
}
