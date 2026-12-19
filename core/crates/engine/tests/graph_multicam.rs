//! Interview camera steps: multicam.build (sync map -> synced multi-camera clip + edit sequence) and
//! multicam.switch (per-person mic levels -> camera cuts) end to end through review.native -> native.apply.
use assembly_engine::{
    Session,
    workflow::{graph_multicam, graph_runtime, node_registry},
};
use assembly_project::ItemId;
use assembly_time::{FrameRate, Tick};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

static NEXT: AtomicUsize = AtomicUsize::new(0);
struct Dir(PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn dir(tag: &str) -> Dir {
    let root = std::env::temp_dir().join(format!("appa-multicam-{tag}-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::SeqCst)));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    Dir(root)
}
fn binding(s: &Session) -> Value {
    json!({"project_path":s.path,"sequence":s.state.active_sequence.map(|id|id.0),"project_revision":s.revision})
}

#[test]
fn camera_steps_are_registered_prepare_steps() {
    let catalog = node_registry::catalog();
    for (id, inputs) in [("multicam.build", vec!["project", "sync_map"]), ("multicam.switch", vec!["project"])] {
        let node = catalog.iter().find(|n| n.id == id).unwrap();
        assert!(node.executable(), "{id}");
        assert_eq!(node.effect, node_registry::Effect::Prepare);
        assert_eq!(node.inputs.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), inputs);
        assert_eq!(node.outputs[0].kind, "native-edit-proposal");
    }
    let switch = catalog.iter().find(|n| n.id == "multicam.switch").unwrap();
    assert!(switch.validate_settings(&json!({"style":"dynamic","min_shot_s":2.0,"exceptions":"[]"})).is_ok());
    assert!(switch.validate_settings(&json!({"style":"frantic"})).is_err());
    assert!(switch.validate_settings(&json!({"min_shot_s":-1.0})).is_err());
}

/// Footage folder: three cameras (generator stand-ins, 8 s) and two lavs; the sync map places TX01 2 s into Wide and
/// 1 s before Eric (so Eric starts 3 s in), and TX02 0.5 s into both Wide and Guest (so Guest starts with Wide).
#[test]
fn build_syncs_cameras_through_shared_mics_and_opens_an_edit_sequence() {
    let d = dir("build");
    let (footage, analysis) = (d.0.join("Footage"), d.0.join("analysis"));
    std::fs::create_dir_all(&footage).unwrap();
    std::fs::create_dir_all(&analysis).unwrap();
    for cam in ["Wide", "Eric", "Guest"] {
        // A real camera extension (the safe import takes media files only); the opener below stands in for the decoder.
        std::fs::write(footage.join(format!("{cam}.mov")), cam).unwrap();
    }
    for mic in ["TX01", "TX02"] {
        std::fs::write(footage.join(format!("{mic}.wav")), assembly_media::wav::write_wav16(&vec![0.1; 6 * 48_000], 1, 48_000)).unwrap();
    }
    let map = analysis.join("sync-map.csv");
    std::fs::write(
        &map,
        "cam,status,cam_start,mic,mic_starts_at_cam_s,overlap_s,score\nWide,confirmed,,TX01,2.0,6,20\nEric,confirmed,,TX01,-1.0,6,20\nWide,confirmed,,TX02,0.5,6,20\nGuest,single,,TX02,0.5,6,20\n",
    )
    .unwrap();
    let sync_map =
        json!({"folder":footage,"analysis_dir":analysis,"file":{"path":map,"sha256":format!("{:x}", Sha256::digest(std::fs::read(&map).unwrap())),"bytes":0}});
    let mut s = Session::default();
    s.media.register_opener(|name, _| {
        name.ends_with(".mov").then(|| {
            Ok(Arc::new(assembly_media::generators::GeneratorSource::new(
                assembly_media::Generator::BarsAndTone,
                64,
                64,
                FrameRate::FPS_30,
                Tick::from_units(8, 1),
            )) as assembly_media::SharedSource)
        })
    });
    s.execute("file.newSequence", json!({"name":"Manual work","width":64,"height":64,"fps":30,"video":1,"audio":1})).unwrap();
    s.execute("file.saveAs", json!({"path":d.0.join("project.assembly")})).unwrap();

    let settings = json!({"cameras":"Wide, Eric, Guest","angle_names":"Both, Eric cam, Guest cam, Eric mic, Guest mic","name":"Ep 1 cameras"});
    let unsynced = graph_multicam::plan_build(&binding(&s), &sync_map, &json!({"cameras":"Wide, Lonely"}));
    assert!(unsynced.unwrap_err().contains("Lonely is not synced"));
    let proposal = graph_multicam::plan_build(&binding(&s), &sync_map, &settings).unwrap();
    assert_eq!(proposal["kind"], "multicam_build");
    let starts: Vec<_> =
        proposal["sources"].as_array().unwrap().iter().map(|s| (s["name"].as_str().unwrap().to_owned(), s["start_s"].as_f64().unwrap())).collect();
    assert_eq!(
        starts,
        [("Both".into(), 0.0), ("Eric cam".into(), 3.0), ("Guest cam".into(), 0.0), ("Eric mic".into(), 2.0), ("Guest mic".into(), 0.5)] as [(String, f64); 5]
    );

    let result = graph_multicam::apply_build(&mut s, &proposal).unwrap();
    let source = s.project.sequence(ItemId(result["source_sequence"].as_u64().unwrap())).unwrap();
    let cams = source.multicam.as_ref().unwrap();
    assert_eq!(cams.cameras.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["Both", "Eric cam", "Guest cam", "Eric mic", "Guest mic"]);
    assert!(cams.cameras[3].video_track.is_none() && cams.cameras[4].video_track.is_none(), "lavs are audio-only angles");
    let start_of = |k: usize| {
        let track = cams.cameras[k].video_track.or(cams.cameras[k].audio_tracks.first().copied()).unwrap();
        source.all_tracks().find(|t| t.id == track).unwrap().items[0].start.seconds()
    };
    for (k, want) in [(0, 0.0), (1, 3.0), (2, 0.0), (3, 2.0), (4, 0.5)] {
        assert!((start_of(k) - want).abs() < 0.02, "angle {k}: {} vs {want}", start_of(k));
    }
    assert!(s.project.items.values().filter_map(|i| i.as_media()).all(|m| m.mark_in.is_none()), "sync marks are restored");
    assert_eq!(s.state.active_sequence.map(|id| id.0), result["sequence"].as_u64());
    let edit = s.active_sequence().unwrap();
    assert!(edit.video_tracks[0].items[0].multicam.is_some(), "the edit sequence holds the multi-camera clip");
}

// --- multicam.switch through the runtime ---------------------------------------------------------------------------

/// A 1 kHz tone at -14 dBFS while talking, -54 dBFS bleed otherwise, 40 s at 48 kHz stereo.
fn mic_wav(talk: &[(f64, f64)]) -> Vec<u8> {
    let sr = 48_000.0;
    let samples: Vec<f32> = (0..(40.0 * sr) as usize)
        .flat_map(|i| {
            let t = i as f64 / sr;
            let amp = if talk.iter().any(|(a, b)| (*a..*b).contains(&t)) { 0.28 } else { 0.0028 };
            let v = (amp * (2.0 * std::f64::consts::PI * 1000.0 * t).sin()) as f32;
            [v, v]
        })
        .collect();
    assembly_engine::previews::write_wav_f32(&samples, 48_000)
}
fn request(s: &mut Session, p: Value) -> Value {
    graph_runtime::request(s, &p).unwrap()
}
fn action(s: &mut Session, op: &str, extra: Value) -> Value {
    let i = request(s, json!({"op":"inspect"}));
    let mut p =
        json!({"op":op,"run_id":i["snapshot"]["run_id"],"expected_run_revision":i["snapshot"]["revision"],"expected_project_revision":i["project_revision"]});
    p.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    request(s, p)
}
fn settle(s: &mut Session) -> Value {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        let r = action(s, "poll", json!({}));
        assert_eq!(r["ok"], true, "{r}");
        if r["snapshot"]["status"] != "preparing" && r["snapshot"]["status"] != "applying" {
            return r["snapshot"].clone();
        }
        assert!(std::time::Instant::now() < until, "preparation timed out");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Wide + Eric + Guest cameras and two lavs in a multi-camera clip on a saved edit sequence. Eric talks 0-12, Guest
/// says "mm-hm" 12-13, Eric 13-20, both 20-26, Guest 26-40.
#[test]
fn switch_cuts_to_the_talking_person_two_up_on_crosstalk_honours_exceptions_in_one_undo() {
    let d = dir("switch");
    let mut s = Session::default();
    let mut items = Vec::new();
    for name in ["Wide", "Eric", "Guest"] {
        items.push(s.execute("file.newColorMatte", json!({"name":name,"width":64,"height":36,"seconds":40})).unwrap()["item"].as_u64().unwrap());
    }
    for (file, talk) in [("Eric mic.wav", vec![(0.0, 12.0), (13.0, 26.0)]), ("Guest mic.wav", vec![(12.0, 13.0), (20.0, 40.0)])] {
        let path = d.0.join(file);
        let bytes = mic_wav(&talk);
        std::fs::write(&path, &bytes).unwrap();
        items.push(assembly_engine::commands::import_bytes(&mut s, path.to_str().unwrap(), bytes.into(), None).unwrap().0);
    }
    let mc = s.execute("clip.createMulticam", json!({"items":items,"method":"in","cameraNames":"clip"})).unwrap()["sequence"].as_u64().unwrap();
    s.execute("file.newSequenceFromClip", json!({"items":[mc]})).unwrap();
    s.execute("file.saveAs", json!({"path":d.0.join("episode.assembly")})).unwrap();
    let rate = s.active_sequence().unwrap().settings.frame_rate;
    let edit = s.state.active_sequence.unwrap();
    let before = s.active_sequence().unwrap().clone();

    let node = |id: &str, kind: &str, settings: Value| json!({"id":id,"type":kind,"type_version":"1","settings":settings,"skills":[]});
    let edge = |a: &str, ap: &str, b: &str, bp: &str| json!({"from":{"node":a,"port":ap},"to":{"node":b,"port":bp}});
    let graph = json!({"format":"appa.workflow","version":1,"id":"cameras","name":"Cameras","nodes":[
        node("project","project.context",json!({})),
        node("switch","multicam.switch",json!({"style":"conversational","exceptions":"[{\"start\":30,\"end\":32,\"angle\":\"Wide\"}]"})),
        node("review","review.native",json!({})),
        node("apply","native.apply",json!({})),
    ],"edges":[edge("project","project","switch","project"),edge("switch","proposal","review","proposal"),edge("review","reviewed","apply","reviewed")],
    "outputs":[{"name":"switched","node":"apply","port":"result"}]});
    let bound = request(&mut s, json!({"op":"inspect"}));
    let started = request(
        &mut s,
        json!({"op":"start","run_id":"cameras","expected_project_revision":bound["project_revision"],"binding":bound["binding"],"graph":graph}),
    );
    assert_eq!(started["ok"], true, "{started}");
    let waiting = settle(&mut s);
    assert_eq!(waiting["status"], "awaiting_review", "{waiting}");
    let proposal = waiting["waiting"][0]["preview"]["proposal"].clone();
    assert_eq!(proposal["kind"], "multicam_switch");
    let plan: Vec<_> =
        proposal["segments"].as_array().unwrap().iter().map(|s| (s["camera"].as_str().unwrap().to_owned(), s["reason"].as_str().unwrap().to_owned())).collect();
    let want: Vec<(String, String)> = [("Eric", "single"), ("Wide", "two-up"), ("Guest", "single"), ("Wide", "exception"), ("Guest", "single")]
        .iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect();
    assert_eq!(plan, want, "{proposal}");

    let undo = s.history.undo.len();
    assert_eq!(action(&mut s, "review", json!({"node_id":"review","decisions":{"approved":true}}))["ok"], true);
    let i = request(&mut s, json!({"op":"inspect"}));
    let token = i["snapshot"]["waiting"].as_array().unwrap().iter().find(|w| w["node_id"] == "apply").unwrap()["review_token"].clone();
    let applied = action(&mut s, "apply", json!({"node_id":"apply","review_token":token}));
    assert_eq!(applied["ok"], true, "{applied}");
    assert_eq!(settle(&mut s)["status"], "succeeded");
    // Two people: the stacked layout. A = Eric, B = Guest, then Eric and Guest again for the together shot. Shots:
    // Eric 0-20, together 20-26, Guest 26-30, together (the Wide exception) 30-32, Guest 32-40. A track is cut only
    // where it turns on or off, and the sound is not cut.
    let q = s.active_sequence().unwrap();
    let names: Vec<&str> = q.video_tracks.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["A: Eric", "B: Guest", "AB: Eric", "AB: Guest"]);
    let together: &[(f64, bool)] = &[(0.0, false), (20.0, true), (26.0, false), (30.0, true), (32.0, false)];
    let want: [&[(f64, bool)]; 4] = [&[(0.0, true), (20.0, false)], &[(0.0, false), (26.0, true), (30.0, false), (32.0, true)], together, together];
    for ((track, angle), want) in q.video_tracks.iter().zip([1, 2, 1, 2]).zip(want) {
        let got: Vec<(f64, bool)> = track.items.iter().map(|i| (i.start.seconds(), i.enabled)).collect();
        assert_eq!(got.len(), want.len(), "{}: {got:?}", track.name);
        for ((t, on), (wt, won)) in got.iter().zip(want) {
            assert!((t - wt).abs() <= rate.frame_duration().seconds() + 0.11 && on == won, "{}: {got:?}", track.name);
        }
        assert!(track.items.iter().all(|i| i.multicam.unwrap().angle == angle), "{}", track.name);
    }
    assert!(q.audio_tracks.iter().all(|t| t.items.len() <= 1), "the sound is not cut");
    // Every stacked copy has a real anchor and position (an unresolved "auto" NaN cannot be saved).
    for i in q.video_tracks.iter().flat_map(|t| &t.items) {
        let motion = i.effects.iter().find(|e| e.effect == "motion").unwrap();
        for param in ["anchor", "position"] {
            let assembly_project::ParamValue::Vec2(v) = &motion.param(param).unwrap().value else { panic!("{param}") };
            assert!(v.x.is_finite() && v.y.is_finite(), "{param} {v:?}");
        }
    }
    // The exception is marked over its range, with templated text and the camera-exception colour.
    let marks: Vec<_> = q.markers.iter().map(|m| (m.name.as_str(), m.start.seconds(), m.duration.seconds(), m.color, m.comment.as_str())).collect();
    assert_eq!(marks.len(), 1, "{marks:?}");
    let (name, start, length, color, comment) = marks[0];
    assert_eq!((name, color, comment), ("Camera exception: Wide 30.0-32.0 s", assembly_project::Label::Cerulean, "Step: switch"));
    assert!((start - 30.0).abs() < 0.04 && (length - 2.0).abs() < 0.04, "{marks:?}");
    assert_eq!(s.history.undo.len(), undo + 1, "one undo");
    // The switch went to a new version; the bound sequence is as it was.
    let version = s.state.active_sequence.unwrap();
    assert_ne!(version, edit);
    assert_eq!(s.project.sequence(edit).unwrap(), &before);
    // A rerun replaces the step's marker rather than adding a second one.
    let applied_once = s.history.undo.len();
    assembly_engine::workflow::graph_multicam::apply_switch(&mut s, &proposal).unwrap();
    assert_eq!(s.active_sequence().unwrap().markers.len(), 1);
    while s.history.undo.len() > applied_once {
        s.undo().unwrap();
    }
    s.undo().unwrap();
    assert!(s.project.sequence(version).is_none());
    assert_eq!(s.project.sequence(edit).unwrap(), &before);
}

/// Footage (Wide/Eric/Guest cameras, TX01/TX02 lavs, 6 s) and a saved project whose active sequence is a cut of Eric's
/// recording (as cleanup leaves it): `pieces` of Eric's file (seconds), picture and sound, back to back.
fn eric_cut(tag: &str, pieces: &[(f64, f64)]) -> (Dir, Session, Value, ItemId, ItemId) {
    let d = dir(tag);
    let (footage, analysis) = (d.0.join("Footage"), d.0.join("analysis"));
    std::fs::create_dir_all(&footage).unwrap();
    std::fs::create_dir_all(&analysis).unwrap();
    for cam in ["Wide", "Eric", "Guest"] {
        std::fs::write(footage.join(format!("{cam}.mov")), cam).unwrap();
    }
    for mic in ["TX01", "TX02"] {
        std::fs::write(footage.join(format!("{mic}.wav")), assembly_media::wav::write_wav16(&vec![0.1; 6 * 48_000], 1, 48_000)).unwrap();
    }
    let map = analysis.join("sync-map.csv");
    std::fs::write(
        &map,
        "cam,status,cam_start,mic,mic_starts_at_cam_s,overlap_s,score\nWide,confirmed,,TX01,2.0,6,20\nEric,confirmed,,TX01,-1.0,6,20\nWide,confirmed,,TX02,0.5,6,20\nGuest,single,,TX02,0.5,6,20\n",
    )
    .unwrap();
    let sync_map =
        json!({"folder":footage,"analysis_dir":analysis,"file":{"path":map,"sha256":format!("{:x}", Sha256::digest(std::fs::read(&map).unwrap())),"bytes":0}});
    let mut s = Session::default();
    s.media.register_opener(|name, _| {
        name.ends_with(".mov").then(|| {
            Ok(Arc::new(assembly_media::generators::GeneratorSource::new(
                assembly_media::Generator::BarsAndTone,
                64,
                64,
                FrameRate::FPS_30,
                Tick::from_units(8, 1),
            )) as assembly_media::SharedSource)
        })
    });
    let eric = footage.join("Eric.mov").to_string_lossy().into_owned();
    let item = assembly_engine::media_import::import(&mut s, std::slice::from_ref(&eric), None, &[footage.canonicalize().unwrap()]).unwrap()[0].item;
    s.execute("project.select", json!({"items":[item.0]})).unwrap();
    s.execute("file.newSequenceFromClip", json!({"items":[item.0]})).unwrap();
    let cut = s.state.active_sequence.unwrap();
    s.edit("Cut", |p, _| {
        let ids: Vec<u64> = (0..pieces.len() * 4).map(|_| p.alloc_id()).collect();
        let mut ids = ids.into_iter();
        let q = p.sequence_mut(cut).unwrap();
        for t in q.video_tracks.iter_mut().chain(q.audio_tracks.iter_mut()) {
            let whole = t.items[0].clone();
            t.items.clear();
            let mut at = Tick::ZERO;
            for (a, b) in pieces {
                let (a, b) = (Tick::from_seconds_f64(*a), Tick::from_seconds_f64(*b));
                let id = assembly_project::ClipId(ids.next().unwrap());
                t.items.push(assembly_project::TrackItem { id, start: at, source_in: a, duration: b - a, ..whole.clone() });
                at += b - a;
            }
        }
        Ok(())
    })
    .unwrap();
    s.execute("file.saveAs", json!({"path":d.0.join("project.assembly")})).unwrap();
    (d, s, sync_map, cut, item)
}

/// Bound to a cut of the first camera's recording (cleanup ran first), the build keeps the cut: a copy of that sequence
/// whose pictures become the same moments of the multi-camera clip, with the original sound (and its transcript)
/// left under it. The bound sequence itself is not changed.
#[test]
fn build_on_a_cut_sequence_keeps_its_cuts_and_sound() {
    let (_d, mut s, sync_map, cut, item) = eric_cut("oncut", &[(1.0, 5.0)]);
    let before = s.project.sequence(cut).unwrap().clone();

    let proposal = graph_multicam::plan_build(&binding(&s), &sync_map, &json!({"cameras":"Eric, Wide, Guest"})).unwrap();
    let result = graph_multicam::apply_build(&mut s, &proposal).unwrap();
    let edit = ItemId(result["sequence"].as_u64().unwrap());
    let source = ItemId(result["source_sequence"].as_u64().unwrap());
    assert_ne!(edit, cut);
    assert_eq!(s.project.sequence(cut).unwrap(), &before, "the cut itself is left alone");
    let q = s.project.sequence(edit).unwrap();
    let pic = &q.video_tracks[0].items[0];
    assert_eq!((pic.item, pic.multicam.map(|m| (m.enabled, m.angle))), (source, Some((true, 0))));
    assert_eq!((pic.start, pic.duration), (Tick::ZERO, Tick::from_units(4, 1)), "the cut's length stays");
    // The picture shows the same moment of Eric's file: through Eric's place in the multi-camera source.
    let src = s.project.sequence(source).unwrap();
    let track = src.multicam.as_ref().unwrap().cameras[0].video_track.unwrap();
    let eric_in_source = &src.video_tracks.iter().find(|t| t.id == track).unwrap().items[0];
    assert_eq!(pic.source_in - eric_in_source.start + eric_in_source.source_in, Tick::from_units(1, 1));
    assert_ne!(eric_in_source.start, eric_in_source.source_in, "Eric is not at the start of the multi-camera source");
    assert_eq!(q.audio_tracks[0].items[0].item, item, "the original sound stays");
    assert_eq!(s.state.active_sequence, Some(edit));
}

/// "mics": the edit's sound becomes one track per person mic, named by its angle, cut exactly where the cut sound was
/// cut and in sync (TX01 runs 1 s ahead of Eric's file, TX02 2.5 s; the second piece runs past the end of TX02, so
/// its TX02 piece is shorter), each mic carrying its own footage-log transcript, so the words read as before.
#[test]
fn build_with_mics_lays_one_cut_dialogue_track_per_mic_with_its_words() {
    let (d, mut s, sync_map, cut, item) = eric_cut("mics", &[(0.5, 1.5), (2.0, 4.0)]);
    let words = |t: &[(&str, f64, f64)]| json!({"sentences":[{"speaker":"Eric","tokens":t.iter().map(|(w, a, b)| json!({"text":w,"start":a,"end":b,"confidence":0.9})).collect::<Vec<_>>()}]});
    let dir = d.0.join("analysis/transcripts");
    std::fs::create_dir_all(&dir).unwrap();
    // Mic time: "Hello" 1.6 = Eric 0.6 = timeline 0.1; "there" (one word in two tokens) 3.2 = Eric 2.2 = timeline 1.2.
    std::fs::write(dir.join("TX01.json"), words(&[(" Hello", 1.6, 1.9), (" the", 3.2, 3.4), ("re", 3.4, 3.5)]).to_string()).unwrap();
    // No speaker name: the mic's angle name. "Hi" 4.6 = Eric 2.1 = timeline 1.1.
    std::fs::write(dir.join("TX02.json"), json!({"sentences":[{"tokens":[{"text":" Hi","start":4.6,"end":4.9}]}]}).to_string()).unwrap();
    // The cut sound's own transcript (the composite recording's).
    let mut tr = assembly_project::Transcript::default();
    tr.words.push(assembly_project::transcript::Word::new("Composite", Tick::from_units(1, 1), Tick::from_units(2, 1)));
    s.edit("Transcript", |p, _| {
        p.transcripts.insert(item, Arc::new(tr));
        Ok(())
    })
    .unwrap();
    let before = s.project.sequence(cut).unwrap().clone();

    let settings = json!({"cameras":"Eric, Wide, Guest","angle_names":"Eric cam, Wide, Guest cam, Eric mic, Guest mic","audio":"mics"});
    assert!(node_registry::catalog().iter().find(|n| n.id == "multicam.build").unwrap().validate_settings(&settings).is_ok());
    let proposal = graph_multicam::plan_build(&binding(&s), &sync_map, &settings).unwrap();
    let result = graph_multicam::apply_build(&mut s, &proposal).unwrap();
    assert_eq!(result["dialogue"], "mics");
    assert_eq!(s.project.sequence(cut).unwrap(), &before, "the cut keeps its sound");
    let q = s.project.sequence(ItemId(result["sequence"].as_u64().unwrap())).unwrap();
    assert_eq!(q.audio_tracks.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["Eric mic", "Guest mic"], "the composite sound is out");
    let secs = |t: Tick| (t.seconds() * 100.0).round() / 100.0;
    let pieces = |k: usize| q.audio_tracks[k].items.iter().map(|i| (secs(i.start), secs(i.duration), secs(i.source_in))).collect::<Vec<_>>();
    assert_eq!(pieces(0), [(0.0, 1.0, 1.5), (1.0, 2.0, 3.0)], "Eric mic: cut where the sound was cut, 1 s later in its file");
    assert_eq!(pieces(1), [(0.0, 1.0, 3.0), (1.0, 1.5, 4.5)], "Guest mic: 2.5 s later, ending where TX02 ends");
    let mic = |k: usize| q.audio_tracks[k].items[0].item;
    assert_ne!(mic(0), mic(1));
    assert!(q.audio_tracks.iter().flat_map(|t| &t.items).all(|i| i.item != item));
    // Same pictures as before: the cut's two pieces.
    assert_eq!(q.video_tracks[0].items.iter().map(|i| (secs(i.start), secs(i.duration))).collect::<Vec<_>>(), [(0.0, 1.0), (1.0, 2.0)]);

    let words = assembly_edit::transcript::sequence_words(q, &s.project.transcripts);
    let got: Vec<_> = words.iter().map(|w| (w.text.as_str(), secs(w.start), w.speaker.as_deref(), w.track)).collect();
    assert_eq!(got, [("Hello", 0.1, Some("Eric"), 0), ("Hi", 1.1, Some("Guest mic"), 1), ("there", 1.2, Some("Eric"), 0)]);
}

/// The cut sound is another project item of the first camera's file (an episode import makes its own item of the
/// recording): the mics still replace it, so the edit gets one dialogue track per person.
#[test]
fn build_with_mics_replaces_cut_sound_from_a_second_item_of_the_same_file() {
    let (d, mut s, sync_map, cut, item) = eric_cut("mics-dup", &[(0.5, 1.5), (2.0, 4.0)]);
    let dir = d.0.join("analysis/transcripts");
    std::fs::create_dir_all(&dir).unwrap();
    for mic in ["TX01", "TX02"] {
        std::fs::write(dir.join(format!("{mic}.json")), json!({"sentences":[{"tokens":[{"text":" Hi","start":1.6,"end":1.9}]}]}).to_string()).unwrap();
    }
    let mut tr = assembly_project::Transcript::default();
    tr.words.push(assembly_project::transcript::Word::new("Composite", Tick::from_units(1, 1), Tick::from_units(2, 1)));
    let dup = s
        .edit("Second item of the same file", |p, _| {
            let mut copy = p.item(item).unwrap().clone();
            let id = ItemId(p.alloc_id());
            copy.id = id;
            p.items.insert(id, copy);
            p.transcripts.insert(id, Arc::new(tr));
            let q = p.sequence_mut(cut).unwrap();
            for i in q.video_tracks.iter_mut().chain(q.audio_tracks.iter_mut()).flat_map(|t| t.items.iter_mut()) {
                i.item = id;
            }
            Ok(id)
        })
        .unwrap();
    assert!(dup.0 > item.0, "the build finds the first item of the file, not the one the cut uses");
    let settings = json!({"cameras":"Eric, Wide, Guest","angle_names":"Eric cam, Wide, Guest cam, Eric mic, Guest mic","audio":"mics"});
    let proposal = graph_multicam::plan_build(&binding(&s), &sync_map, &settings).unwrap();
    let result = graph_multicam::apply_build(&mut s, &proposal).unwrap();
    assert_eq!(result["dialogue"], "mics");
    let q = s.project.sequence(ItemId(result["sequence"].as_u64().unwrap())).unwrap();
    assert_eq!(q.audio_tracks.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["Eric mic", "Guest mic"]);
    assert!(q.audio_tracks.iter().flat_map(|t| &t.items).all(|i| i.item != dup && i.item != item));
    let secs = |t: Tick| (t.seconds() * 100.0).round() / 100.0;
    assert_eq!(
        q.audio_tracks[0].items.iter().map(|i| (secs(i.start), secs(i.duration), secs(i.source_in))).collect::<Vec<_>>(),
        [(0.0, 1.0, 1.5), (1.0, 2.0, 3.0)]
    );
}

/// A mic without a transcript while the cut sound has one: the sound stays as it was, so captions keep their words.
#[test]
fn build_with_mics_keeps_the_cut_sound_when_a_mic_has_no_words() {
    let (d, mut s, sync_map, _cut, item) = eric_cut("nowords", &[(1.0, 5.0)]);
    std::fs::create_dir_all(d.0.join("analysis/transcripts")).unwrap();
    std::fs::write(d.0.join("analysis/transcripts/TX01.json"), json!({"sentences":[]}).to_string()).unwrap();
    s.edit("Transcript", |p, _| {
        p.transcripts.insert(item, Arc::new(assembly_project::Transcript::default()));
        Ok(())
    })
    .unwrap();
    let proposal = graph_multicam::plan_build(&binding(&s), &sync_map, &json!({"cameras":"Eric, Wide, Guest","audio":"mics"})).unwrap();
    let result = graph_multicam::apply_build(&mut s, &proposal).unwrap();
    assert_eq!(result["dialogue"], "camera");
    assert_eq!(s.active_sequence().unwrap().audio_tracks[0].items[0].item, item);
}
