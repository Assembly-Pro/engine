use assembly_engine::{Services, Session};
use assembly_media::{FrameRequest, Generator, generators::GeneratorSource};
use assembly_motion_engine as ec;
use assembly_project::ItemId;
use assembly_time::{FrameRate, Tick};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};

struct Files(BTreeMap<String, Vec<u8>>);
impl Services for Files {
    fn read_file(&self, path: &str) -> std::io::Result<Vec<u8>> {
        self.0.get(path).cloned().ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound))
    }
    fn write_file(&self, _: &str, _: &[u8]) -> std::io::Result<()> {
        panic!("Source package is read-only");
    }
}
fn fixture(overlays: Value, decisions: Value, overrides: Option<Value>) -> Session {
    let mut image = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(48, 32, image::Rgba([245, 50, 20, 255])))
        .write_to(&mut image, image::ImageFormat::Png)
        .unwrap();
    let mut files = BTreeMap::from([
        ("/pod/art.png".into(), image.into_inner()),
        (
            "/pod/edits.json".into(),
            serde_json::to_vec(&json!({"version":2,"episode":{"id":"independent","title":"Different Show","durationSeconds":10,
            "sources":[{"id":"main","role":"video","file":"main.camera"}]},"edits":[]}))
            .unwrap(),
        ),
        ("/pod/graphics-edits.json".into(), serde_json::to_vec(&json!({"overlays":overlays})).unwrap()),
        ("/pod/graphics-decisions.json".into(), serde_json::to_vec(&decisions).unwrap()),
        ("/pod/main.camera".into(), vec![1]),
    ]);
    if let Some(overrides) = overrides {
        files.insert("/pod/premiere-overrides.json".into(), serde_json::to_vec(&overrides).unwrap());
    }
    let mut s = Session::new(Arc::new(Files(files)));
    s.media.register_opener(|name, _| {
        name.ends_with(".camera").then(|| {
            Ok(Arc::new(GeneratorSource::new(Generator::BarsAndTone, 640, 360, FrameRate::FPS_25, Tick::from_seconds_f64(10.0)))
                as assembly_media::SharedSource)
        })
    });
    s.execute("podcast.episode.import", json!({"path":"/pod"})).unwrap();
    s
}
fn overlay(kind: &str, content: Value) -> Value {
    json!({"id":"graphic","element":kind,"start":2,"end":8,"content":content})
}
fn composition(s: &Session) -> ec::project::Comp {
    let graphic = s.project.podcast_graphics.values().next().unwrap();
    ec::project::Project::from_json(&graphic.project).unwrap().comp(ec::project::ItemId(graphic.comp)).unwrap().clone()
}
fn text(comp: &ec::project::Comp, name: &str) -> String {
    comp.layers.iter().find(|l| l.name == name).unwrap().props.prop("text/sourceText").unwrap().value.as_text().unwrap().text.clone()
}
fn pixels(s: &Session, time: f64) -> Vec<u8> {
    let item = *s.project.podcast_graphics.keys().next().unwrap();
    s.source(item).unwrap().video_frame(FrameRequest::full(Tick::from_seconds_f64(time))).unwrap().to_rgba8()
}

#[test]
fn process_has_editable_causal_arrows_numbered_nodes_and_absolute_cues() {
    let mut s = fixture(
        json!([overlay(
            "process_flow",
            json!({"title":"A process","steps":[
        {"label":"Intake","sub":"Raw source"},{"label":"Review","_cueAt":4},{"label":"Deliver","_cueAt":6}]})
        )]),
        json!({}),
        None,
    );
    s.execute("podcast.episode.applyEdits", json!({})).unwrap();
    let comp = composition(&s);
    assert_eq!(text(&comp, "Step 2 label"), "2. Review");
    let node = comp.layers.iter().find(|l| l.name == "Step 2 node").unwrap();
    assert_eq!(node.in_point, ec::time::Tick::from_seconds_f64(2.0));
    assert_eq!(comp.layers.iter().filter(|l| l.name.contains("connector")).count(), 6, "two shafts and four arrowhead shapes");
    assert_ne!(pixels(&s, 1.0), pixels(&s, 5.0), "progressive nodes must render at their cue times");
}

#[test]
fn feedback_cycle_closes_and_preserves_balancing_polarity() {
    let mut s =
        fixture(json!([overlay("feedback_loop", json!({"title":"Correction","type":"balancing","nodes":["Demand","Price","Supply"]}))]), json!({}), None);
    s.execute("podcast.episode.applyEdits", json!({})).unwrap();
    let comp = composition(&s);
    assert!(comp.layers.iter().any(|l| l.name == "Edge 3 to 1"));
    assert_eq!(text(&comp, "Edge 3 polarity"), "−");
    assert_eq!(text(&comp, "Edge 1 polarity"), "+");
    assert_eq!(text(&comp, "Loop polarity"), "B · Balancing");
}

