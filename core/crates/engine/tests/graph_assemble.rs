//! assemble.sequence (toolkit 2026-11-04): picked moments -> a new editable sequence. Synthetic footage (generator
//! cameras, a WAV lav and music), a synthetic sync map, camera transcript and beat tags.
use assembly_engine::{
    Session,
    workflow::{
        graph_assemble::{self, IDENTITY},
        graph_runtime, graph_templates, node_registry,
    },
};
use assembly_project::ItemId;
use assembly_time::{FrameRate, Tick};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Fixture {
    root: PathBuf,
    s: Session,
    sync_map: Value,
    music: u64,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
const ID: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

/// Cameras A and B (20 s, 1920x1080, 30 fps, bars and tone), lav TX01 synced to A 2 s in (10 s long), music (12 s),
/// A's transcript ("so the thing is" at 4 s, "the real problem" at 8 s) and beats every 0.5 s on the music.
fn fixture() -> Fixture {
    let root = std::env::temp_dir().join(format!("appa assemble {} {}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
    let _ = std::fs::remove_dir_all(&root);
    let (footage, analysis) = (root.join("Footage"), root.join("analysis"));
    for dir in [&footage, &analysis.join("cam-transcripts"), &analysis.join("tags").join("beats")] {
        std::fs::create_dir_all(dir).unwrap();
    }
    for cam in ["A", "B"] {
        std::fs::write(footage.join(format!("{cam}.mov")), cam).unwrap();
    }
    std::fs::write(footage.join("TX01_lav.wav"), assembly_media::wav::write_wav16(&vec![0.1; 10 * 48_000], 1, 48_000)).unwrap();
    let map = analysis.join("sync-map.csv");
    std::fs::write(&map, "cam,status,cam_start,mic,mic_starts_at_cam_s,overlap_s,score\nA,confirmed,,TX01_lav,2.0,8,20\n").unwrap();
    let word = |text: &str, a: f64| json!({"text":format!(" {text}"),"start":a,"end":a + 0.3});
    let words: Vec<Value> = ["so", "the", "thing", "is"]
        .iter()
        .enumerate()
        .map(|(i, w)| word(w, 4.0 + i as f64 * 0.4))
        .chain(["the", "real", "problem"].iter().enumerate().map(|(i, w)| word(w, 8.0 + i as f64 * 0.4)))
        .collect();
    std::fs::write(analysis.join("cam-transcripts").join("A.json"), json!({"sentences":[{"tokens":words}]}).to_string()).unwrap();
    let beats: String = (1..24)
        .map(|k| {
            format!("{}\n", json!({"clip":"music","start":k as f64 * 0.5,"end":k as f64 * 0.5,"kind":"beat","label":"beat","confidence":0.9,"source":"test"}))
        })
        .collect();
    std::fs::write(analysis.join("tags").join("beats").join("music.jsonl"), beats).unwrap();
    let mut s = Session::default();
    s.media.register_opener(|name, _| {
        name.ends_with(".mov").then(|| {
            Ok(Arc::new(assembly_media::generators::GeneratorSource::new(
                assembly_media::Generator::BarsAndTone,
                1920,
                1080,
                FrameRate::FPS_30,
                Tick::from_units(20, 1),
            )) as assembly_media::SharedSource)
        })
    });
    s.execute("file.newSequence", json!({"name":"Manual work","width":64,"height":64,"fps":30,"video":1,"audio":1})).unwrap();
    let music_path = root.join("music.wav");
    let bytes = assembly_media::wav::write_wav16(&vec![0.05; 12 * 48_000], 1, 48_000);
    std::fs::write(&music_path, &bytes).unwrap();
    let music = assembly_engine::commands::import_bytes(&mut s, music_path.to_str().unwrap(), bytes.into(), None).unwrap().0;
    s.execute("file.saveAs", json!({"path":root.join("project.assembly")})).unwrap();
    let sha = format!("{:x}", Sha256::digest(std::fs::read(&map).unwrap()));
    let sync_map = json!({"folder":footage,"analysis_dir":analysis,"file":{"path":map,"sha256":sha,"bytes":0}});
    Fixture { root, s, sync_map, music }
}
fn binding(s: &Session) -> Value {
    json!({"project_path":s.path,"sequence":s.state.active_sequence.map(|id|id.0),"project_revision":s.revision})
}
fn paper(clips: Value) -> Value {
    json!({"contract":"paper-edit","path":"/picked.json","sha256":"0".repeat(64),"format":"hype","target_seconds":6,
           "paper_edit":{"title":"Founder story","format":"hype","clips":clips},"check":{"valid":true,"errors":[],"warnings":[]}})
}
fn media(f: &Fixture) -> Value {
    json!({"operation":"media-import","items":{"music":f.music}})
}
fn plan(f: &Fixture, paper_edit: Option<&Value>, settings: Value) -> Result<Value, String> {
    graph_assemble::plan(&f.s, &binding(&f.s), paper_edit, Some(&f.sync_map), Some(&media(f)), &settings, ID, &AtomicBool::new(false))
}
/// The runtime's NativeContent job + publish_candidate: apply in a copy, land it as one edit.
fn apply(s: &mut Session, proposal: &Value) -> Value {
    let mut work = Session::new(s.services.clone());
    work.project = s.project.clone();
    work.state = s.state.clone();
    work.path = s.path.clone();
    work.revision = s.revision;
    work.media = s.media.clone();
    work.prefs = s.prefs.clone();
    let result = graph_assemble::apply(&mut work, proposal, &AtomicBool::new(false)).unwrap();
    let (project, state) = ((*work.project).clone(), work.state.clone());
    s.edit("Apply reviewed graph workflow", move |p, st| {
        *p = project;
        *st = state;
        Ok(())
    })
    .unwrap();
    result
}
fn assembled(s: &Session) -> Vec<ItemId> {
    s.project.sequences().filter(|q| q.metadata.contains_key(IDENTITY)).map(|q| q.id).collect()
}
fn ticks(seconds: f64) -> i64 {
    Tick::from_seconds_f64(seconds).0
}

#[test]
fn assemble_sequence_is_a_registered_pass_step_and_the_templates_compile() {
    let catalog = node_registry::catalog();
    let node = catalog.iter().find(|n| n.id == "assemble.sequence").unwrap();
    assert!(node.executable());
    assert_eq!(
        node.inputs.iter().map(|p| (p.name.as_str(), p.required)).collect::<Vec<_>>(),
        [("project", true), ("paper_edit", false), ("sync_map", false), ("media", false)]
    );
    assert_eq!(node.outputs[0].kind, "native-edit-proposal");
    let c = node_registry::contract("assemble.sequence").unwrap();
    assert_eq!(c.grammar, node_registry::Grammar::Pass);
    assert!(c.emits.contains(&"timeline.place"));
    for retired in ["roughcut.plan", "assembly.plan", "montage.plan", "teaser.brief", "teaser.hooks", "teaser.story", "teaser.visuals", "teaser.music"] {
        assert!(catalog.iter().all(|n| n.id != retired) && node_registry::adapter_id(retired).is_none(), "{retired}");
    }
    assert!(
        node.validate_settings(&json!({"orientation":"vertical","layout":"stacked","speed":[{"moment":1,"rate":2.0,"added_by":"assistant"}],
            "freeze":[{"moment":2,"edge":"end","seconds":1.0}],"moments":[{"source":"A","from":{"quote":"so the thing is"},"to":{"quote":"real problem"}}]}))
            .is_ok()
    );
    assert!(node.validate_settings(&json!({"layout":"grid"})).is_err());
    assert!(node.validate_settings(&json!({"speed":[{"moment":1,"rate":50.0}]})).is_err());
    assert!(node.validate_settings(&json!({"freeze":[{"moment":1,"edge":"middle","seconds":1.0}]})).is_err());
    let templates = graph_templates::catalog().unwrap();
    for id in ["teaser", "footage-to-rough-cut", "lecture-series"] {
        let mut graph = templates.iter().find(|g| g.id == id).unwrap().clone();
        for node in &mut graph.nodes {
            for key in ["path", "transcript_path", "folder", "analysis_dir"] {
                if node.settings.get(key).and_then(Value::as_str) == Some("") {
                    node.settings[key] = json!("/explicit/user-selected-input.json");
                }
            }
        }
        graph.compile("template-check", &catalog).unwrap_or_else(|e| panic!("{id}: {e:?}"));
        let types: Vec<_> = graph.nodes.iter().map(|n| n.node_type.as_str()).collect();
        assert!(types.contains(&"assemble.sequence"), "{id}");
    }
    let teaser = templates.iter().find(|g| g.id == "teaser").unwrap();
    assert_eq!(
        teaser.nodes.iter().map(|n| n.node_type.as_str()).collect::<Vec<_>>(),
        ["footage.log", "moments.pick", "project.context", "assemble.sequence", "review.native", "native.apply"]
    );
}

#[test]
fn horizontal_paper_edit_syncs_lavs_is_deterministic_and_a_rerun_replaces_the_sequence() {
    let mut f = fixture();
    let edit = paper(json!([{"cam":"A","in":1.0,"out":4.0,"note":"hook"},{"cam":"B","in":5.0,"out":7.5,"note":"answer"}]));
    let first = plan(&f, Some(&edit), json!({})).unwrap();
    assert_eq!(first, plan(&f, Some(&edit), json!({})).unwrap(), "same inputs, same proposal");
    assert_eq!(first["kind"], "assemble-sequence");
    assert_eq!(first["name"], "Founder story");
    assert_eq!(first["settings"], json!({"width":1920,"height":1080,"fps":[30,1],"sample_rate":48000}));
    assert_eq!(first["lav_tracks"], json!(["TX01"]));
    assert_eq!(first["duration_ticks"], ticks(5.5));
    // TX01 starts 2 s into A: moment 1 (A 1-4 s) hears it from record 1 s, lav source 0.
    let lav = &first["segments"][0]["lavs"][0];
    assert_eq!((lav["time"].as_i64(), lav["source_in"].as_i64(), lav["duration"].as_i64()), (Some(ticks(1.0)), Some(0), Some(ticks(2.0))));
    assert!(first["segments"][1]["lavs"].as_array().unwrap().is_empty(), "B has no synced lav");
    let undo = f.s.history.undo.len();
    let result = apply(&mut f.s, &first);
    assert_eq!(f.s.history.undo.len(), undo + 1, "one undo");
    let id = ItemId(result["sequence"].as_u64().unwrap());
    assert_eq!(f.s.state.active_sequence, Some(id));
    let q = f.s.project.sequence(id).unwrap();
    assert_eq!((q.settings.width, q.settings.height), (1920, 1080));
    assert_eq!(q.duration().0, ticks(5.5));
    let starts: Vec<_> = q.video_tracks[0].items.iter().map(|c| (c.start.0, c.source_in.0, c.duration.0)).collect();
    assert_eq!(starts, [(0, ticks(1.0), ticks(3.0)), (ticks(3.0), ticks(5.0), ticks(2.5))]);
    assert_eq!(q.audio_tracks.iter().map(|t| (t.name.as_str(), t.items.len())).collect::<Vec<_>>()[1..], [("TX01", 1)]);
    // Role names; where the lav plays, the camera's own sound is turned off (kept), elsewhere it stays on.
    assert_eq!((q.video_tracks[0].name.as_str(), q.audio_tracks[0].name.as_str()), ("Picture", "Camera sound"));
    assert_eq!(q.audio_tracks[0].items.iter().map(|c| c.enabled).collect::<Vec<_>>(), [true, true], "the lav has no words here, A's camera has");
    assert!(q.video_tracks[0].items.iter().all(|c| c.enabled), "the pictures stay on");
    assert!(f.s.project.sequences().any(|q| q.name == "Manual work"), "manual work stays");
    f.s.undo().unwrap();
    assert!(assembled(&f.s).is_empty());
    f.s.redo().unwrap();
    let again = plan(&f, Some(&edit), json!({})).unwrap();
    let rerun = apply(&mut f.s, &again);
    assert_eq!(rerun["replaced_sequences"], json!([id.0]));
    assert_eq!(assembled(&f.s).len(), 1, "a rerun replaces, never duplicates");
    assert_eq!(f.s.project.sequence(assembled(&f.s)[0]).unwrap().video_tracks[0].items.len(), 2);
}

#[test]
fn vertical_stacked_layout_crops_both_pictures_into_their_halves() {
    let mut f = fixture();
    let edit = paper(json!([{"cam":"A","in":1.0,"out":3.0,"note":"one"}]));
    let proposal = plan(&f, Some(&edit), json!({"orientation":"vertical","layout":"stacked","second_source":"B","name":"Vertical"})).unwrap();
    assert_eq!(proposal["settings"]["width"], 1080);
    assert_eq!(proposal["settings"]["height"], 1920);
    // A 1920x1080 picture filling a 1080x960 half: scale 88.889 %, 18.359 % cropped from each side.
    let a = &proposal["frames"][0][0];
    assert_eq!(a["scale"], 88.889);
    assert_eq!(a["position"], json!([540.0, 480.0]));
    assert_eq!(a["crop"], json!([18.359, 0.0, 18.359, 0.0]));
    assert_eq!(proposal["frames"][1][1]["position"], json!([540.0, 1440.0]));
    let result = apply(&mut f.s, &proposal);
    let q = f.s.project.sequence(ItemId(result["sequence"].as_u64().unwrap())).unwrap();
    assert_eq!((q.settings.width, q.settings.height), (1080, 1920));
    assert_eq!(q.video_tracks.len(), 2);
    for track in &q.video_tracks {
        let clip = &track.items[0];
        assert_eq!((clip.start.0, clip.duration.0), (0, ticks(2.0)));
        assert!(clip.effects.iter().any(|e| e.effect == "crop"), "cropped into its half");
    }
    assert!(plan(&f, Some(&edit), json!({"layout":"duet"})).unwrap_err().contains("second source"));
}

#[test]
fn cuts_snap_to_beat_tags_and_no_op_with_a_note_without_them() {
    let mut f = fixture();
    // 1.2 s + 1.3 s: cuts at 1.2 s, then 2.3 s once the first moved; beats every 0.5 s -> 1.0 and 2.5.
    let moments = json!([{"source":"A","in":1.0,"out":2.2},{"source":"B","in":3.0,"out":4.3}]);
    let snapped = plan(&f, None, json!({"moments":moments,"music":"music","cut_on_beats":true})).unwrap();
    assert_eq!(snapped["segments"][0]["duration"], ticks(1.0));
    assert_eq!(snapped["segments"][1]["time"], ticks(1.0));
    assert_eq!(snapped["duration_ticks"], ticks(2.5));
    assert!(snapped["notes"].as_array().unwrap().iter().any(|n| n.as_str().unwrap().contains("moved 2 cut")), "{}", snapped["notes"]);
    let result = apply(&mut f.s, &snapped);
    let q = f.s.project.sequence(ItemId(result["sequence"].as_u64().unwrap())).unwrap();
    assert_eq!(q.audio_tracks.last().unwrap().name, "Music");
    assert_eq!(q.audio_tracks.last().unwrap().items[0].duration.0, ticks(2.5));
    std::fs::remove_dir_all(f.root.join("analysis").join("tags")).unwrap();
    let plain = plan(&f, None, json!({"moments":moments,"music":"music","cut_on_beats":true})).unwrap();
    assert_eq!(plain["duration_ticks"], ticks(2.5));
    assert_eq!(plain["segments"][0]["duration"], ticks(1.2));
    assert!(plain["notes"][0].as_str().unwrap().contains("no beat tags"));
}

#[test]
fn speed_and_freeze_exceptions_and_quotes_resolve_to_exact_frames() {
    let mut f = fixture();
    let moments = json!([{"source":"A","in":2.0,"out":6.0},{"source":"A","from":{"quote":"so the thing is"},"to":{"quote":"the real problem"}}]);
    let settings = json!({"moments":moments,"speed":[{"moment":1,"rate":2.0}],"freeze":[{"moment":2,"edge":"end","seconds":1.0}],"transitions":"crossfade"});
    let proposal = plan(&f, None, settings.clone()).unwrap();
    assert_eq!(proposal, plan(&f, None, settings).unwrap());
    let one = &proposal["segments"][0];
    assert_eq!((one["duration"].as_i64(), one["source_len"].as_i64()), (Some(ticks(2.0)), Some(ticks(4.0))));
    assert!(one["lavs"].as_array().unwrap().is_empty(), "speed changes leave the lav out");
    let two = &proposal["segments"][1];
    let source_in = two["source_in"].as_i64().unwrap();
    assert!(source_in > ticks(3.8) && source_in < ticks(4.0), "cut lands in the gap before 'so': {source_in}");
    assert_eq!(proposal["resolutions"][0]["report"]["from"]["matched"], "so the thing is");
    assert_eq!(two["freeze_end"], ticks(1.0));
    let undo = f.s.history.undo.len();
    let result = apply(&mut f.s, &proposal);
    assert_eq!(f.s.history.undo.len(), undo + 1);
    let q = f.s.project.sequence(ItemId(result["sequence"].as_u64().unwrap())).unwrap();
    let v1 = &q.video_tracks[0].items;
    assert_eq!(v1[0].speed, 2.0);
    assert_eq!(v1[0].duration.0, ticks(2.0));
    let hold = v1.last().unwrap();
    assert!(hold.frame_hold.is_some() && hold.duration.0 == ticks(1.0), "freeze on the last frame");
    assert_eq!(q.duration().0, proposal["duration_ticks"].as_i64().unwrap());
    let unknown = plan(&f, None, json!({"moments":[{"source":"A","from":{"quote":"never said"},"to":{"quote":"problem"}}]})).unwrap_err();
    assert!(unknown.contains("not spoken"), "{unknown}");
    assert!(plan(&f, None, json!({"moments":moments,"speed":[{"moment":9,"rate":2.0}]})).is_err());
}

/// Through the runtime: project.context -> assemble.sequence (moments from project items) -> review -> apply.
#[test]
fn runtime_runs_assemble_through_review_and_apply_as_one_undo() {
    let mut f = fixture();
    let graph = json!({"format":"appa.workflow","version":1,"id":"assemble","name":"Assemble","nodes":[
        {"id":"project","type":"project.context","type_version":"1","settings":{},"skills":[]},
        {"id":"assemble","type":"assemble.sequence","type_version":"1","settings":{"moments":[{"source":"music","in":0.0,"out":2.0}],"name":"From items"},"skills":[]},
        {"id":"review","type":"review.native","type_version":"1","settings":{},"skills":[]},
        {"id":"apply","type":"native.apply","type_version":"1","settings":{},"skills":[]}],
      "edges":[{"from":{"node":"project","port":"project"},"to":{"node":"assemble","port":"project"}},
               {"from":{"node":"assemble","port":"proposal"},"to":{"node":"review","port":"proposal"}},
               {"from":{"node":"review","port":"reviewed"},"to":{"node":"apply","port":"reviewed"}}],
      "outputs":[{"name":"sequence","node":"apply","port":"result"}]});
    let request = |s: &mut Session, p: Value| graph_runtime::request(s, &p).unwrap();
    let action = |s: &mut Session, op: &str, extra: Value| {
        let i = graph_runtime::request(s, &json!({"op":"inspect"})).unwrap();
        let mut p = json!({"op":op,"run_id":i["snapshot"]["run_id"],"expected_run_revision":i["snapshot"]["revision"],"expected_project_revision":i["project_revision"]});
        p.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        graph_runtime::request(s, &p).unwrap()
    };
    let settle = |s: &mut Session| loop {
        let r = action(s, "poll", json!({}));
        if r["snapshot"]["status"] != "preparing" && r["snapshot"]["status"] != "applying" {
            return r["snapshot"].clone();
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    };
    let bound = request(&mut f.s, json!({"op":"inspect"}));
    let started = request(
        &mut f.s,
        json!({"op":"start","run_id":"assemble","expected_project_revision":bound["project_revision"],"binding":bound["binding"],"graph":graph}),
    );
    assert_eq!(started["ok"], true, "{started}");
    let waiting = settle(&mut f.s);
    assert_eq!(waiting["status"], "awaiting_review", "{waiting}");
    assert_eq!(waiting["waiting"][0]["preview"]["proposal"]["kind"], "assemble-sequence");
    let undo = f.s.history.undo.len();
    assert_eq!(action(&mut f.s, "review", json!({"node_id":"review","decisions":{"approved":true}}))["ok"], true);
    let i = request(&mut f.s, json!({"op":"inspect"}));
    let token = i["snapshot"]["waiting"].as_array().unwrap().iter().find(|w| w["node_id"] == "apply").unwrap()["review_token"].clone();
    assert_eq!(action(&mut f.s, "apply", json!({"node_id":"apply","review_token":token}))["ok"], true);
    assert_eq!(settle(&mut f.s)["status"], "succeeded");
    assert_eq!(f.s.history.undo.len(), undo + 1, "one undo");
    let id = assembled(&f.s)[0];
    assert_eq!(f.s.project.item(id).unwrap().name, "From items");
    assert_eq!(f.s.project.sequence(id).unwrap().duration().0, ticks(2.0));
}

/// A1: a project sequence is a source, placed nested; a bare name picks the latest " vNN" version; equal names and
/// the step's own sequence are refused.
#[test]
fn a_project_sequence_is_a_nested_source_by_latest_version() {
    let mut f = fixture();
    let teaser = plan(&f, None, json!({"moments":[{"source":"A","in":1.0,"out":3.0}],"name":"Ep12 teaser v02"})).unwrap();
    let teaser = ItemId(apply(&mut f.s, &teaser)["sequence"].as_u64().unwrap());
    // The teaser's captions: one cue at 0.5 s, and one at 1.5 s, past the first second the intro plays (left out).
    f.s.edit("Captions", |p, _| {
        let q = p.sequence_mut(teaser).unwrap();
        let mut track = assembly_project::CaptionTrack::new(assembly_project::TrackId(90_001), "Captions".into(), assembly_project::CaptionFormat::Subtitle);
        for (id, at, text) in [(90_002, 0.5, "Hello"), (90_003, 1.5, "Later")] {
            track.captions.push(assembly_project::Caption {
                id: assembly_project::ClipId(id),
                start: Tick::from_seconds_f64(at),
                duration: Tick::from_seconds_f64(0.4),
                text: text.into(),
                speaker: None,
                cue_id: None,
                settings: String::new(),
                media: vec![],
                style: Default::default(),
                words: Vec::new(),
                untimed: false,
            });
        }
        q.caption_tracks.push(track);
        Ok(())
    })
    .unwrap();
    let other = "b".repeat(64);
    let both = json!({"moments":[{"source":"Ep12 teaser","in":0.0,"out":1.0},{"source":"A","in":5.6,"out":7.6}],"name":"Ep12 interview with teaser intro"});
    let plan2 = |f: &Fixture, settings: &Value| {
        graph_assemble::plan(&f.s, &binding(&f.s), None, Some(&f.sync_map), Some(&media(f)), settings, &other, &AtomicBool::new(false))
    };
    let proposal = plan2(&f, &both).unwrap();
    assert!(proposal["notes"].as_array().unwrap().iter().any(|n| n.as_str().unwrap().contains("\"Ep12 teaser v02\"")), "{}", proposal["notes"]);
    assert_eq!(proposal["duration_ticks"], ticks(3.0));
    let result = apply(&mut f.s, &proposal);
    let q = f.s.project.sequence(ItemId(result["sequence"].as_u64().unwrap())).unwrap();
    let v1 = &q.video_tracks[0].items;
    assert_eq!((v1[0].item, v1[0].duration.0), (teaser, ticks(1.0)), "the teaser goes in as one nested clip");
    assert_eq!(v1.len(), 2);
    assert!(q.audio_tracks[0].items.iter().any(|c| c.item == teaser), "with its sound");
    let cues: Vec<(&str, f64)> = q.caption_tracks.iter().flat_map(|t| &t.captions).map(|c| (c.text.as_str(), c.start.seconds())).collect();
    assert_eq!(cues, [("Hello", 0.5)], "and its captions, where it plays");
    // A sequence without In and Out plays whole (the teaser is 2 s); a camera still needs them.
    let whole = plan2(&f, &json!({"moments":[{"source":"Ep12 teaser"},{"source":"A","in":5.6,"out":7.6}],"name":"Ep12 interview with teaser intro"})).unwrap();
    assert_eq!(whole["duration_ticks"], ticks(4.0), "{whole}");
    assert!(plan2(&f, &json!({"moments":[{"source":"A"}],"name":"Only A"})).unwrap_err().contains("in"));
    // The step's own sequence is not its source.
    let own = plan(&f, None, json!({"moments":[{"source":"Ep12 teaser v02","in":0.0,"out":1.0}]})).unwrap_err();
    assert!(own.contains("this step makes"), "{own}");
    // Two sequences with the same latest version, or the same exact name: a clear error.
    f.s.execute("file.newSequence", json!({"name":"Ep12 teaser v02","width":64,"height":64,"fps":30,"video":1,"audio":1})).unwrap();
    assert!(plan2(&f, &both).unwrap_err().contains("several sequences are version 2"));
    f.s.execute("file.newSequence", json!({"name":"Manual work","width":64,"height":64,"fps":30,"video":1,"audio":1})).unwrap();
    let dup = plan2(&f, &json!({"moments":[{"source":"Manual work","in":0.0,"out":1.0}]})).unwrap_err();
    assert!(dup.contains("several sequences have this name"), "{dup}");
}

/// Two sequence sources whose caption tracks share a name but not a style (a teaser's dramatic captions, an episode's
/// bottom line) keep them on separate tracks, so each keeps its look (ep12 v4 drew the episode's captions dramatic).
#[test]
fn nested_captions_in_two_styles_stay_on_two_tracks() {
    let mut f = fixture();
    let mut seqs = vec![];
    for (name, size, step) in [("Teaser", 99.0, "c"), ("Episode", 45.0, "d")] {
        // Each sequence from its own step (a step's rerun replaces its own sequence).
        let settings = json!({"moments":[{"source":"A","in":1.0,"out":3.0}],"name":format!("{name} v01")});
        let p = graph_assemble::plan(&f.s, &binding(&f.s), None, Some(&f.sync_map), Some(&media(&f)), &settings, &step.repeat(64), &AtomicBool::new(false))
            .unwrap();
        let id = ItemId(apply(&mut f.s, &p)["sequence"].as_u64().unwrap());
        f.s.edit("Captions", |p, _| {
            let q = p.sequence_mut(id).unwrap();
            let mut track = assembly_project::CaptionTrack::new(
                assembly_project::TrackId(90_000 + size as u64),
                "Captions".into(),
                assembly_project::CaptionFormat::Subtitle,
            );
            track.style.size = size;
            track.captions.push(assembly_project::Caption {
                id: assembly_project::ClipId(91_000 + size as u64),
                start: Tick::from_seconds_f64(0.5),
                duration: Tick::from_seconds_f64(0.4),
                text: name.into(),
                speaker: None,
                cue_id: None,
                settings: String::new(),
                media: vec![],
                style: Default::default(),
                words: Vec::new(),
                untimed: false,
            });
            q.caption_tracks.push(track);
            Ok(())
        })
        .unwrap();
        seqs.push(id);
    }
    let both = plan(&f, None, json!({"moments":[{"source":"Teaser"},{"source":"Episode"}],"name":"Episode with teaser intro"})).unwrap();
    let result = apply(&mut f.s, &both);
    let q = f.s.project.sequence(ItemId(result["sequence"].as_u64().unwrap())).unwrap();
    let tracks: Vec<(&str, f32, Vec<&str>)> =
        q.caption_tracks.iter().map(|t| (t.name.as_str(), t.style.size, t.captions.iter().map(|c| c.text.as_str()).collect())).collect();
    assert_eq!(tracks, [("Captions", 99.0, vec!["Teaser"]), ("Captions (Episode v01)", 45.0, vec!["Episode"])], "{tracks:?}");
}

/// A2: zoom blur as the Transitions setting or per moment (overriding the setting at that cut).
#[test]
fn zoom_blur_transition_and_per_moment_override() {
    let mut f = fixture();
    let moments = json!([{"source":"A","in":1.0,"out":3.0},{"source":"B","in":5.0,"out":7.0},{"source":"A","in":10.0,"out":12.0}]);
    let settings = json!({"moments":moments,"transitions":"crossfade","transition_into":[{"moment":3,"transition":"zoom_blur","added_by":"assistant"}]});
    let node = node_registry::catalog().into_iter().find(|n| n.id == "assemble.sequence").unwrap();
    assert!(node.validate_settings(&settings).is_ok());
    assert!(node.validate_settings(&json!({"transitions":"zoom_blur"})).is_ok());
    assert!(node.validate_settings(&json!({"transition_into":[{"moment":2,"transition":"spin"}]})).is_err());
    let proposal = plan(&f, None, settings).unwrap();
    assert_eq!(proposal["segments"][2]["transition"], "zoom_blur");
    assert!(proposal["segments"][1]["transition"].is_null());
    let result = apply(&mut f.s, &proposal);
    let q = f.s.project.sequence(ItemId(result["sequence"].as_u64().unwrap())).unwrap();
    let effects: Vec<_> = q.video_tracks[0]
        .transitions
        .iter()
        .map(|t| (t.start.0, t.effect.effect.as_str()))
        .collect::<std::collections::BTreeMap<_, _>>()
        .into_values()
        .collect();
    assert_eq!(effects, ["cross_dissolve", "zoom_blur"]);
    assert_eq!(q.audio_tracks[0].transitions.len(), 2);
    assert!(plan(&f, None, json!({"moments":moments,"transition_into":[{"moment":1,"transition":"dip"}]})).unwrap_err().contains("no cut before it"));
}

/// C3: camera files assembled from the footage folder carry the footage log's camera transcript, so captions and
/// word steps find the words on the new sequence.
#[test]
fn assembled_cameras_carry_their_transcript() {
    let mut f = fixture();
    let proposal = plan(&f, None, json!({"moments":[{"source":"A","in":3.0,"out":6.0},{"source":"B","in":1.0,"out":2.0}]})).unwrap();
    let result = apply(&mut f.s, &proposal);
    let q = f.s.project.sequence(ItemId(result["sequence"].as_u64().unwrap())).unwrap();
    let words: Vec<String> = assembly_edit::transcript::sequence_words(q, &f.s.project.transcripts).into_iter().map(|w| w.text).collect();
    assert_eq!(words, ["so", "the", "thing", "is"]);
    let a = q.video_tracks[0].items[0].item;
    assert_eq!(f.s.project.transcripts.get(&a).unwrap().words.len(), 7);
    assert!(!f.s.project.transcripts.contains_key(&q.video_tracks[0].items[1].item), "B has no transcript file");
    // Undo takes the transcript back with the sequence (one undo).
    f.s.undo().unwrap();
    assert!(!f.s.project.transcripts.contains_key(&a));
}

/// A lav with its own words (a person's own recording, transcribed): where it plays, the camera's sound is turned off
/// (kept), so the dialogue is heard and read once; a moment without a lav keeps its camera sound.
#[test]
fn a_transcribed_lav_turns_the_camera_sound_off_under_it() {
    let mut f = fixture();
    let path = f.root.join("Footage").join("TX01_lav.wav");
    let lav = f.s.execute("file.import", json!({"paths":[path.to_string_lossy()]})).unwrap()["items"][0].as_u64().unwrap();
    let mut words = assembly_project::Transcript::default();
    words.words.push(assembly_project::transcript::Word::new("hello", Tick::from_units(1, 2), Tick::from_units(1, 1)));
    f.s.edit("Words", |p, _| {
        p.transcripts.insert(ItemId(lav), Arc::new(words));
        Ok(())
    })
    .unwrap();
    let edit = paper(json!([{"cam":"A","in":1.0,"out":4.0,"note":"hook"},{"cam":"B","in":5.0,"out":7.5,"note":"answer"}]));
    let proposal = plan(&f, Some(&edit), json!({})).unwrap();
    let id = ItemId(apply(&mut f.s, &proposal)["sequence"].as_u64().unwrap());
    let q = f.s.project.sequence(id).unwrap().clone();
    assert_eq!(q.audio_tracks[0].items.iter().map(|c| c.enabled).collect::<Vec<_>>(), [false, true]);
    assert!(q.audio_tracks[1].items.iter().all(|c| c.enabled && c.item == ItemId(lav)));
    let words = assembly_edit::transcript::sequence_words(&q, &f.s.project.transcripts);
    assert!(words.iter().all(|w| w.track == 1 || w.start >= Tick::from_units(3, 1)), "A's words come from the lav only");
}

/// Picked marks are rounded: an out inside the last word ("the", 4.4-4.7 s) moves to its end, and an in inside a word
/// ("so", 4.0-4.3 s, the tail of the sentence before) moves past it; marks between words stay.
#[test]
fn moment_edges_inside_a_word_move_to_the_word_edges() {
    let f = fixture();
    let snapped = plan(&f, None, json!({"moments":[{"source":"A","in":4.1,"out":4.5}]})).unwrap();
    assert_eq!(snapped["duration_ticks"], ticks(0.4), "4.3 to 4.7 s: {snapped}");
    let notes = snapped["notes"].to_string();
    assert!(notes.contains("in moved to the end of") && notes.contains("out moved to the end of"), "{notes}");
    let clean = plan(&f, None, json!({"moments":[{"source":"A","in":3.5,"out":3.8}]})).unwrap();
    assert_eq!(clean["duration_ticks"], ticks(0.3), "between words: unchanged");
}
