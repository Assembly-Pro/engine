use assembly_engine::Session;
use serde_json::json;

#[test]
fn proposal_images_are_native_bounded_and_leave_live_editor_unchanged() {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":640,"height":360,"fps":30,"video":2})).unwrap();
    let context = s.execute("podcast.assistant.context", json!({})).unwrap();
    let request = json!({"revision":context["revision"],"sequence":context["sequence"],"state":context["state"],"commands":[
        {"id":"podcast.graphic.importScene","params":{"scene":context["sceneFormat"]["example"],"time":0}}
    ]});
    let project = s.project.clone();
    let state = serde_json::to_value(&s.state).unwrap();
    let undo = s.history.undo.len();
    let redo = s.history.redo.len();
    let revision = s.revision;
    let output = s.execute("podcast.assistant.render", json!({"time":assembly_time::TICKS_PER_SECOND,"width":320,"height":180,"request":request})).unwrap();
    assert_eq!(output["applied"], false);
    assert_eq!(output["frames"].as_array().unwrap().len(), 2);
    for (index, phase) in ["before", "after"].iter().enumerate() {
        let frame = &output["frames"][index];
        assert_eq!(frame["phase"], *phase);
        assert_eq!(frame["width"], 320);
        assert_eq!(frame["height"], 180);
        let png = assembly_project::gtemplate::base64_decode(frame["data"].as_str().unwrap()).unwrap();
        let image = image::load_from_memory(&png).unwrap();
        assert_eq!((image.width(), image.height()), (320, 180));
    }
    assert_ne!(output["frames"][0]["data"], output["frames"][1]["data"]);
    assert_eq!(s.project, project);
    assert_eq!(serde_json::to_value(&s.state).unwrap(), state);
    assert_eq!((s.history.undo.len(), s.history.redo.len(), s.revision), (undo, redo, revision));
    let current = s.execute("podcast.assistant.render", json!({"time":0})).unwrap();
    assert_eq!(current["frames"].as_array().unwrap().len(), 1);
}

#[test]
fn render_rejects_hostile_dimensions_times_and_stale_or_unsafe_plans() {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":640,"height":360,"fps":30})).unwrap();
    let context = s.execute("podcast.assistant.context", json!({})).unwrap();
    let before = s.project.clone();
    let revision = s.revision;
    for params in [
        json!({}),
        json!({"time":-1}),
        json!({"time":i64::MAX}),
        json!({"time":0,"width":0}),
        json!({"time":0,"width":1281}),
        json!({"time":0,"height":721}),
        json!({"time":0,"height":1.5}),
        json!({"time":0,"path":"/tmp/forbidden.png"}),
        json!({"time":0,"request":{"revision":revision+1,"sequence":context["sequence"],"state":context["state"],"commands":[]}}),
        json!({"time":0,"request":{"revision":revision,"sequence":context["sequence"],"state":context["state"],"commands":[{"id":"file.save","params":{}}]}}),
    ] {
        assert!(s.execute("podcast.assistant.render", params.clone()).is_err(), "accepted {params}");
        assert_eq!(s.project, before);
        assert_eq!(s.revision, revision);
    }
}