#[test]
fn worked_example_preserves_numbers_final_result_and_traveling_token() {
    let mut s = fixture(
        json!([overlay(
            "worked_example",
            json!({"token":"$10","steps":[
        {"label":"Start","value":10,"at":0},{"label":"Double","value":20,"note":"Two rounds","at":0.5}]})
        )]),
        json!({}),
        None,
    );
    s.execute("podcast.episode.applyEdits", json!({})).unwrap();
    let comp = composition(&s);
    assert_eq!(text(&comp, "Step 2 detail"), "20\nTwo rounds");
    assert_eq!(text(&comp, "Token at step 1"), "$10");
    let a = comp.layers.iter().find(|l| l.name == "Token at step 1").unwrap();
    let b = comp.layers.iter().find(|l| l.name == "Token at step 2").unwrap();
    assert_eq!(a.out_point, b.in_point);
    assert_eq!(b.in_point, ec::time::Tick::from_seconds_f64(3.0));
    assert!(comp.layers.iter().any(|l| l.name == "Step 2 node"));
}

#[test]
fn timed_scene_ledger_terms_replace_parent_headings_without_duplicate_guests() {
    let mut s = fixture(
        json!([
            overlay("list_scene",json!({"title":"Parent only","slides":[
                {"at":2,"plate":"ledger","title":"Useful properties","items":[{"term":"Portable","note":"Easy to move"},{"term":"Durable","note":"Lasts longer"}]},
                {"at":5,"plate":"statement","title":"A new thought","body":"Keep this context"}]})),
            {"id":"hosted","element":"definition","start":2,"end":4,"content":{"term":"Duplicate","hostedRender":"scene"}}
        ]),
        json!({}),
        None,
    );
    s.execute("podcast.episode.applyEdits", json!({})).unwrap();
    assert_eq!(s.project.podcast_graphics.len(), 1);
    let comp = composition(&s);
    assert_eq!(text(&comp, "Slide 1 ledger 1"), "Portable\nEasy to move");
    assert!(!comp.layers.iter().any(|l| l.name == "Heading"));
    let a = comp.layers.iter().find(|l| l.name == "Slide 1 heading").unwrap();
    let b = comp.layers.iter().find(|l| l.name == "Slide 2 heading").unwrap();
    assert_eq!(a.out_point, b.in_point);
    assert_eq!(b.in_point, ec::time::Tick::from_seconds_f64(3.0));
    assert_ne!(pixels(&s, 1.0), pixels(&s, 4.0));
}

#[test]
fn native_taxonomy_analogy_and_cycle_preserve_their_relationships() {
    for (kind, c, layer, expected) in [
        (
            "taxonomy",
            json!({"parent":"Money","branches":[{"label":"Commodity","gloss":"Has intrinsic use","example":"Gold"},{"label":"Fiat","gloss":"Declared tender"}]}),
            "Branch 1 detail",
            "Has intrinsic use\nGold",
        ),
        (
            "analogy_map",
            json!({"familiar":{"label":"A reservoir","caption":"Stores water"},"concept":{"label":"Savings","caption":"Stores purchasing power"},"bridge":"A buffer against shortages"}),
            "Shared property",
            "A buffer against shortages",
        ),
        ("cycle_diagram", json!({"steps":["Plan","Do","Review"]}), "Node 3 label", "Review"),
    ] {
        let mut s = fixture(json!([overlay(kind, c)]), json!({}), None);
        let result = s.execute("podcast.episode.applyEdits", json!({})).unwrap();
        assert!(result["appliedDecisions"].as_array().unwrap().contains(&json!("graphic")));
        let comp = composition(&s);
        assert_eq!(text(&comp, layer), expected);
        if kind == "cycle_diagram" {
            assert!(comp.layers.iter().any(|l| l.name == "Edge 3 to 1"));
        }
    }
}

