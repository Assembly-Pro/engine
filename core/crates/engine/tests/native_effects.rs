//! The native Effects & Presets catalog: every listed effect applies to an embedded graphic layer
//! and renders a frame on the embedded CPU path; the property snapshot lists the layer's stack.
use assembly_engine::{Session, podcast_graphics};
use assembly_media::FrameRequest;
use assembly_project::ItemId;
use assembly_time::Tick;
use serde_json::json;

#[test]
fn every_native_catalog_effect_applies_and_renders_on_the_cpu_path() {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":64,"height":36,"fps":30,"video":1,"audio":1})).unwrap();
    let result = s
        .execute(
            "podcast.graphic.importScene",
            json!({"scene":{"version":1,"width":64,"height":36,"fps":30,"duration":2,"source":{"overlay":{"id":"native-fx"}},
                "layers":[{"key":"plate","name":"Plate","kind":"rect","rect":[30,20],"position":[32,18],"fill":[1,0,0,1]}]}}),
        )
        .unwrap();
    let item = ItemId(result["item"].as_u64().unwrap());
    let snapshot = podcast_graphics::motion_properties(&s, item, Tick::ZERO).unwrap();
    let layer = snapshot["layers"][0]["id"].as_u64().unwrap();
    assert_eq!(snapshot["layers"][0]["effects"], json!([]));
    let catalog = podcast_graphics::native_effects();
    assert!(catalog.len() > 200, "catalog lists the built-in visual effects ({})", catalog.len());
    assert!(!catalog.iter().any(|(_, _, c)| *c == "Audio" || *c == "Paint"));
    assert!(!catalog.iter().any(|(id, _, _)| *id == "ec.distort.warpstabilizer"));
    for (id, name, _) in catalog {
        let revision = podcast_graphics::motion_properties(&s, item, Tick::ZERO).unwrap()["revision"].clone();
        let history = s.history.undo.len();
        s.execute(
            "podcast.graphic.command",
            json!({"item":item.0,"expectedRevision":revision,"commands":[{"id":"effect.apply","params":{"layers":[layer],"effect":id}}]}),
        )
        .unwrap_or_else(|e| panic!("{id} ({name}) does not apply: {e}"));
        assert_eq!(s.history.undo.len(), history + 1, "{id}: one undo step");
        let fx = podcast_graphics::motion_properties(&s, item, Tick::ZERO).unwrap()["layers"][0]["effects"].clone();
        assert_eq!(fx[0]["matchId"], id);
        assert_eq!(fx[0]["enabled"], true);
        s.source(item).unwrap().video_frame(FrameRequest::full(Tick::from_seconds_f64(0.5))).unwrap_or_else(|e| panic!("{id} ({name}) does not render: {e}"));
        s.execute("edit.undo", json!({})).unwrap();
    }
}
