use assembly_engine::{
    Session,
    workflow::{graph_artifacts, graph_lecture},
};
use assembly_project::ItemId;
use assembly_time::Tick;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};
static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Fixture {
    root: PathBuf,
    s: Session,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
fn fixture(edited: bool) -> Fixture {
    let root = std::env::temp_dir().join(format!("appa-graph-lecture-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("voice.wav"), assembly_media::wav::write_wav16(&vec![0.1; 8 * 8000], 1, 8000)).unwrap();
    std::fs::write(root.join("transcript.json"), b"{\"words\":[]}").unwrap();
    std::fs::write(root.join("edits.json"),serde_json::to_vec(&json!({"version":2,"episode":{"id":"lecture-fixture","title":"Synthetic lecture","durationSeconds":8,"sources":[{"id":"voice","role":"audio","file":"voice.wav"}]},"edits":[{"id":"cut-middle","kind":"cut","start":2,"end":3,"label":"Remove synthetic second","source":"ai","status":"approved"}]})).unwrap()).unwrap();
    let mut s = Session::default();
    s.execute("podcast.episode.import", json!({"path":root})).unwrap();
    if edited {
        s.execute("podcast.episode.applyCuts", json!({})).unwrap();
    }
    s.execute("file.saveAs", json!({"path":root.join("lecture.assembly")})).unwrap();
    Fixture { root, s }
}
fn binding(s: &Session) -> Value {
    json!({"project_path":s.path,"sequence":s.state.active_sequence.map(|id|id.0),"project_revision":s.revision})
}
fn spec(s: &Session) -> Value {
    let settings = &s.active_sequence().unwrap().settings;
    json!({"id":"title","source_id":"lecture-title","start":1,"end":5,"title":"Synthetic source scene","scene":{"version":2,"width":settings.width,"height":settings.height,"fps":settings.frame_rate.as_f64(),"duration":4,"source":{"format":"synthetic-authored-lecture"},"layers":[{"key":"title","name":"Authored title","kind":"text","text":"Original title","font":"Arial","style":"Regular","size":36,"position":[320,180],"fill":[1,1,1,1]}]}})
}
fn reviewed(f: &Fixture, spec: Value) -> Value {
    let file = f.root.join(format!("source-scenes-{}.json", NEXT.fetch_add(1, Ordering::Relaxed)));
    std::fs::write(&file, serde_json::to_vec(&json!({"version":1,"clock":"source","scenes":[spec]})).unwrap()).unwrap();
    let artifact = graph_artifacts::load(&f.s, &file, "scene-bundle", &BTreeMap::new(), &AtomicBool::new(false)).unwrap();
    graph_artifacts::review(&artifact, &json!({"approved":true,"artifact_sha256":artifact["sha256"]}), &AtomicBool::new(false)).unwrap()
}
fn plan(f: &mut Fixture, artifact: &Value) -> Value {
    let target = binding(&f.s);
    graph_lecture::plan(&mut f.s, &target, artifact, &AtomicBool::new(false)).unwrap()
}
fn apply(f: &mut Fixture, proposal: &Value) -> Value {
    graph_lecture::apply_candidate(&mut f.s, proposal, &AtomicBool::new(false)).unwrap()
}
fn receipts(s: &Session) -> Value {
    let seq = s.state.active_sequence.unwrap();
    serde_json::from_str(&s.project.podcast_episodes[&seq].documents["native-panel-media.json"]).unwrap()
}
#[test]
fn source_clock_scene_spans_retained_cut_windows_on_one_editable_composition() {
    let mut f = fixture(true);
    let authored = reviewed(&f, spec(&f.s));
    let before = f.s.project.clone();
    let revision = f.s.revision;
    let undo = f.s.history.undo.len();
    let proposal = plan(&mut f, &authored);
    assert_eq!(proposal["kind"], "lecture-scenes");
    assert_eq!(proposal["windows"]["title"], json!([{"start":1.0,"end":2.0,"sourceIn":0.0},{"start":2.0,"end":4.0,"sourceIn":2.0}]));
    assert_eq!(proposal["commands"][0]["id"], "podcast.episode.placePanelMedia");
    assert_eq!(proposal["commands"][0]["params"]["mode"], "upsert");
    assert_eq!(f.s.project, before);
    assert_eq!(f.s.revision, revision);
    assert_eq!(f.s.history.undo.len(), undo);
    apply(&mut f, &proposal);
    let placed = receipts(&f.s);
    let rows = placed["gfx"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["item"], rows[1]["item"]);
    let item = ItemId(rows[0]["item"].as_u64().unwrap());
    assert!(f.s.project.podcast_graphics.contains_key(&item));
    assert_eq!(rows[1]["sourceIn"], 2.0);
    assert_eq!(f.s.history.undo.len(), undo + 1);
    let after = f.s.project.clone();
    f.s.undo().unwrap();
    assert_eq!(f.s.project, before);
    f.s.redo().unwrap();
    assert_eq!(f.s.project, after);
}
#[test]
fn guarded_refinement_keeps_object_and_layer_ids_and_manual_edits() {
    let mut f = fixture(true);
    let original_spec = spec(&f.s);
    let authored = reviewed(&f, original_spec.clone());
    let initial = plan(&mut f, &authored);
    apply(&mut f, &initial);
    let placed = receipts(&f.s);
    let item = placed["gfx"][0]["item"].as_u64().unwrap();
    let inspected = f.s.execute("podcast.graphic.inspect", json!({"item":item})).unwrap();
    let layer = inspected["layers"].as_array().unwrap().iter().find(|l| l["text"] == "Original title").unwrap()["id"].clone();
    f.s.execute("podcast.graphic.command",json!({"item":item,"expectedRevision":inspected["generation"]["revision"],"commands":[{"id":"layer.setText","params":{"layer":layer,"text":"Manual corrected title"}}]})).unwrap();
    let current = f.s.execute("podcast.graphic.inspect", json!({"item":item})).unwrap();
    let mut refinement = original_spec;
    refinement["item"] = json!(item);
    refinement["expected_revision"] = current["generation"]["revision"].clone();
    refinement["expected_scene_sha256"] = json!(format!("{:x}", Sha256::digest(serde_json::to_vec(&current["generation"]["recipe"]).unwrap())));
    refinement["scene"]["layers"]
        .as_array_mut()
        .unwrap()
        .push(json!({"key":"accent","name":"Authored accent","kind":"rect","rect":[100,20],"position":[100,100],"fill":[1,0,0,1]}));
    let authored = reviewed(&f, refinement);
    let proposal = plan(&mut f, &authored);
    assert_eq!(proposal["commands"][0]["id"], "podcast.graphic.importScene");
    apply(&mut f, &proposal);
    let after = f.s.execute("podcast.graphic.inspect", json!({"item":item})).unwrap();
    assert!(after["layers"].as_array().unwrap().iter().any(|l| l["id"] == layer && l["text"] == "Manual corrected title"));
    assert!(receipts(&f.s)["gfx"].as_array().unwrap().iter().all(|r| r["item"].as_u64() == Some(item)));
}
#[test]
fn changed_native_mapping_source_bytes_or_reviewed_bundle_reject_before_candidate_mutation() {
    let mut f = fixture(true);
    let authored = reviewed(&f, spec(&f.s));
    let proposal = plan(&mut f, &authored);
    f.s.edit("Move original source clock", |project, state| {
        let q = project.sequence_mut(state.active_sequence.unwrap()).unwrap();
        q.audio_tracks[0].items[0].start += Tick::from_seconds_f64(0.5);
        Ok(())
    })
    .unwrap();
    let before = f.s.project.clone();
    assert!(graph_lecture::apply_candidate(&mut f.s, &proposal, &AtomicBool::new(false)).is_err());
    assert_eq!(f.s.project, before);
    let mut f = fixture(true);
    let authored = reviewed(&f, spec(&f.s));
    let proposal = plan(&mut f, &authored);
    std::fs::write(f.root.join("voice.wav"), b"changed recording").unwrap();
    let before = f.s.project.clone();
    assert!(graph_lecture::apply_candidate(&mut f.s, &proposal, &AtomicBool::new(false)).is_err());
    assert_eq!(f.s.project, before);
    let mut f = fixture(true);
    let authored = reviewed(&f, spec(&f.s));
    let proposal = plan(&mut f, &authored);
    std::fs::write(authored["path"].as_str().unwrap(), b"{}").unwrap();
    let before = f.s.project.clone();
    assert!(graph_lecture::apply_candidate(&mut f.s, &proposal, &AtomicBool::new(false)).is_err());
    assert_eq!(f.s.project, before);
}
#[test]
fn retimed_repeated_and_fully_removed_source_ranges_and_stale_bindings_are_explicit_errors() {
    let mut f = fixture(true);
    let mut removed = spec(&f.s);
    removed["start"] = json!(2);
    removed["end"] = json!(3);
    removed["scene"]["duration"] = json!(1);
    let authored = reviewed(&f, removed);
    let bound = binding(&f.s);
    assert!(graph_lecture::plan(&mut f.s, &bound, &authored, &AtomicBool::new(false)).unwrap_err().contains("retained"));
    let mut f = fixture(false);
    f.s.edit("Retime source", |project, state| {
        project.sequence_mut(state.active_sequence.unwrap()).unwrap().audio_tracks[0].items[0].speed = 2.0;
        Ok(())
    })
    .unwrap();
    let authored = reviewed(&f, spec(&f.s));
    let bound = binding(&f.s);
    assert!(graph_lecture::plan(&mut f.s, &bound, &authored, &AtomicBool::new(false)).unwrap_err().contains("Retimed"));
    let mut f = fixture(false);
    f.s.edit("Repeat source occurrence", |project, state| {
        let q = project.sequence_mut(state.active_sequence.unwrap()).unwrap();
        let mut repeated = q.audio_tracks[0].items[0].clone();
        repeated.start = Tick::from_seconds_f64(8.0);
        q.audio_tracks[0].items.push(repeated);
        Ok(())
    })
    .unwrap();
    let authored = reviewed(&f, spec(&f.s));
    let bound = binding(&f.s);
    assert!(graph_lecture::plan(&mut f.s, &bound, &authored, &AtomicBool::new(false)).unwrap_err().contains("Repeated"));
    let mut f = fixture(false);
    let authored = reviewed(&f, spec(&f.s));
    let mut bound = binding(&f.s);
    bound["project_revision"] = json!(0);
    assert!(graph_lecture::plan(&mut f.s, &bound, &authored, &AtomicBool::new(false)).is_err());
    let bound = binding(&f.s);
    assert!(graph_lecture::plan(&mut f.s, &bound, &authored, &AtomicBool::new(true)).unwrap_err().contains("cancelled"));
}
#[test]
fn stale_refinement_guards_and_moved_owned_graphic_fragments_are_never_silently_replaced() {
    let mut f = fixture(true);
    let base = spec(&f.s);
    let authored = reviewed(&f, base.clone());
    let proposal = plan(&mut f, &authored);
    apply(&mut f, &proposal);
    let owned = receipts(&f.s);
    let item = owned["gfx"][0]["item"].as_u64().unwrap();
    let inspected = f.s.execute("podcast.graphic.inspect", json!({"item":item})).unwrap();
    let mut refinement = base;
    refinement["item"] = json!(item);
    refinement["expected_revision"] = json!(999);
    refinement["expected_scene_sha256"] = json!("0".repeat(64));
    let authored = reviewed(&f, refinement.clone());
    let bound = binding(&f.s);
    assert!(graph_lecture::plan(&mut f.s, &bound, &authored, &AtomicBool::new(false)).unwrap_err().contains("revision"));
    refinement["expected_revision"] = inspected["generation"]["revision"].clone();
    refinement["expected_scene_sha256"] = json!(format!("{:x}", Sha256::digest(serde_json::to_vec(&inspected["generation"]["recipe"]).unwrap())));
    let clip = owned["gfx"][0]["clip"].as_u64().unwrap();
    f.s.edit("Move graphic manually", |project, state| {
        let q = project.sequence_mut(state.active_sequence.unwrap()).unwrap();
        for track in &mut q.video_tracks {
            if let Some(c) = track.items.iter_mut().find(|c| c.id.0 == clip) {
                c.start += Tick::from_seconds_f64(0.25);
            }
        }
        Ok(())
    })
    .unwrap();
    let authored = reviewed(&f, refinement);
    let bound = binding(&f.s);
    let before = f.s.project.clone();
    assert!(graph_lecture::plan(&mut f.s, &bound, &authored, &AtomicBool::new(false)).is_err());
    assert_eq!(f.s.project, before);
}

fn navigation_spec(s: &Session, role: &str) -> Value {
    let mut scene = spec(s);
    scene["role"] = json!(role);
    scene
}
fn navigation_plan(f: &mut Fixture, authored: &Value, role: &str) -> Value {
    let target = binding(&f.s);
    graph_lecture::plan_navigation(&mut f.s, &target, authored, role, &AtomicBool::new(false)).unwrap()
}
#[test]
fn navigation_stages_map_retained_windows_to_dedicated_lanes_and_preserve_other_graphics() {
    let mut f = fixture(true);
    let editorial = reviewed(&f, spec(&f.s));
    let proposal = plan(&mut f, &editorial);
    apply(&mut f, &proposal);
    let existing = receipts(&f.s)["gfx"].clone();
    for (role, group) in [("lecture-band", "frame"), ("chapter-card", "chapter")] {
        let authored = reviewed(&f, navigation_spec(&f.s, role));
        let before = f.s.project.clone();
        let proposal = navigation_plan(&mut f, &authored, role);
        assert_eq!(f.s.project, before);
        assert_eq!(proposal["scene_role"], role);
        assert_eq!(proposal["placement_group"], group);
        assert_eq!(proposal["operation_counts"], json!({"add":1,"update":0,"unchanged":0}));
        assert_eq!(proposal["windows"]["title"], json!([{"start":1.0,"end":2.0,"sourceIn":0.0},{"start":2.0,"end":4.0,"sourceIn":2.0}]));
        let undo = f.s.history.undo.len();
        apply(&mut f, &proposal);
        assert_eq!(f.s.history.undo.len(), undo + 1);
        let rows = receipts(&f.s)[group].clone();
        assert_eq!(rows.as_array().unwrap().len(), 2);
        assert_eq!(rows[0]["item"], rows[1]["item"]);
        assert_eq!(receipts(&f.s)["gfx"], existing);
        let generated = f.s.project.clone();
        f.s.undo().unwrap();
        assert_eq!(f.s.project, before);
        f.s.redo().unwrap();
        assert_eq!(f.s.project, generated);
    }
}
#[test]
fn navigation_reruns_and_reopen_keep_the_same_objects_and_manual_layer_edits() {
    for (role, group) in [("lecture-band", "frame"), ("chapter-card", "chapter")] {
        let mut f = fixture(true);
        let authored = reviewed(&f, navigation_spec(&f.s, role));
        let proposal = navigation_plan(&mut f, &authored, role);
        apply(&mut f, &proposal);
        let rows = receipts(&f.s)[group].clone();
        let item = rows[0]["item"].as_u64().unwrap();
        let inspected = f.s.execute("podcast.graphic.inspect", json!({"item":item})).unwrap();
        let layer = inspected["layers"].as_array().unwrap().iter().find(|l| l["text"] == "Original title").unwrap()["id"].clone();
        f.s.execute("podcast.graphic.command",json!({"item":item,"expectedRevision":inspected["generation"]["revision"],"commands":[{"id":"layer.setText","params":{"layer":layer,"text":"Manual chapter correction"}}]})).unwrap();
        let path = f.root.join("lecture.assembly");
        f.s.execute("file.saveAs", json!({"path":path})).unwrap();
        let mut reopened = Session::default();
        reopened.execute("file.open", json!({"path":path})).unwrap();
        f.s = reopened;
        let before = f.s.project.clone();
        let proposal = navigation_plan(&mut f, &authored, role);
        assert_eq!(proposal["operation_counts"]["unchanged"], 1);
        apply(&mut f, &proposal);
        assert_eq!(f.s.project, before);
        assert_eq!(receipts(&f.s)[group], rows);
        let after = f.s.execute("podcast.graphic.inspect", json!({"item":item})).unwrap();
        assert!(after["layers"].as_array().unwrap().iter().any(|l| l["id"] == layer && l["text"] == "Manual chapter correction"));
    }
}
#[test]
fn navigation_requires_exact_roles_and_rejects_stale_files_and_moved_owned_windows() {
    let mut f = fixture(true);
    let authored = reviewed(&f, navigation_spec(&f.s, "chapter-card"));
    let target = binding(&f.s);
    assert!(graph_lecture::plan_navigation(&mut f.s, &target, &authored, "lecture-band", &AtomicBool::new(false)).unwrap_err().contains("role lecture-band"));
    assert!(graph_lecture::plan_navigation(&mut f.s, &target, &authored, "unknown", &AtomicBool::new(false)).is_err());
    let proposal = navigation_plan(&mut f, &authored, "chapter-card");
    std::fs::write(authored["path"].as_str().unwrap(), b"{}").unwrap();
    let before = f.s.project.clone();
    assert!(graph_lecture::apply_candidate(&mut f.s, &proposal, &AtomicBool::new(false)).is_err());
    assert_eq!(f.s.project, before);
    let authored = reviewed(&f, navigation_spec(&f.s, "chapter-card"));
    let proposal = navigation_plan(&mut f, &authored, "chapter-card");
    apply(&mut f, &proposal);
    let clip = receipts(&f.s)["chapter"][0]["clip"].as_u64().unwrap();
    f.s.edit("Move owned card", |project, state| {
        let q = project.sequence_mut(state.active_sequence.unwrap()).unwrap();
        q.find_item_mut(assembly_project::ClipId(clip)).unwrap().1.start += Tick::from_seconds_f64(0.25);
        Ok(())
    })
    .unwrap();
    let target = binding(&f.s);
    let before = f.s.project.clone();
    assert!(graph_lecture::plan_navigation(&mut f.s, &target, &authored, "chapter-card", &AtomicBool::new(false)).is_err());
    assert_eq!(f.s.project, before);
}
#[test]
fn navigation_refines_existing_authored_card_without_creating_a_duplicate() {
    let mut f = fixture(false);
    let mut card = navigation_spec(&f.s, "chapter-card");
    f.s.execute("podcast.episode.placePanelMedia", json!({"group":"chapter","mode":"upsert","overlays":[{"id":"chapter-1/0","sourceId":"lecture-title","label":"Existing chapter","start":1,"end":5,"sourceIn":0,"scene":card["scene"]}]})).unwrap();
    let item = receipts(&f.s)["chapter"][0]["item"].as_u64().unwrap();
    let authored = reviewed(&f, card.clone());
    let target = binding(&f.s);
    assert!(graph_lecture::plan_navigation(&mut f.s, &target, &authored, "chapter-card", &AtomicBool::new(false)).unwrap_err().contains("refinement"));
    let inspected = f.s.execute("podcast.graphic.inspect", json!({"item":item})).unwrap();
    card["item"] = json!(item);
    card["expected_revision"] = inspected["generation"]["revision"].clone();
    card["expected_scene_sha256"] = json!(format!("{:x}", Sha256::digest(serde_json::to_vec(&inspected["generation"]["recipe"]).unwrap())));
    card["scene"]["layers"][0]["text"] = json!("Refined chapter title");
    let authored = reviewed(&f, card);
    let proposal = navigation_plan(&mut f, &authored, "chapter-card");
    assert_eq!(proposal["operation_counts"]["update"], 1);
    apply(&mut f, &proposal);
    assert_eq!(receipts(&f.s)["chapter"].as_array().unwrap().len(), 1);
    assert_eq!(receipts(&f.s)["chapter"][0]["item"], item);
    assert_eq!(receipts(&f.s)["chapter"][0]["id"], "chapter-1/0");
}
#[test]
fn navigation_role_enum_is_bounded_and_catalog_adapters_are_executable() {
    let f = fixture(false);
    let mut card = navigation_spec(&f.s, "chapter-card");
    card["role"] = json!("arbitrary-command");
    let file = f.root.join("invalid-role.json");
    std::fs::write(&file, serde_json::to_vec(&json!({"version":1,"clock":"source","scenes":[card]})).unwrap()).unwrap();
    assert!(graph_artifacts::load(&f.s, &file, "scene-bundle", &BTreeMap::new(), &AtomicBool::new(false)).unwrap_err().contains("role"));
    for id in ["lecture.band.plan", "lecture.chapters.plan"] {
        let catalog = assembly_engine::workflow::node_registry::catalog();
        let node = catalog.iter().find(|node| node.id == id).unwrap();
        assert!(node.adapter.is_some());
        assert_eq!(node.availability, assembly_engine::workflow::node_registry::Availability::Available);
    }
}

#[test]
fn identical_guarded_navigation_refinement_reruns_without_changing_revision_or_manual_layers() {
    let mut f = fixture(false);
    let mut card = navigation_spec(&f.s, "chapter-card");
    f.s.execute("podcast.episode.placePanelMedia", json!({"group":"chapter","mode":"upsert","overlays":[{"id":"chapter-1/0","sourceId":"lecture-title","label":"Existing chapter","start":1,"end":5,"sourceIn":0,"scene":card["scene"]}]})).unwrap();
    let item = receipts(&f.s)["chapter"][0]["item"].as_u64().unwrap();
    let inspected = f.s.execute("podcast.graphic.inspect", json!({"item":item})).unwrap();
    let layer = inspected["layers"].as_array().unwrap().iter().find(|l| l["text"] == "Original title").unwrap()["id"].clone();
    f.s.execute("podcast.graphic.command",json!({"item":item,"expectedRevision":inspected["generation"]["revision"],"commands":[{"id":"layer.setText","params":{"layer":layer,"text":"Manually corrected chapter"}}]})).unwrap();
    let inspected = f.s.execute("podcast.graphic.inspect", json!({"item":item})).unwrap();
    card["item"] = json!(item);
    card["expected_revision"] = inspected["generation"]["revision"].clone();
    card["expected_scene_sha256"] = json!(format!("{:x}", Sha256::digest(serde_json::to_vec(&inspected["generation"]["recipe"]).unwrap())));
    let authored = reviewed(&f, card);
    let before = f.s.project.clone();
    let revision = f.s.revision;
    let undo = f.s.history.undo.len();
    for _ in 0..2 {
        let proposal = navigation_plan(&mut f, &authored, "chapter-card");
        assert_eq!(proposal["operation_counts"], json!({"add":0,"update":0,"unchanged":1}));
        assert_eq!(proposal["commands"], json!([]));
        apply(&mut f, &proposal);
        assert_eq!(f.s.project, before);
        assert_eq!(f.s.revision, revision);
        assert_eq!(f.s.history.undo.len(), undo);
        let current = f.s.execute("podcast.graphic.inspect", json!({"item":item})).unwrap();
        assert_eq!(current["generation"]["revision"], inspected["generation"]["revision"]);
        assert!(current["layers"].as_array().unwrap().iter().any(|l| l["id"] == layer && l["text"] == "Manually corrected chapter"));
    }
    let mut stale = authored["payload"]["scenes"][0].clone();
    stale["expected_revision"] = json!(999999);
    let stale = reviewed(&f, stale);
    let target = binding(&f.s);
    assert!(graph_lecture::plan_navigation(&mut f.s, &target, &stale, "chapter-card", &AtomicBool::new(false)).unwrap_err().contains("revision"));
    assert_eq!(f.s.project, before);
}