#[test]
fn triage_import_only_places_selected_graphics_and_keeps_style_boundaries_explicit() {
    let mut selected = overlay("definition", json!({"term":"Before","definition":"A definition"}));
    selected["id"] = json!("selected");
    let mut skipped = overlay("definition", json!({"term":"Skipped"}));
    skipped["id"] = json!("skipped");
    let mut s = fixture(
        json!([selected, skipped, overlay("title_card", json!({"title":"Undecided"}))]),
        json!({"decisions":{"selected":{"op":"content","content":{"term":"Chosen"}}}}),
        Some(json!({"version":1,"episodeId":"independent","graphicsTriage":{
            "status":{"selected":"approved","skipped":"dismissed"},"style":{"selected":"dictionary"},"promoted":{"selected":true}}})),
    );
    let result = s.execute("podcast.episode.applyEdits", json!({})).unwrap();
    assert_eq!(s.project.podcast_graphics.len(), 1);
    assert_eq!(text(&composition(&s), "Heading"), "Chosen");
    let retained = result["retained"].as_array().unwrap();
    assert!(retained.iter().any(|v| v.as_str().unwrap().contains("saved style dictionary")));
    assert!(retained.iter().any(|v| v.as_str().unwrap().contains("saved promotion")));
}

#[test]
fn malformed_diagrams_and_scene_cues_fail_atomically_without_an_undo_step() {
    for c in [
        overlay("process_flow", json!({"steps":[]})),
        overlay("process_flow", json!({"steps":[{"label":"First","_cueAt":5},{"label":"Earlier","_cueAt":3}]})),
        overlay("feedback_loop", json!({"nodes":["Only one"]})),
        overlay("list_scene", json!({"slides":[{"at":2,"title":"First"},{"at":9,"title":"Too late"}]})),
    ] {
        let mut s = fixture(json!([c]), json!({}), None);
        let before = s.project.clone();
        assert!(s.execute("podcast.episode.applyEdits", json!({})).is_err());
        assert_eq!(s.project, before);
        s.undo().unwrap();
        assert!(s.project.podcast_episodes.is_empty(), "failure must leave import as the latest undo step");
    }
}

#[test]
fn structured_graphics_share_edit_undo_reopen_and_source_preservation() {
    let mut s = fixture(json!([overlay("process_flow", json!({"steps":["Intake","Review"]}))]), json!({}), None);
    let before = s.project.clone();
    let source = s.state.active_sequence.unwrap();
    let documents = before.podcast_episodes[&source].documents.clone();
    s.execute("podcast.episode.applyEdits", json!({})).unwrap();
    let applied = s.project.clone();
    let comp = composition(&s);
    let item = *s.project.podcast_graphics.keys().next().unwrap();
    let layer = comp.layers.iter().find(|l| l.name == "Step 1 label").unwrap().id.0;
    let initial = pixels(&s, 4.0);
    s.execute(
        "podcast.graphic.command",
        json!({"item":item.0,"commands":[
            {"id":"layer.setText","params":{"layer":layer,"text":"Changed native label"}}
        ]}),
    )
    .unwrap();
    let changed = pixels(&s, 4.0);
    assert_ne!(initial, changed);
    s.undo().unwrap();
    assert_eq!(s.project, applied);
    s.redo().unwrap();
    assert_eq!(pixels(&s, 4.0), changed);
    let saved = assembly_format::encode(&s.project, true).unwrap();
    let mut reopened = Session::default();
    reopened.project = Arc::new(assembly_format::decode(&saved).unwrap().project);
    assert_eq!(pixels(&reopened, 4.0), changed);
    assert_eq!(s.project.podcast_episodes[&source].documents, documents);
    s.undo().unwrap();
    s.undo().unwrap();
    assert_eq!(s.project, before, "one undo removes the complete applied version");
    assert_eq!(s.project.sequence(ItemId(source.0)), before.sequence(source));
}

#[test]
fn numeric_stat_keeps_its_explanatory_caption() {
    let mut s = fixture(json!([overlay("stat_callout", json!({"figure":42,"caption":"Completed episodes"}))]), json!({}), None);
    s.execute("podcast.episode.applyEdits", json!({})).unwrap();
    assert_eq!(text(&composition(&s), "Detail 1"), "42\nCompleted episodes");
}

#[test]
fn partially_aligned_steps_fill_missing_cues_between_spoken_anchors() {
    let mut s = fixture(
        json!([overlay(
            "process_flow",
            json!({"steps":[
                {"label":"First","_cueAt":4}, {"label":"Unaligned"},
                {"label":"Next anchor","_cueAt":7}, {"label":"Result"}
            ]})
        )]),
        json!({}),
        None,
    );
    s.execute("podcast.episode.applyEdits", json!({})).unwrap();
    let comp = composition(&s);
    for (i, time) in [2.0, 3.5, 5.0, 5.5].iter().enumerate() {
        let name = format!("Step {} node", i + 1);
        let node = comp.layers.iter().find(|l| l.name == name).unwrap();
        // The composition stores timing on its 25 fps frame grid.
        assert_eq!(node.in_point.0, FrameRate::FPS_25.snap(Tick::from_seconds_f64(*time)).0);
    }
}

