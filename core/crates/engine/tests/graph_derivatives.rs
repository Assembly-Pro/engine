use assembly_engine::{
    Session,
    workflow::graph_derivatives::{self, Environment, Kind},
};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};
static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Fixture {
    root: PathBuf,
    s: Session,
    selections: PathBuf,
    transcript: PathBuf,
    retain: bool,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        if !self.retain {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }
}
fn fixture() -> Fixture {
    let root = std::env::temp_dir().join(format!("appa-graph-derivatives-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    fixture_at(root, false)
}
fn fixture_at(root: PathBuf, retain: bool) -> Fixture {
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("voice.wav"), assembly_media::wav::write_wav16(&vec![0.1; 2 * 8000], 1, 8000)).unwrap();
    let transcript = root.join("transcript.json");
    std::fs::write(
        &transcript,
        serde_json::to_vec(
            &json!({"words":[{"word":"Synthetic","start":0,"end":0.4},{"word":"spoken","start":0.5,"end":0.9},{"word":"fixture","start":1,"end":1.5}]}),
        )
        .unwrap(),
    )
    .unwrap();
    std::fs::write(root.join("edits.json"),serde_json::to_vec(&json!({"version":2,"episode":{"id":"derivative-fixture","title":"Synthetic source","durationSeconds":2,"sources":[{"id":"main","role":"audio","file":"voice.wav"}]},"edits":[]})).unwrap()).unwrap();
    let selections = root.join("selections.json");
    std::fs::write(&selections,serde_json::to_vec(&json!({"version":1,"selectionMethod":"Human supplied synthetic regression excerpt","clips":[{"id":"spoken","title":"Synthetic clip","start":0,"end":1.5}],"thumbnails":[{"id":"frame","title":"Synthetic thumbnail","sourceSeconds":0.5}]})).unwrap()).unwrap();
    let mut s = Session::default();
    s.execute("podcast.episode.import", json!({"path":root})).unwrap();
    s.execute("file.saveAs", json!({"path":root.join("source.assembly")})).unwrap();
    Fixture { root, s, selections, transcript, retain }
}
fn binding(s: &Session) -> Value {
    json!({"project_path":s.path,"sequence":s.state.active_sequence.map(|id|id.0),"project_revision":s.revision})
}
fn output(f: &Fixture, name: &str) -> PathBuf {
    PathBuf::from(format!("{}.fcgraph-jobs", f.s.path.as_deref().unwrap())).join(name)
}
fn fake_environment() -> Environment {
    Environment { node: "node".into(), cli: std::env::current_exe().unwrap() }
}
#[test]
fn saved_selections_bind_exact_transcript_and_payload_without_user_hash_entry() {
    let f = fixture();
    let bound = graph_derivatives::load_selections(&f.selections, &f.transcript, &AtomicBool::new(false)).unwrap();
    assert_eq!(bound["contract"], "lecture-selections/1");
    assert_eq!(bound["sha256"].as_str().unwrap().len(), 64);
    assert_eq!(bound["transcript_sha256"].as_str().unwrap().len(), 64);
    assert_eq!(bound["payload"]["clips"][0]["id"], "spoken");
    assert_eq!(bound["payload"]["thumbnails"][0]["sourceSeconds"], 0.5);
    assert!(graph_derivatives::load_selections(&f.selections, &f.transcript, &AtomicBool::new(true)).unwrap_err().contains("cancelled"));
}
#[test]
fn malformed_ranges_unbounded_rows_unknown_actions_and_wrong_transcript_hash_fail() {
    let f = fixture();
    for payload in [
        json!({"clips":[{"id":"bad","title":"Bad","start":2,"end":1}]}),
        json!({"clips":[{"id":"bad","title":"Bad","start":0,"end":181}]}),
        json!({"clips":[{"id":"bad id","title":"Bad","start":0,"end":1}]}),
        json!({"version":2}),
        json!({"commands":[{"id":"file.new"}]}),
        json!({"transcriptSha256":"0".repeat(64)}),
    ] {
        std::fs::write(&f.selections, serde_json::to_vec(&payload).unwrap()).unwrap();
        assert!(graph_derivatives::load_selections(&f.selections, &f.transcript, &AtomicBool::new(false)).is_err());
    }
    let rows = vec![json!({"id":"many","title":"Many","start":0,"end":1}); 17];
    std::fs::write(&f.selections, serde_json::to_vec(&json!({"clips":rows})).unwrap()).unwrap();
    assert!(graph_derivatives::load_selections(&f.selections, &f.transcript, &AtomicBool::new(false)).is_err());
}
#[test]
fn explicit_camera_environment_and_native_binding_are_required_before_any_output() {
    let f = fixture();
    let selected = graph_derivatives::load_selections(&f.selections, &f.transcript, &AtomicBool::new(false)).unwrap();
    let root = output(&f, "invalid");
    assert!(
        graph_derivatives::prepare(
            &f.s,
            &binding(&f.s),
            &selected,
            Kind::Clips,
            &json!({"brand_name":"My explicit series"}),
            &root,
            &fake_environment(),
            &AtomicBool::new(false)
        )
        .unwrap_err()
        .contains("camera")
    );
    assert!(!root.exists());
    let mut stale = binding(&f.s);
    stale["project_path"] = json!("/tmp/other.assembly");
    assert!(
        graph_derivatives::prepare(
            &f.s,
            &stale,
            &selected,
            Kind::Clips,
            &json!({"camera_item":416,"brand_name":"My series"}),
            &root,
            &fake_environment(),
            &AtomicBool::new(false)
        )
        .is_err()
    );
    assert!(!root.exists());
    let environment = Environment { node: "node".into(), cli: "implicit-relative-cli".into() };
    assert!(
        graph_derivatives::prepare(
            &f.s,
            &binding(&f.s),
            &selected,
            Kind::Clips,
            &json!({"camera_item":416,"brand_name":"My series"}),
            &root,
            &environment,
            &AtomicBool::new(false)
        )
        .unwrap_err()
        .contains("explicitly")
    );
    assert!(!root.exists());
}
#[test]
fn changed_saved_selection_or_transcript_and_cancelled_attempt_never_start_the_worker() {
    let f = fixture();
    let selected = graph_derivatives::load_selections(&f.selections, &f.transcript, &AtomicBool::new(false)).unwrap();
    let root = output(&f, "changed");
    let settings = json!({"camera_item":1,"brand_name":"My series"});
    assert!(
        graph_derivatives::prepare(&f.s, &binding(&f.s), &selected, Kind::Clips, &settings, &root, &fake_environment(), &AtomicBool::new(true))
            .unwrap_err()
            .contains("cancelled")
    );
    std::fs::write(&f.selections, b"{\"clips\":[]}").unwrap();
    assert!(
        graph_derivatives::prepare(&f.s, &binding(&f.s), &selected, Kind::Clips, &settings, &root, &fake_environment(), &AtomicBool::new(false))
            .unwrap_err()
            .contains("changed")
    );
    assert!(!root.exists());
}

// Actual native CLI proof is explicitly opt-in after the coordinator rebuilds
// that binary. It creates synthetic ProRes footage and disposable native projects.
#[test]
#[ignore = "Requires explicit APPA_GRAPH_DERIVATIVES_CLI pointing at the rebuilt native CLI"]
fn real_native_clip_and_thumbnail_are_editable_files_with_native_png_proofs() {
    use assembly_media::{Generator, MediaSource, generators::GeneratorSource};
    use assembly_project::{ItemKind, Label, MediaClip, MediaRef, Project, SequenceSettings, TrackKind};
    use assembly_time::{FrameRate, Tick, TimeRange};
    use std::sync::Arc;
    let mut f = match std::env::var_os("APPA_GRAPH_DERIVATIVES_PROOF_DIR") {
        Some(path) => {
            let path = PathBuf::from(path);
            assert!(path.is_absolute(), "Proof directory must be absolute and fresh");
            fixture_at(path, true)
        }
        None => fixture(),
    };
    let camera = f.root.join("camera.mov");
    let rate = FrameRate::FPS_30;
    let duration = Tick::from_seconds_f64(2.0);
    let source = Arc::new(GeneratorSource::new(Generator::BarsAndTone, 64, 36, rate, duration));
    let mut project = Project::new("Synthetic camera fixture");
    let media = project.add_item(
        "Synthetic source",
        Label::Blue,
        ItemKind::Media(MediaClip {
            media: MediaRef::Generator(Generator::BarsAndTone),
            info: source.info().clone(),
            interpret: Default::default(),
            mark_in: None,
            mark_out: None,
            markers: vec![],
            offline: false,
            proxy: None,
            identity: None,
        }),
        None,
    );
    let seq = project.new_sequence("Synthetic camera", SequenceSettings { width: 64, height: 36, frame_rate: rate, ..Default::default() }, 1, 1, None);
    for kind in [TrackKind::Video, TrackKind::Audio] {
        let clip = project.make_track_item(media, kind, Tick::ZERO, TimeRange::new(Tick::ZERO, duration), rate).unwrap();
        let q = project.sequence_mut(seq).unwrap();
        if kind == TrackKind::Video { q.video_tracks[0].items.push(clip) } else { q.audio_tracks[0].items.push(clip) }
    }
    let provider = move |id| (id == media).then(|| source.clone() as assembly_media::SharedSource);
    assembly_export::export(
        &Arc::new(project),
        seq,
        &assembly_export::ExportSettings { format: assembly_export::Format::ProRes, path: camera.to_string_lossy().into_owned(), ..Default::default() },
        &provider,
        &Default::default(),
    )
    .unwrap();
    let imported = f.s.execute("file.import", json!({"paths":[camera]})).unwrap();
    let camera = assembly_project::ItemId(imported["items"][0].as_u64().unwrap());
    f.s.edit("Place explicit synthetic camera clock", |project, state| {
        let seq = state.active_sequence.unwrap();
        let rate = project.sequence(seq).unwrap().settings.frame_rate;
        let mut clip = project.make_track_item(camera, TrackKind::Video, Tick::ZERO, TimeRange::new(Tick::ZERO, duration), rate).unwrap();
        let dimensions = (project.sequence(seq).unwrap().settings.width, project.sequence(seq).unwrap().settings.height);
        for effect in &mut clip.effects {
            assembly_project::resolve_auto_points(effect, dimensions, (64, 36));
        }
        project.sequence_mut(seq).unwrap().video_tracks[0].items.push(clip);
        Ok(())
    })
    .unwrap();
    // Both helpers must use the same externally rebuilt CLI; workers read the
    // host variable themselves. Never mutate process environment in parallel tests.
    let cli = std::env::var_os("APPA_GRAPH_DERIVATIVES_CLI").map(PathBuf::from).expect("Explicit rebuilt CLI required");
    let worker_cli = std::env::var_os("APPA_LECTURE_NATIVE_CLI").map(PathBuf::from).expect("Supply matching host worker CLI externally");
    assert_eq!(std::fs::canonicalize(cli).unwrap(), std::fs::canonicalize(worker_cli).unwrap());
    f.s.execute("file.save", json!({})).unwrap();
    let before = f.s.project.clone();
    let revision = f.s.revision;
    let undo = f.s.history.undo.len();
    let source_paths = [f.root.join("voice.wav"), f.root.join("camera.mov"), f.transcript.clone(), f.root.join("edits.json")];
    let source_bytes: Vec<_> = source_paths.iter().map(|path| std::fs::read(path).unwrap()).collect();
    use assembly_engine::workflow::graph_runtime;
    let request = |s: &mut Session, p: Value| {
        let value = graph_runtime::request(s, &p).unwrap();
        assert_eq!(value["ok"], true, "{value}");
        value
    };
    let action = |s: &mut Session, op: &str, extra: Value| {
        let i = request(s, json!({"op":"inspect"}));
        let mut p = json!({"op":op,"run_id":i["snapshot"]["run_id"],"expected_run_revision":i["snapshot"]["revision"],"expected_project_revision":i["project_revision"]});
        p.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        request(s, p)
    };
    let n = |id: &str, kind: &str, settings: Value| json!({"id":id,"type":kind,"type_version":"1","settings":settings,"skills":[]});
    let edge = |a: &str, ap: &str, b: &str, bp: &str| json!({"from":{"node":a,"port":ap},"to":{"node":b,"port":bp}});
    let graph = json!({"format":"appa.workflow","version":1,"id":"real-derivative-proof","name":"Actual human lecture derivative graph","nodes":[n("project","project.context",json!({})),n("selections","lecture.selections",json!({})),n("clips","lecture.clips.prepare",json!({"camera_item":camera.0,"brand_name":"Synthetic test series"})),n("thumbnails","lecture.thumbnails.prepare",json!({"camera_item":camera.0,"brand_name":"NORTHWIND / MONEY SERIES"})),n("review-clips","review.derivatives",json!({})),n("review-thumbnails","review.derivatives",json!({}))],"edges":[edge("project","project","selections","project"),edge("project","project","clips","project"),edge("project","project","thumbnails","project"),edge("selections","selections","clips","selections"),edge("selections","selections","thumbnails","selections"),edge("clips","collection","review-clips","collection"),edge("thumbnails","collection","review-thumbnails","collection")],"outputs":[{"name":"clips","node":"review-clips","port":"approved"},{"name":"thumbnails","node":"review-thumbnails","port":"approved"}]});
    let initial = request(&mut f.s, json!({"op":"inspect"}));
    let started = request(
        &mut f.s,
        json!({"op":"start","run_id":"real-derivative-proof","graph":graph,"binding":initial["binding"],"expected_project_revision":initial["project_revision"]}),
    );
    assert_eq!(started["snapshot"]["waiting"][0]["node_id"], "selections");
    assert_eq!(started["snapshot"]["waiting"][0]["preview"]["form"]["initial"]["clips"], json!([]));
    let decisions = json!({"approved":true,"values":{"selection_method":"Explicit synthetic source inspection for regression acceptance","clips":[{"id":"opening","title":"Opening","start":0,"end":0.5,"rationale":"First complete source range"},{"id":"answer","title":"Answer","start":0.5,"end":1,"rationale":"Second selected source range"},{"id":"ending","title":"Ending","start":1,"end":1.5,"rationale":"Third selected source range"}],"thumbnails":[{"id":"cover","title":"Source frame","sourceSeconds":0.5,"rationale":"Human supplied source frame"}]}});
    action(&mut f.s, "review", json!({"node_id":"selections","decisions":decisions}));
    let end = std::time::Instant::now() + std::time::Duration::from_secs(180);
    let prepared = loop {
        let i = request(&mut f.s, json!({"op":"inspect"}));
        for (id, state) in i["snapshot"]["run"]["states"].as_object().unwrap() {
            assert_ne!(state["status"], "Failed", "{id}: {state}");
        }
        if i["snapshot"]["waiting"].as_array().unwrap().iter().filter(|w| w["node_id"] == "review-clips" || w["node_id"] == "review-thumbnails").count() == 2 {
            break i;
        }
        assert!(std::time::Instant::now() < end, "Derivative workers timed out: {i}");
        action(&mut f.s, "poll", json!({}));
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    std::fs::write(f.root.join("graph-prepared.json"), serde_json::to_vec_pretty(&prepared).unwrap()).unwrap();
    use sha2::{Digest, Sha256};
    for id in ["review-clips", "review-thumbnails"] {
        let waiting = prepared["snapshot"]["waiting"].as_array().unwrap().iter().find(|w| w["node_id"] == id).unwrap();
        let collection = &waiting["preview"]["collection"];
        assert_eq!(collection["status"], "needs_review");
        assert_eq!(collection["published_live"], false);
        let items = collection["items"].as_array().unwrap();
        assert_eq!(items.len(), if id == "review-clips" { 3 } else { 1 });
        let mut choices = serde_json::Map::new();
        for (index, item) in items.iter().enumerate() {
            for artifact in ["project", "preview", "captions"] {
                if item[artifact].is_null() && artifact == "captions" {
                    continue;
                }
                let bytes = std::fs::read(item[artifact]["path"].as_str().unwrap()).unwrap();
                assert_eq!(format!("{:x}", Sha256::digest(&bytes)), item[artifact]["sha256"]);
                if artifact == "preview" {
                    assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
                }
                if artifact == "project" {
                    let value: Value = serde_json::from_slice(&bytes).unwrap();
                    assert_eq!(value["format"], "assembly.project");
                    assert!(value["project"]["items"].as_object().is_some_and(|v| !v.is_empty()));
                }
            }
            choices.insert(
                item["id"].as_str().unwrap().to_owned(),
                json!({"decision":(["keep","revise","reject"][index%3]),"notes":"Explicitly checked real candidate artifact"}),
            );
        }
        action(
            &mut f.s,
            "review",
            json!({"node_id":id,"decisions":{"approved":true,"collection_sha256":waiting["preview"]["collection_sha256"],"items":choices}}),
        );
        loop {
            let current = request(&mut f.s, json!({"op":"inspect"}));
            let state = &current["snapshot"]["run"]["states"][id];
            assert_ne!(state["status"], "Failed", "{state}");
            if state["status"] == "Succeeded" {
                break;
            }
            assert!(std::time::Instant::now() < end, "Candidate review timed out");
            action(&mut f.s, "poll", json!({}));
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
    let completed = loop {
        let i = request(&mut f.s, json!({"op":"inspect"}));
        if i["snapshot"]["status"] == "succeeded" {
            break i;
        }
        for (id, state) in i["snapshot"]["run"]["states"].as_object().unwrap() {
            assert_ne!(state["status"], "Failed", "{id}: {state}");
        }
        assert!(std::time::Instant::now() < end, "Review workers timed out: {i}");
        action(&mut f.s, "poll", json!({}));
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    let outcomes: std::collections::BTreeSet<_> = completed["snapshot"]["outputs"]["clips"]["payload"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["review"]["decision"].as_str().unwrap())
        .collect();
    assert_eq!(outcomes, std::collections::BTreeSet::from(["keep", "revise", "reject"]));
    assert_eq!(f.s.project, before);
    assert_eq!(f.s.revision, revision);
    assert_eq!(f.s.history.undo.len(), undo);
    for (path, bytes) in source_paths.iter().zip(&source_bytes) {
        assert_eq!(&std::fs::read(path).unwrap(), bytes);
    }
    f.s.execute("file.save", json!({})).unwrap();
    let mut reopened = Session::default();
    reopened.execute("file.open", json!({"path":f.root.join("source.assembly")})).unwrap();
    let retained = request(&mut reopened, json!({"op":"inspect"}));
    assert_eq!(retained["snapshot"]["status"], "succeeded");
    assert_eq!(retained["snapshot"]["outputs"], completed["snapshot"]["outputs"]);
    let blind=graph_runtime::request(&mut reopened,&json!({"op":"apply","run_id":retained["snapshot"]["run_id"],"expected_run_revision":retained["snapshot"]["revision"],"expected_project_revision":retained["project_revision"],"node_id":"review-clips","review_token":"no-native-authority"})).unwrap();
    assert_eq!(blind["ok"], false);
    std::fs::write(f.root.join("graph-completed.json"), serde_json::to_vec_pretty(&completed).unwrap()).unwrap();
    std::fs::write(f.root.join("graph-reopened.json"), serde_json::to_vec_pretty(&retained).unwrap()).unwrap();
    if f.retain {
        eprintln!("Retained real derivative proof: {}", f.root.display());
    }
}

#[test]
fn candidate_review_checks_exact_collection_and_files_without_native_edit() {
    use sha2::{Digest, Sha256};
    let f = fixture();
    let hash = |data: &[u8]| format!("{:x}", Sha256::digest(data));
    let path = f.root.join("candidate.assembly");
    std::fs::write(&path, b"review fixture bytes").unwrap();
    let item = json!({"path":path,"sha256":hash(b"review fixture bytes")});
    let collection = json!({"contract":"lecture-derivative-collection/1","source_bindings":{},"items":[{"id":"one","project":item,"preview":item,"captions":null}],"review_required":true,"published_live":false});
    let decision = json!({"approved":true,"collection_sha256":hash(&serde_json::to_vec(&collection).unwrap()),"items":{"one":{"decision":"keep","notes":"Checked candidate"}}});
    let before = serde_json::to_value(&f.s.project).unwrap();
    let result = graph_derivatives::review(&collection, &decision, &AtomicBool::new(false)).unwrap();
    assert_eq!(result["status"], "reviewed");
    assert_eq!(result["published_live"], false);
    assert_eq!(before, serde_json::to_value(&f.s.project).unwrap());
    assert!(graph_derivatives::review(&collection, &json!({"approved":true,"collection_sha256":"wrong"}), &AtomicBool::new(false)).is_err());
    std::fs::write(path, b"changed").unwrap();
    assert!(graph_derivatives::review(&collection, &decision, &AtomicBool::new(false)).unwrap_err().contains("changed"));
}

#[test]
fn empty_derivative_branch_is_explicit_reviewable_no_work_without_camera_or_folder() {
    use sha2::{Digest, Sha256};
    let f = fixture();
    std::fs::write(&f.selections, serde_json::to_vec(&json!({"version":1,"clips":[],"thumbnails":[]})).unwrap()).unwrap();
    let selected = graph_derivatives::load_selections(&f.selections, &f.transcript, &AtomicBool::new(false)).unwrap();
    let output = output(&f, "empty");
    let collection = graph_derivatives::prepare(
        &f.s,
        &binding(&f.s),
        &selected,
        Kind::Clips,
        &json!({"camera_item":0,"brand_name":"Series"}),
        &output,
        &fake_environment(),
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(collection["items"], json!([]));
    assert_eq!(collection["published_live"], false);
    assert!(!output.exists());
    let sha = format!("{:x}", Sha256::digest(serde_json::to_vec(&collection).unwrap()));
    let reviewed = graph_derivatives::review(&collection, &json!({"approved":true,"collection_sha256":sha,"items":{}}), &AtomicBool::new(false)).unwrap();
    assert_eq!(reviewed["status"], "reviewed");
}

#[test]
fn thumbnail_look_settings_are_optional_and_old_graphs_send_identical_renderer_input() {
    use assembly_engine::workflow::node_registry::catalog;
    let thumbnails = catalog().into_iter().find(|ty| ty.id == "lecture.thumbnails.prepare").unwrap();
    let old = json!({"camera_item":416,"brand_name":"NORTHWIND / MONEY SERIES"});
    thumbnails.validate_settings(&old).unwrap();
    // Nothing is added to the worker input, so the renderer sees exactly what it saw before.
    assert!(graph_derivatives::thumbnail_look(&old).unwrap().is_empty());
    // Explicitly choosing the defaults is the same as leaving them out.
    let defaults = json!({"camera_item":416,"brand_name":"NORTHWIND / MONEY SERIES","background_color":"#F4F4F4","accent_color":"#e8424f","text_color":"#333336","font":"Poppins"});
    thumbnails.validate_settings(&defaults).unwrap();
    assert!(graph_derivatives::thumbnail_look(&defaults).unwrap().is_empty());
    let custom = json!({"camera_item":416,"brand_name":"Acme / Weekly Show","background_color":"#101820","accent_color":"#FEE715","font":"DM Sans"});
    thumbnails.validate_settings(&custom).unwrap();
    assert_eq!(
        Value::Object(graph_derivatives::thumbnail_look(&custom).unwrap()),
        json!({"backgroundColor":"#101820","accentColor":"#FEE715","font":"DM Sans"})
    );
    for bad in [
        json!({"camera_item":1,"brand_name":"X","accent_color":"red"}),
        json!({"camera_item":1,"brand_name":"X","accent_color":"#12345"}),
        json!({"camera_item":1,"brand_name":"X","text_color":"#GGGGGG"}),
        json!({"camera_item":1,"brand_name":"X","font":"Comic Sans"}),
        json!({"camera_item":1,"brand_name":"X","shadow":"#000000"}),
        json!({"camera_item":1,"brand_name":""}),
    ] {
        assert!(thumbnails.validate_settings(&bad).is_err(), "{bad}");
    }
    assert!(graph_derivatives::thumbnail_look(&json!({"accent_color":"#12345"})).is_err());
    // Clips do not take the thumbnail look.
    let clips = catalog().into_iter().find(|ty| ty.id == "lecture.clips.prepare").unwrap();
    assert!(clips.validate_settings(&json!({"camera_item":1,"brand_name":"X","accent_color":"#000000"})).is_err());
}
