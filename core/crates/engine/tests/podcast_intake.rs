use assembly_engine::{Services, Session};
use assembly_media::{Generator, SharedSource, generators::GeneratorSource};
use assembly_project::{ItemId, ItemKind, Label, MediaClip, MediaRef};
use assembly_time::{FrameRate, Tick, TimeRange};
use serde_json::{Value, json};
use std::sync::Arc;

struct NoWrites;
impl Services for NoWrites {
    fn read_file(&self, path: &str) -> std::io::Result<Vec<u8>> {
        // Synthetic sources are injected below; distinct stub bytes give analysis a stable
        // original-file fingerprint without introducing filesystem writes into these tests.
        Ok(path.as_bytes().to_vec())
    }
    fn write_file(&self, _: &str, _: &[u8]) -> std::io::Result<()> {
        panic!("Raw intake must never write to original recordings");
    }
}
fn seconds(n: f64) -> Tick {
    Tick::from_seconds_f64(n)
}
fn session() -> Session {
    Session::new(Arc::new(NoWrites))
}
fn add(s: &mut Session, name: &str, source: SharedSource) -> ItemId {
    let item = s
        .edit("Synthetic recording", |p, _| {
            Ok(p.add_item(
                name,
                Label::Blue,
                ItemKind::Media(MediaClip {
                    media: MediaRef::File { path: format!("/{name}") },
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
            ))
        })
        .unwrap();
    s.media.insert_file(item, &format!("/{name}"), source);
    item
}
fn audio(s: &mut Session, name: &str, duration: f64) -> ItemId {
    wav(s, name, &vec![0.1; (duration * 8000.0) as usize])
}
fn wav(s: &mut Session, name: &str, samples: &[f32]) -> ItemId {
    let bytes = assembly_media::wav::write_wav16(samples, 1, 8000);
    add(s, name, Arc::new(assembly_media::wav::WavSource::parse(name, bytes.into()).unwrap()))
}
fn video(s: &mut Session, name: &str, duration: f64, color: [f32; 4]) -> ItemId {
    add(s, name, Arc::new(GeneratorSource::new(Generator::ColorMatte { color }, 64, 36, FrameRate::FPS_25, seconds(duration))))
}
fn plan(groups: Value, clock: usize, audio: usize) -> Value {
    json!({"title":"Fresh episode","groups":groups,"clockGroup":clock,"audioGroup":audio})
}
fn sheet(s: &mut Session, change: impl FnOnce(&mut Value)) {
    let sequence = s.state.active_sequence.unwrap();
    s.edit("Synthetic reviewed decisions", |p, _| {
        let r = p.podcast_episodes.get_mut(&sequence).unwrap();
        let mut doc: Value = serde_json::from_str(&r.documents["edits.json"]).unwrap();
        change(&mut doc);
        r.documents.insert("edits.json".into(), doc.to_string().into());
        Ok(())
    })
    .unwrap();
}
fn split(s: &mut Session) -> (ItemId, Vec<ItemId>) {
    let a = audio(s, "mix-part-1.wav", 4.0);
    let b = audio(s, "mix-part-2.wav", 4.0);
    let c = video(s, "camera-part-1.mov", 4.0, [1.0, 0.0, 0.0, 1.0]);
    let d = video(s, "camera-part-2.mov", 4.0, [0.0, 0.0, 1.0, 1.0]);
    let p = plan(
        json!([
            {"name":"Dialogue","clips":[{"item":b.0,"start":4},{"item":a.0,"start":0}]},
            {"name":"Wide camera","clips":[{"item":d.0,"start":4},{"item":c.0,"start":0}]}
        ]),
        0,
        0,
    );
    let result = s.execute("podcast.intake.create", p).unwrap();
    (ItemId(result["sequence"].as_u64().unwrap()), vec![a, b, c, d])
}

#[test]
fn reviewed_segments_form_one_clock_one_camera_and_one_undoable_episode() {
    let mut s = session();
    let a = audio(&mut s, "dialogue-1.wav", 4.0);
    let b = audio(&mut s, "dialogue-2.wav", 4.0);
    let c = video(&mut s, "wide.mov", 10.0, [0.4, 0.2, 0.1, 1.0]);
    let before = s.project.clone();
    let n = s.history.undo.len();
    let result = s
        .execute(
            "podcast.intake.create",
            plan(
                json!([
                    {"name":"Dialogue","clips":[{"item":b.0,"start":4},{"item":a.0,"start":0}]},
                    {"name":"Wide camera","clips":[{"item":c.0,"start":-1}]}
                ]),
                0,
                0,
            ),
        )
        .unwrap();
    assert_eq!(result["duration"], 8.0);
    assert_eq!(result["recordings"], 3);
    assert_eq!(s.history.undo.len(), n + 1);
    let q = s.active_sequence().unwrap();
    assert_eq!(q.audio_tracks[0].name, "Dialogue");
    assert_eq!(q.video_tracks[0].name, "Wide camera");
    assert_eq!(q.audio_tracks[0].items.iter().map(|c| c.item).collect::<Vec<_>>(), vec![a, b]);
    assert_eq!(q.video_tracks[0].items[0].source_in, seconds(1.0));
    assert_eq!(q.video_tracks[0].items[0].duration, seconds(8.0));
    assert!(q.audio_tracks.iter().skip(1).all(|t| t.muted && !t.enabled));
    let inspect = s.execute("podcast.episode.panelInspect", json!({})).unwrap();
    assert_eq!(
        inspect["sourceSpans"],
        json!([
            {"sourceStart":0.0,"sourceEnd":4.0,"start":0.0,"end":4.0},
            {"sourceStart":4.0,"sourceEnd":8.0,"start":4.0,"end":8.0}
        ])
    );
    assert_eq!(inspect["sheet"]["feeds"].as_array().unwrap().len(), 1);
    assert_eq!(inspect["sheet"]["feeds"][0]["name"], "Wide camera");
    assert_eq!(s.project.item(c), before.item(c), "source media is preserved");
    let after = s.project.clone();
    assert_eq!(*after, assembly_format::decode(&assembly_format::encode(&after, true).unwrap()).unwrap().project);
    s.undo().unwrap();
    assert_eq!(s.project, before);
    s.redo().unwrap();
    assert_eq!(s.project, after);
    let history = s.history.undo.len();
    assert!(s.execute("podcast.intake.create", json!({})).is_err());
    assert_eq!(s.history.undo.len(), history);
    assert_eq!(s.project, after);
}

#[test]
fn invalid_or_ambiguous_placement_plans_never_partially_mutate_project() {
    let mut s = session();
    let a = audio(&mut s, "one.wav", 4.0);
    let b = audio(&mut s, "two.wav", 4.0);
    let c = video(&mut s, "camera.mov", 4.0, [0.1, 0.2, 0.3, 1.0]);
    let valid = plan(json!([{"name":"Dialogue","clips":[{"item":a.0,"start":0},{"item":b.0,"start":4}]}]), 0, 0);
    let mut cases = Vec::new();
    for start in [-1.0, 3.5, 4.5, 43_201.0] {
        let mut p = valid.clone();
        p["groups"][0]["clips"][1]["start"] = json!(start);
        cases.push(p);
    }
    let mut p = valid.clone();
    p["groups"][0]["clips"][1]["item"] = json!(a.0);
    cases.push(p);
    let mut p = valid.clone();
    p["groups"][0]["clips"][1]["item"] = json!(c.0);
    cases.push(p);
    let mut p = valid.clone();
    p["audioGroup"] = json!(4);
    cases.push(p);
    let mut p = valid.clone();
    p["audioGroups"] = json!([]);
    cases.push(p);
    let mut p = valid.clone();
    p["audioGroups"] = json!([0, 0]);
    cases.push(p);
    let mut p = valid.clone();
    p["groups"].as_array_mut().unwrap().push(json!({"name":"Late camera","clips":[{"item":c.0,"start":9}]}));
    cases.push(p);
    let before = s.project.clone();
    let state = serde_json::to_value(&s.state).unwrap();
    let history = s.history.undo.len();
    for p in cases {
        assert!(s.execute("podcast.intake.create", p.clone()).is_err(), "{p}");
        assert_eq!(s.project, before, "{p}");
        assert_eq!(serde_json::to_value(&s.state).unwrap(), state, "{p}");
        assert_eq!(s.history.undo.len(), history, "{p}");
    }
}

#[test]
fn cuts_across_recording_boundaries_keep_seek_preview_and_saved_source_times() {
    let mut s = session();
    let (source, _) = split(&mut s);
    sheet(&mut s, |sheet| sheet["edits"] = json!([{"id":"middle","kind":"cut","start":3,"end":5,"status":"approved"}]));
    let source_project = s.project.clone();
    let before = s.execute("podcast.episode.previewCuts", json!({"ids":["middle"],"after":false})).unwrap();
    assert_eq!(before["segments"], json!([TimeRange::new(seconds(2.0), seconds(4.0))]));
    let result = s.execute("podcast.episode.applyCuts", json!({})).unwrap();
    assert_eq!(result["removedSeconds"], 2.0);
    assert_eq!(s.active_sequence().unwrap().duration(), seconds(6.0));
    assert_eq!(s.project.sequence(source), source_project.sequence(source));
    s.execute("podcast.episode.seek", json!({"seconds":6})).unwrap();
    assert_eq!(s.playhead(), seconds(4.0));
    assert!(s.execute("podcast.episode.seek", json!({"seconds":4})).is_err());
    let spans = s.execute("podcast.episode.panelInspect", json!({})).unwrap()["sourceSpans"].clone();
    assert_eq!(
        spans,
        json!([
            {"sourceStart":0.0,"sourceEnd":3.0,"start":0.0,"end":3.0},
            {"sourceStart":5.0,"sourceEnd":8.0,"start":3.0,"end":6.0}
        ])
    );
}

#[test]
fn segmented_camera_feed_renders_across_cuts_without_becoming_multiple_cameras() {
    let mut s = session();
    let (source, _) = split(&mut s);
    sheet(&mut s, |sheet| {
        sheet["activeComp"] = json!("shots");
        sheet["edits"] = json!([{"id":"middle","kind":"cut","start":3,"end":5,"status":"approved"}]);
    });
    let original = s.project.clone();
    let render = |s: &Session, id, time| {
        let provider = s.media.full_res_provider(s.project.clone(), s.services.clone());
        assembly_render::render_sequence(&s.project, id, seconds(time), Default::default(), &provider).to_rgba8()
    };
    let first = render(&s, source, 2.0);
    let second = render(&s, source, 6.0);
    assert_ne!(first, second);
    s.execute("podcast.episode.applyEdits", json!({})).unwrap();
    let edited = s.state.active_sequence.unwrap();
    assert_eq!(render(&s, edited, 2.0), first);
    assert_eq!(render(&s, edited, 4.0), second);
    assert_eq!(s.active_sequence().unwrap().video_tracks.iter().filter(|t| t.enabled).count(), 1);
    assert_eq!(s.active_sequence().unwrap().video_tracks.iter().find(|t| t.name == "Podcast camera 1").unwrap().items.len(), 2);
    assert_eq!(s.project.sequence(source), original.sequence(source));
    s.execute("podcast.episode.seek", json!({"seconds":6})).unwrap();
    assert_eq!(s.playhead(), seconds(4.0), "hidden original clock drives seek, not generated shots");
}

#[test]
fn picture_applies_to_every_segment_of_a_camera_group_and_keeps_hidden_video_clock() {
    let mut s = session();
    let a = video(&mut s, "camera-first.mov", 4.0, [1.0, 0.0, 0.0, 1.0]);
    let b = video(&mut s, "camera-second.mov", 4.0, [0.0, 0.0, 1.0, 1.0]);
    let mix = audio(&mut s, "dialogue.wav", 8.0);
    s.execute(
        "podcast.intake.create",
        plan(
            json!([
                {"name":"Wide camera","clips":[{"item":a.0,"start":0},{"item":b.0,"start":4}]},
                {"name":"Dialogue mix","clips":[{"item":mix.0,"start":0}]}
            ]),
            0,
            1,
        ),
    )
    .unwrap();
    s.execute("podcast.episode.applyPanelPicture", json!({"layers":[{"srcTrack":0,"spec":{},"on":[[0,8]]}]})).unwrap();
    let q = s.active_sequence().unwrap();
    assert!(!q.video_tracks[0].enabled, "original camera is retained as the hidden timing reference");
    let pictures: Vec<_> = q.video_tracks.iter().filter(|t| t.enabled).flat_map(|t| &t.items).collect();
    assert_eq!(pictures.len(), 2);
    assert_eq!(pictures.iter().map(|c| c.item).collect::<Vec<_>>(), vec![a, b]);
    s.execute("podcast.episode.seek", json!({"seconds":6})).unwrap();
    assert_eq!(s.playhead(), seconds(6.0));
    let inspection = s.execute("podcast.episode.panelInspect", json!({})).unwrap();
    assert_eq!(inspection["sourceTimingSupported"], true);
    assert_eq!(inspection["sourceSpans"].as_array().unwrap().len(), 2);
    sheet(&mut s, |sheet| sheet["edits"] = json!([{"id":"middle","kind":"cut","start":3,"end":5,"status":"approved"}]));
    s.execute("podcast.episode.applyCuts", json!({})).unwrap();
    assert_eq!(s.active_sequence().unwrap().duration(), seconds(6.0));
    s.execute("podcast.episode.seek", json!({"seconds":6})).unwrap();
    assert_eq!(s.playhead(), seconds(4.0));
}

#[test]
fn explicitly_consecutive_video_files_stay_joined_after_frame_alignment() {
    for (duration, roundtrip_tick) in [(4.02, 0), (4.03, 0), (4.03, 1)] {
        let mut s = session();
        let a = video(&mut s, "fractional-first.mov", duration, [1.0, 0.0, 0.0, 1.0]);
        let b = add(
            &mut s,
            "different-rate-second.mov",
            Arc::new(GeneratorSource::new(Generator::ColorMatte { color: [0.0, 0.0, 1.0, 1.0] }, 64, 36, FrameRate::FPS_30, seconds(4.0))),
        );
        let mix = audio(&mut s, "dialogue.wav", 10.0);
        let start = Tick(seconds(duration).0 + roundtrip_tick).seconds();
        let mut p = plan(
            json!([
                {"name":"Camera","clips":[{"item":a.0,"start":0},{"item":b.0,"start":start}]},
                {"name":"Dialogue","clips":[{"item":mix.0,"start":0}]}
            ]),
            0,
            1,
        );
        let before = s.project.clone();
        // A deliberate two-frame gap still fails the clock continuity check.
        p["groups"][0]["clips"][1]["start"] = json!(duration + 0.08);
        assert!(s.execute("podcast.intake.create", p.clone()).is_err());
        assert_eq!(s.project, before);
        p["groups"][0]["clips"][1]["start"] = json!(start);
        s.execute("podcast.intake.create", p).unwrap();
        let q = s.active_sequence().unwrap();
        let clips = &q.video_tracks[0].items;
        assert_eq!(clips[0].end(), seconds(4.0));
        assert_eq!(clips[1].start, clips[0].end(), "{duration}, roundtrip {roundtrip_tick}");
        assert_eq!(q.duration(), seconds(8.0));
        assert_eq!(s.project.item(a), before.item(a), "fractional original remains intact");
        let inspect = s.execute("podcast.episode.panelInspect", json!({})).unwrap();
        assert_eq!(inspect["sourceSpans"][1]["sourceStart"], 4.0);
    }
}

#[test]
fn panel_save_accepts_browser_integer_duration_roundtrip_but_rejects_real_changes() {
    let mut s = session();
    let (id, _) = split(&mut s);
    let mut incoming: Value = serde_json::from_str(&s.project.podcast_episodes[&id].documents["edits.json"]).unwrap();
    assert!(incoming["episode"]["durationSeconds"].is_f64());
    incoming["episode"]["durationSeconds"] = json!(8);
    incoming["activeComp"] = json!("shots");
    s.execute("podcast.episode.savePanelState", json!({"sheet":incoming})).unwrap();
    let before = s.project.clone();
    incoming["episode"]["durationSeconds"] = json!(9);
    assert!(s.execute("podcast.episode.savePanelState", json!({"sheet":incoming})).is_err());
    assert_eq!(s.project, before);
}

#[test]
fn unnamed_split_recordings_get_stable_generic_tracks_and_traceable_native_receipt() {
    let mut s = session();
    let a = audio(&mut s, "alice-host-part-1.wav", 4.0);
    let b = audio(&mut s, "alice-host-part-2.wav", 4.0);
    let c = video(&mut s, "guest-cam-part-1.mov", 4.0, [1.0, 0.0, 0.0, 1.0]);
    let d = video(&mut s, "guest-cam-part-2.mov", 4.0, [0.0, 0.0, 1.0, 1.0]);
    let e = audio(&mut s, "bob-guest.wav", 8.0);
    let before = s.project.clone();
    let mut p = plan(
        json!([
            {"clips":[{"item":b.0,"start":4},{"item":a.0,"start":0}]},
            {"clips":[{"item":d.0,"start":4},{"item":c.0,"start":0}]},
            {"clips":[{"item":e.0,"start":0}]}
        ]),
        0,
        0,
    );
    p["audioGroups"] = json!([0, 2]);
    s.execute("podcast.intake.create", p.clone()).unwrap();
    let q = s.active_sequence().unwrap();
    assert_eq!(q.video_tracks[0].name, "Camera 1", "filenames do not identify the camera's speaker");
    assert_eq!(q.audio_tracks.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), vec!["Microphone 1", "Microphone 2"]);
    assert_eq!(q.video_tracks[0].items.iter().map(|c| c.item).collect::<Vec<_>>(), vec![c, d]);
    let record = &s.project.podcast_episodes[&s.state.active_sequence.unwrap()];
    let receipt: Value = serde_json::from_str(&record.documents["native-intake.json"]).unwrap();
    assert_eq!(receipt["version"], 2);
    assert_eq!(receipt["durationTicks"], seconds(8.0).0);
    assert_eq!(receipt["plan"], p);
    assert_eq!(receipt["groups"][0]["nameOrigin"], "generic");
    assert_eq!(receipt["groups"][0]["audioTrack"], q.audio_tracks[0].id.0);
    assert_eq!(receipt["groups"][1]["videoTrack"], q.video_tracks[0].id.0);
    assert_eq!(receipt["groups"][0]["recordings"][1]["originalFilename"], "alice-host-part-2.wav");
    assert_eq!(receipt["groups"][0]["recordings"][1]["path"], "/alice-host-part-2.wav");
    assert_eq!(receipt["groups"][0]["recordings"][1]["offsetTicks"], seconds(4.0).0);
    assert_eq!(receipt["groups"][0]["recordings"][1]["sourceInTicks"], 0);
    assert_eq!(receipt["groups"][0]["recordings"][1]["timelineDurationTicks"], seconds(4.0).0);
    for item in [a, b, c, d, e] {
        assert_eq!(s.project.item(item), before.item(item));
    }
}

#[test]
fn retrying_applied_plan_preserves_manual_names_history_and_saved_project() {
    let mut s = session();
    let mic = audio(&mut s, "dialogue.wav", 4.0);
    let camera = video(&mut s, "camera.mov", 4.0, [1.0, 0.0, 0.0, 1.0]);
    let p = plan(
        json!([
            {"name":"Dialogue mix","clips":[{"item":mic.0,"start":0}]},
            {"name":"Wide camera","clips":[{"item":camera.0,"start":0}]}
        ]),
        0,
        0,
    );
    let original = s.project.clone();
    let applied = s.execute("podcast.intake.create", p.clone()).unwrap();
    let assembled = s.project.clone();
    let record = &s.project.podcast_episodes[&s.state.active_sequence.unwrap()];
    let receipt: Value = serde_json::from_str(&record.documents["native-intake.json"]).unwrap();
    assert_eq!(receipt["groups"][0]["nameOrigin"], "provided");
    s.edit("Rename recording tracks", |project, state| {
        let q = project.sequence_mut(state.active_sequence.unwrap()).unwrap();
        q.audio_tracks[0].name = "Reviewed dialogue".into();
        q.video_tracks[0].name = "Studio wide".into();
        Ok(())
    })
    .unwrap();
    s.set_playhead(seconds(2.0));
    let renamed = s.project.clone();
    let state = serde_json::to_value(&s.state).unwrap();
    let history = s.history.undo.len();
    for _ in 0..2 {
        let result = s.execute("podcast.intake.create", p.clone()).unwrap();
        assert_eq!(result["sequence"], applied["sequence"]);
        assert_eq!(result["alreadyApplied"], true);
        assert_eq!(s.project, renamed);
        assert_eq!(serde_json::to_value(&s.state).unwrap(), state);
        assert_eq!(s.history.undo.len(), history);
    }
    let mut changed = p.clone();
    changed["groups"][1]["name"] = json!("Replacement camera");
    assert!(s.execute("podcast.intake.create", changed).is_err());
    assert_eq!(s.project, renamed);
    assert_eq!(s.history.undo.len(), history);
    let mut reopened = session();
    reopened.project = Arc::new(assembly_format::decode(&assembly_format::encode(&s.project, true).unwrap()).unwrap().project);
    assert_eq!(reopened.execute("podcast.intake.create", p).unwrap()["alreadyApplied"], true);
    assert_eq!(reopened.project, renamed);
    s.undo().unwrap();
    assert_eq!(s.project, assembled, "retry adds no undo step after the manual rename");
    s.undo().unwrap();
    assert_eq!(s.project, original, "assembly remains one undoable step");
    s.redo().unwrap();
    assert_eq!(s.project, assembled);
    s.redo().unwrap();
    assert_eq!(s.project, renamed);
}

#[test]
fn preferred_camera_is_independent_of_group_order_clock_and_separate_dialogue() {
    let mut s = session();
    let cloud = video(&mut s, "cloud-composite.mov", 8.0, [0.1, 0.2, 0.3, 1.0]);
    let local = add(
        &mut s,
        "local-camera.mov",
        Arc::new(GeneratorSource::new(Generator::ColorMatte { color: [0.3, 0.2, 0.1, 1.0] }, 128, 72, FrameRate::FPS_30, seconds(8.0))),
    );
    let host = audio(&mut s, "host.wav", 8.0);
    let guest = audio(&mut s, "guest.wav", 8.0);
    let mix = audio(&mut s, "cloud-mix.wav", 8.0);
    let before = s.project.clone();
    let p = json!({"title":"Preferred originals","clockGroup":0,"primaryVideoGroup":1,"audioGroups":[2,3],"groups":[
        {"name":"Composite fallback","clips":[{"item":cloud.0,"start":0}]},
        {"name":"Local camera","clips":[{"item":local.0,"start":0}]},
        {"name":"Host microphone","clips":[{"item":host.0,"start":0}]},
        {"name":"Guest microphone","clips":[{"item":guest.0,"start":0}]},
        {"name":"Cloud mix","clips":[{"item":mix.0,"start":0}]}
    ]});
    s.execute("podcast.intake.create", p.clone()).unwrap();
    let q = s.active_sequence().unwrap();
    assert!(!q.video_tracks[0].enabled);
    assert!(q.video_tracks[1].enabled);
    assert_eq!((q.settings.width, q.settings.height, q.settings.frame_rate), (128, 72, FrameRate::FPS_30));
    assert_eq!(
        q.audio_tracks.iter().filter(|t| t.enabled && !t.muted).map(|t| t.name.as_str()).collect::<Vec<_>>(),
        vec!["Host microphone", "Guest microphone"]
    );
    let inspect = s.execute("podcast.episode.panelInspect", json!({})).unwrap();
    assert_eq!(inspect["sheet"]["feeds"][0]["name"], "Local camera");
    assert_eq!(inspect["sheet"]["feeds"][0]["track"], 1);
    let after = s.project.clone();
    assert_eq!(*after, assembly_format::decode(&assembly_format::encode(&after, true).unwrap()).unwrap().project);
    assert_eq!(s.execute("podcast.intake.create", p).unwrap()["alreadyApplied"], true);
    s.undo().unwrap();
    assert_eq!(s.project, before);
    s.redo().unwrap();
    assert_eq!(s.project, after);
}

#[test]
fn invalid_primary_camera_selection_never_mutates_the_episode() {
    let mut s = session();
    let mic = audio(&mut s, "microphone.wav", 8.0);
    let camera = video(&mut s, "camera.mov", 8.0, [0.1, 0.2, 0.3, 1.0]);
    let before = s.project.clone();
    for invalid in [json!(0), json!(2), json!(-1), json!(0.5), json!("1"), Value::Null] {
        let mut p = plan(
            json!([
                {"name":"Microphone","clips":[{"item":mic.0,"start":0}]},
                {"name":"Camera","clips":[{"item":camera.0,"start":0}]}
            ]),
            0,
            0,
        );
        p["primaryVideoGroup"] = invalid;
        assert!(s.execute("podcast.intake.create", p).is_err());
        assert_eq!(s.project, before);
    }
}