#[test]
fn illustrated_steps_preserve_asset_cues_editing_undo_and_reopen() {
    for kind in ["process_flow", "worked_example"] {
        let mut s = fixture(
            json!([overlay(
                kind,
                json!({"title":"An illustrated process", "steps":[
                    {"label":"Input", "image":"art.png", "_cueAt":2},
                    {"label":"Output", "image":"art.png", "_cueAt":5}
                ]})
            )]),
            json!({}),
            None,
        );
        let before = s.project.clone();
        s.execute("podcast.episode.applyEdits", json!({})).unwrap();
        let comp = composition(&s);
        let image = comp.layers.iter().find(|l| l.name == "Step 2 illustration").unwrap();
        assert_eq!(image.in_point, ec::time::Tick::from_seconds_f64(3.0));
        assert_eq!(image.out_point, ec::time::Tick::from_seconds_f64(6.0));
        assert!(matches!(image.source, ec::project::LayerSource::Footage { .. }));
        let item = *s.project.podcast_graphics.keys().next().unwrap();
        let original = pixels(&s, 4.0);
        s.execute(
            "podcast.graphic.command",
            json!({"item":item.0,"commands":[
                {"id":"prop.set","params":{"layer":image.id.0,"path":"transform/scale","value":[0,0,100]}}
            ]}),
        )
        .unwrap();
        let changed = pixels(&s, 4.0);
        assert_ne!(original, changed, "the artwork must contribute visible pixels");
        s.undo().unwrap();
        assert_eq!(original, pixels(&s, 4.0));
        s.redo().unwrap();
        let mut reopened = Session::new(s.services.clone());
        reopened.project = Arc::new(assembly_format::decode(&assembly_format::encode(&s.project, true).unwrap()).unwrap().project);
        assert_eq!(changed, pixels(&reopened, 4.0));
        let source = *before.podcast_episodes.keys().next().unwrap();
        assert_eq!(s.project.podcast_episodes[&source].documents, before.podcast_episodes[&source].documents);
        s.undo().unwrap();
        s.undo().unwrap();
        assert_eq!(s.project, before);
    }
}

#[test]
fn analogy_artwork_on_either_side_is_editable_and_keeps_the_comparison() {
    let mut s = fixture(
        json!([overlay(
            "analogy_map",
            json!({
                "familiar":{"label":"Reservoir", "caption":"Stores water", "image":"art.png"},
                "concept":{"label":"Savings", "caption":"Stores purchasing power", "image":"art.png"},
                "bridge":"A buffer against shortages"
            })
        )]),
        json!({}),
        None,
    );
    let result = s.execute("podcast.episode.applyEdits", json!({})).unwrap();
    assert!(result["appliedDecisions"].as_array().unwrap().contains(&json!("graphic")));
    let comp = composition(&s);
    assert_eq!(text(&comp, "Shared property"), "A buffer against shortages");
    for name in ["familiar illustration", "concept illustration"] {
        assert!(comp.layers.iter().any(|l| l.name == name && matches!(l.source, ec::project::LayerSource::Footage { .. })));
    }
    assert_ne!(pixels(&s, 1.0), pixels(&s, 4.0));
}

#[test]
fn missing_or_malformed_diagram_artwork_fails_the_whole_apply_atomically() {
    for asset in [json!("missing.png"), json!(""), json!({"url":"art.png"}), json!(27)] {
        for graphic in [
            overlay("process_flow", json!({"steps":[{"label":"First", "image":"art.png"},{"label":"Second", "image":asset}]})),
            overlay("analogy_map", json!({"familiar":{"label":"Source","image":asset},"concept":{"label":"Meaning"}})),
        ] {
            let mut s = fixture(json!([graphic]), json!({}), None);
            let before = s.project.clone();
            assert!(s.execute("podcast.episode.applyEdits", json!({})).is_err());
            assert_eq!(s.project, before);
            s.undo().unwrap();
            assert!(s.project.podcast_episodes.is_empty());
        }
    }
}

#[test]
fn a_style_saved_in_the_package_is_reported_when_not_visually_reproduced() {
    let mut s = fixture(json!([overlay("stat_callout", json!({"figure":42,"caption":"Completed","style":"chip"}))]), json!({}), None);
    let result = s.execute("podcast.episode.applyEdits", json!({})).unwrap();
    assert!(result["retained"].as_array().unwrap().iter().any(|v| v.as_str().unwrap().contains("saved style chip")));
}
