use assembly_engine::{Services, Session};
use assembly_media::{Generator, generators::GeneratorSource};
use assembly_project::{ClipId, ItemId, Track, TrackId, TrackKind};
use assembly_time::{FrameRate, Tick};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};

struct Files(BTreeMap<String, Vec<u8>>);
impl Services for Files {
    fn read_file(&self, path: &str) -> std::io::Result<Vec<u8>> {
        self.0.get(path).cloned().ok_or(std::io::ErrorKind::NotFound.into())
    }
    fn write_file(&self, _: &str, _: &[u8]) -> std::io::Result<()> {
        panic!("The episode package must remain unchanged")
    }
}

fn fixture() -> Session {
    let sheet = json!({"version":2,"episode":{"id":"picture","title":"Picture","durationSeconds":6,
        "sources":[{"id":"main","role":"video","file":"video.camera"}],"speakers":[{"id":1,"name":"Host"}]},
        "edits":[{"id":"punch","kind":"punch_in","start":1,"end":2,"scale":125,"status":"approved"}]});
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(32, 18, image::Rgba([20, 40, 60, 255])).write_to(&mut png, image::ImageFormat::Png).unwrap();
    let files = BTreeMap::from([
        ("/b/edits.json".into(), serde_json::to_vec(&sheet).unwrap()),
        ("/b/transcript.json".into(), br#"{"words":[]}"#.to_vec()),
        ("/b/video.camera".into(), vec![1, 2, 3]),
        ("/render/hold.png".into(), png.into_inner()),
    ]);
    let s = Session::new(Arc::new(Files(files)));
    s.media.register_opener(|name, _| {
        name.ends_with(".camera").then(|| {
            Ok(Arc::new(GeneratorSource::new(Generator::BarsAndTone, 640, 360, FrameRate::FPS_25, Tick::from_seconds_f64(6.0))) as assembly_media::SharedSource)
        })
    });
    s
}

fn overlay(id: &str) -> Value {
    json!({"id":id,"label":id,"start":0,"end":6,"assetPath":"/render/hold.png","recipe":{"painter":"original"}})
}

fn bundle(s: &Session) -> Value {
    json!({"layers":[{"srcTrack":0,"spec":{},"on":[[0,6]]}],"recipe":{"layout":{"speakers":1}},
        "bundle":{"activeComp":"layout","sidebar":[overlay("sidebar-hold")],"frame":[overlay("frame-hold")],
        "chapters":[overlay("chapter-card")],"punches":[{"id":"punch","start":1,"end":2,"scale":125}],
        "expectedSequence":s.state.active_sequence.unwrap().0,"expectedRevision":s.revision}})
}

#[test]
fn old_picture_chain_has_separate_history_and_partial_undo() {
    let mut s = fixture();
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    let before = s.project.clone();
    let history = s.history.undo.len();
    s.execute("podcast.episode.applyPanelPicture", json!({"layers":[{"srcTrack":0,"spec":{},"on":[[0,6]]}]})).unwrap();
    s.execute("podcast.episode.placePanelMedia", json!({"group":"sidebar","overlays":[overlay("sidebar-hold")]})).unwrap();
    assert_eq!(s.history.undo.len(), history + 2);
    s.undo().unwrap();
    assert_ne!(s.project, before, "one Undo leaves the camera composition behind");
}

#[test]
fn first_picture_names_camera_versions_and_removes_only_the_unused_default_lane() {
    let mut s = fixture();
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    let seq = s.state.active_sequence.unwrap();
    let before = s.project.clone();
    let source = s.active_sequence().unwrap().video_tracks[0].clone();
    let default = s.active_sequence().unwrap().video_tracks[1].clone();
    assert_eq!(default.name, "Video 2");
    s.execute("podcast.episode.applyPanelPicture", json!({"layers":[{"srcTrack":0,"spec":{},"on":[[0,6]]}]})).unwrap();
    let q = s.active_sequence().unwrap();
    assert_eq!(q.video_tracks.len(), 2);
    assert_eq!(q.video_tracks[0].id, source.id);
    assert_eq!(q.video_tracks[0].name, "Camera — original backup");
    assert!(!q.video_tracks[0].enabled);
    assert_eq!(q.video_tracks[0].items, source.items);
    assert_eq!(q.video_tracks[1].name, "Camera — edited");
    assert_eq!(q.video_tracks[1].items.len(), 1);
    assert!(!q.video_tracks.iter().any(|t| t.id == default.id));
    let after = s.project.clone();
    s.undo().unwrap();
    assert_eq!(s.project, before);
    s.redo().unwrap();
    assert_eq!(s.project, after);
    s.execute("podcast.episode.applyPanelPicture", json!({"layers":[{"srcTrack":0,"spec":{},"on":[[0,6]]}]})).unwrap();
    assert_eq!(s.project.sequence(seq).unwrap().video_tracks.len(), 2);
}

#[test]
fn picture_keeps_a_custom_empty_lane() {
    let mut s = fixture();
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    let seq = s.state.active_sequence.unwrap();
    s.edit("Name empty lane", |project, _| {
        project.sequence_mut(seq).unwrap().video_tracks[1].name = "Future cutaways".into();
        Ok(())
    })
    .unwrap();
    s.execute("podcast.episode.applyPanelPicture", json!({"layers":[{"srcTrack":0,"spec":{},"on":[[0,6]]}]})).unwrap();
    assert!(s.active_sequence().unwrap().video_tracks.iter().any(|t| t.name == "Future cutaways"));
}

#[test]
fn picture_keeps_a_locked_empty_default_lane() {
    let mut s = fixture();
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    let seq = s.state.active_sequence.unwrap();
    s.edit("Lock empty lane", |project, _| {
        project.sequence_mut(seq).unwrap().video_tracks[1].locked = true;
        Ok(())
    })
    .unwrap();
    s.execute("podcast.episode.applyPanelPicture", json!({"layers":[{"srcTrack":0,"spec":{},"on":[[0,6]]}]})).unwrap();
    assert!(s.active_sequence().unwrap().video_tracks.iter().any(|t| t.name == "Video 2" && t.locked));
}

#[test]
fn picture_bundle_publishes_one_history_with_all_receipts_and_preserves_other_lanes() {
    let mut s = fixture();
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    s.execute("podcast.episode.placePanelMedia", json!({"group":"captions","overlays":[overlay("caption")]})).unwrap();
    s.execute("podcast.episode.savePanelState", json!({"overrides":{"custom":{"keep":"native"}}})).unwrap();
    let seq = s.state.active_sequence.unwrap();
    s.edit("Seed unrelated video lane", |project, _| {
        let mut clip = project.sequence(seq).unwrap().video_tracks[0].items[0].clone();
        clip.id = ClipId(project.alloc_id());
        clip.link = None;
        clip.group = None;
        let mut lane = Track::new(TrackId(project.alloc_id()), TrackKind::Video, "Unrelated camera".into());
        lane.items.push(clip);
        project.sequence_mut(seq).unwrap().video_tracks.push(lane);
        Ok(())
    })
    .unwrap();
    let before = s.project.clone();
    let history = s.history.undo.len();
    let mut payload = bundle(&s);
    payload["layers"][0]["background"] = json!("/render/hold.png");
    let result = s.execute("podcast.episode.applyPanelPicture", payload.clone()).unwrap();
    assert_eq!(result["ok"], true);
    assert_eq!(s.history.undo.len(), history + 1);
    let after = s.project.clone();
    let record = &after.podcast_episodes[&s.state.active_sequence.unwrap()];
    let receipts: Value = serde_json::from_str(&record.documents["native-panel-media.json"]).unwrap();
    for group in ["sidebar", "frame", "chapter", "captions"] {
        assert_eq!(receipts[group].as_array().unwrap().len(), 1, "{group}");
    }
    assert!(record.applied_decisions.iter().any(|id| id == "punch"));
    let overrides: Value = serde_json::from_str(&record.documents["premiere-overrides.json"]).unwrap();
    assert_eq!(overrides["activeComp"], "layout");
    assert_eq!(overrides["custom"]["keep"], "native");
    let q = after.sequence(s.state.active_sequence.unwrap()).unwrap();
    assert_eq!(
        q.video_tracks.iter().find(|t| t.name == "Unrelated camera").unwrap(),
        before.sequence(s.state.active_sequence.unwrap()).unwrap().video_tracks.last().unwrap()
    );
    let picture: Value = serde_json::from_str(&record.documents["native-panel-picture.json"]).unwrap();
    let backdrop = q.video_tracks.iter().find(|t| picture["tracks"].as_array().unwrap().iter().any(|id| id == t.id.0) && t.name == "Picture backdrop").unwrap();
    assert_eq!(backdrop.items.len(), 1, "punches must not split the Picture backdrop");
    assert!(picture["recipe"].get("bundle").is_none(), "rendered assets are not duplicated in the camera recipe");
    assert_eq!(*after, assembly_format::decode(&assembly_format::encode(&after, true).unwrap()).unwrap().project);
    s.undo().unwrap();
    assert_eq!(s.project, before);
    s.redo().unwrap();
    assert_eq!(s.project, after);
    let history = s.history.undo.len();
    let mut again = bundle(&s);
    again["layers"][0]["background"] = json!("/render/hold.png");
    s.execute("podcast.episode.applyPanelPicture", again).unwrap();
    assert_eq!(s.history.undo.len(), history + 1, "an approved punch can be reapplied to rebuilt cameras");
    assert_eq!(
        s.project.podcast_episodes[&s.state.active_sequence.unwrap()].applied_decisions,
        after.podcast_episodes[&s.state.active_sequence.unwrap()].applied_decisions
    );
}

#[test]
fn picture_bundle_rejects_stale_and_missing_assets_without_history() {
    let mut s = fixture();
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    let seq = s.state.active_sequence.unwrap();
    let before = s.project.clone();
    let history = s.history.undo.len();
    let mut cases = Vec::new();
    let mut stale = bundle(&s);
    stale["bundle"]["expectedRevision"] = json!(s.revision - 1);
    cases.push(stale);
    let mut wrong_sequence = bundle(&s);
    wrong_sequence["bundle"]["expectedSequence"] = json!(seq.0 + 1);
    cases.push(wrong_sequence);
    let mut missing = bundle(&s);
    missing["bundle"]["frame"][0]["assetPath"] = json!("/render/missing.png");
    cases.push(missing);
    let mut malformed = bundle(&s);
    malformed["bundle"]["chapters"] = json!(null);
    cases.push(malformed);
    let mut duplicate = bundle(&s);
    let first = duplicate["bundle"]["punches"][0].clone();
    duplicate["bundle"]["punches"].as_array_mut().unwrap().push(first);
    cases.push(duplicate);
    for case in cases {
        assert!(s.execute("podcast.episode.applyPanelPicture", case).is_err());
        assert_eq!(s.project, before);
        assert_eq!(s.history.undo.len(), history);
    }
    assert!(!s.project.podcast_episodes[&ItemId(seq.0)].documents.contains_key("native-panel-picture.json"));
}

#[test]
fn repeat_picture_preserves_a_caption_placed_in_a_generated_track_gap() {
    let mut s = fixture();
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    let mut first = bundle(&s);
    first["layers"][0]["on"] = json!([[2, 4]]);
    first["layers"][0]["background"] = json!("/render/hold.png");
    first["bundle"]["punches"] = json!([]);
    s.execute("podcast.episode.applyPanelPicture", first).unwrap();
    s.execute(
        "podcast.episode.placePanelMedia",
        json!({"group":"captions","mode":"upsert","overlays":[{"id":"gap-caption","label":"Gap","start":0,"end":1,"assetPath":"/render/hold.png"}]}),
    )
    .unwrap();
    let seq = s.state.active_sequence.unwrap();
    let receipts: Value = serde_json::from_str(&s.project.podcast_episodes[&seq].documents["native-panel-media.json"]).unwrap();
    let id = ClipId(receipts["captions"][0]["clip"].as_u64().unwrap());
    let picture: Value = serde_json::from_str(&s.project.podcast_episodes[&seq].documents["native-panel-picture.json"]).unwrap();
    let track = s.active_sequence().unwrap().video_tracks.iter().find(|t| t.name == "Picture backdrop").unwrap().id;
    assert!(picture["tracks"].as_array().unwrap().iter().any(|value| value == track.0));
    s.edit("Place caption in Picture track gap", |project, _| {
        let q = project.sequence_mut(seq).unwrap();
        let source = q.video_tracks.iter().position(|t| t.items.iter().any(|clip| clip.id == id)).unwrap();
        let index = q.video_tracks[source].items.iter().position(|clip| clip.id == id).unwrap();
        let clip = q.video_tracks[source].items.remove(index);
        let destination = q.video_tracks.iter().position(|t| t.id == track).unwrap();
        q.video_tracks[destination].items.push(clip);
        q.video_tracks[destination].sort();
        Ok(())
    })
    .unwrap();
    let before = s.project.clone();
    let history = s.history.undo.len();
    let mut again = bundle(&s);
    again["layers"][0]["on"] = json!([[2, 4]]);
    again["layers"][0]["background"] = json!("/render/hold.png");
    again["bundle"]["punches"] = json!([]);
    s.execute("podcast.episode.applyPanelPicture", again).unwrap();
    assert_eq!(s.history.undo.len(), history + 1);
    assert_eq!(s.active_sequence().unwrap().find_item(id).unwrap().0, track);
    let after = s.project.clone();
    s.undo().unwrap();
    assert_eq!(s.project, before);
    s.redo().unwrap();
    assert_eq!(s.project, after);

    let current: Value = serde_json::from_str(&s.project.podcast_episodes[&seq].documents["native-panel-picture.json"]).unwrap();
    let owned_track = TrackId(current["cameraTracks"][0].as_u64().unwrap());
    s.edit("Seed unregistered Picture occupant", |project, _| {
        let mut clip = project.sequence(seq).unwrap().video_tracks.iter().find(|t| t.id == owned_track).unwrap().items[0].clone();
        clip.id = ClipId(project.alloc_id());
        clip.start = Tick::ZERO;
        clip.duration = Tick::from_seconds_f64(1.0);
        let track = project.sequence_mut(seq).unwrap().video_tracks.iter_mut().find(|t| t.id == owned_track).unwrap();
        track.items.push(clip);
        track.sort();
        Ok(())
    })
    .unwrap();
    let with_unknown = s.project.clone();
    let history = s.history.undo.len();
    let mut retry = bundle(&s);
    retry["layers"][0]["on"] = json!([[2, 4]]);
    retry["layers"][0]["background"] = json!("/render/hold.png");
    retry["bundle"]["punches"] = json!([]);
    let error = s.execute("podcast.episode.applyPanelPicture", retry).unwrap_err().to_string();
    assert!(error.contains("unregistered clips"), "{error}");
    assert_eq!(s.project, with_unknown);
    assert_eq!(s.history.undo.len(), history);
}

#[test]
fn older_picture_receipt_refuses_unsafe_reapply_without_history() {
    let mut s = fixture();
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    s.execute("podcast.episode.applyPanelPicture", json!({"layers":[{"srcTrack":0,"spec":{},"on":[[0,6]]}]})).unwrap();
    let seq = s.state.active_sequence.unwrap();
    s.edit("Simulate older Picture receipt", |project, _| {
        let record = project.podcast_episodes.get_mut(&seq).unwrap();
        let mut receipt: Value = serde_json::from_str(&record.documents["native-panel-picture.json"]).unwrap();
        receipt.as_object_mut().unwrap().remove("clipIds");
        record.documents.insert("native-panel-picture.json".into(), receipt.to_string().into());
        Ok(())
    })
    .unwrap();
    let before = s.project.clone();
    let history = s.history.undo.len();
    assert!(s.execute("podcast.episode.applyPanelPicture", json!({"layers":[{"srcTrack":0,"spec":{},"on":[[0,6]]}]})).is_err());
    assert_eq!(s.project, before);
    assert_eq!(s.history.undo.len(), history);
}

#[test]
fn picture_after_structure_insert_keeps_the_insert_and_source_camera_separate() {
    let mut s = fixture();
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    let source = s.state.active_sequence.unwrap();
    s.execute("podcast.episode.applyStructure", json!({"trims":[{"start":0,"end":1}],"inserts":[{"at":1,"path":"/render/hold.png","durationSeconds":1}]}))
        .unwrap();
    let edited = s.state.active_sequence.unwrap();
    assert_ne!(edited, source);
    s.execute(
        "podcast.episode.placePanelMedia",
        json!({"group":"gfx","overlays":[
            {"id":"topic-graphic","start":2,"end":3,"assetPath":"/render/hold.png"}
        ]}),
    )
    .unwrap();
    let before = s.project.clone();
    let before_camera = s.active_sequence().unwrap().video_tracks[0].clone();
    assert_eq!(before_camera.items.len(), 2);
    assert_eq!(
        s.execute("podcast.episode.panelInspect", json!({})).unwrap()["sourceSpans"],
        json!([{"sourceStart":1.0,"sourceEnd":6.0,"start":1.0,"end":6.0}])
    );

    let mut payload = bundle(&s);
    payload["layers"] = json!([{"srcFile":"video.camera","srcTrack":0,"spec":{},"on":[[1,6]]}]);
    payload["bundle"]["sidebar"] = json!([{"id":"sidebar-hold","start":1,"end":6,"assetPath":"/render/hold.png"}]);
    payload["bundle"]["frame"] = json!([]);
    payload["bundle"]["chapters"] = json!([]);
    payload["bundle"]["punches"] = json!([]);
    s.execute("podcast.episode.applyPanelPicture", payload).unwrap();

    let q = s.active_sequence().unwrap();
    assert_eq!(q.video_tracks[0].items[0], before_camera.items[0], "Structure's insert must stay enabled on its source track");
    assert!(q.video_tracks[0].enabled, "the insert must remain visible before the Picture shot");
    assert!(!q.video_tracks[0].items[1].enabled, "only the named camera is hidden beneath Picture");
    let picture = q.video_tracks.iter().find(|t| t.name == "Camera — edited").unwrap();
    assert_eq!(picture.items.len(), 1, "the inserted slate must not be copied as a camera shot");
    assert_eq!(picture.items[0].start, Tick::from_seconds_f64(1.0));
    assert_eq!(picture.items[0].duration, Tick::from_seconds_f64(5.0));
    let record = &s.project.podcast_episodes[&edited];
    let media: Value = serde_json::from_str(&record.documents["native-panel-media.json"]).unwrap();
    assert_eq!(media["sidebar"][0]["start"], 1.0);
    assert_eq!(media["sidebar"][0]["end"], 6.0);
    assert_eq!(media["gfx"][0]["start"], 2.0);
    assert_eq!(media["gfx"][0]["end"], 3.0);
    assert!(
        q.video_tracks.iter().position(|t| t.items.iter().any(|c| c.id.0 == media["gfx"][0]["clip"].as_u64().unwrap())).unwrap()
            > q.video_tracks.iter().position(|t| t.id == picture.id).unwrap()
    );
    let after = s.project.clone();
    s.undo().unwrap();
    assert_eq!(s.project, before);
    s.redo().unwrap();
    assert_eq!(s.project, after);
}

#[test]
fn named_picture_camera_never_copies_an_inserted_slate() {
    let mut s = fixture();
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    s.execute("podcast.episode.applyStructure", json!({"trims":[{"start":0,"end":1}],"inserts":[{"at":1,"path":"/render/hold.png","durationSeconds":1}]}))
        .unwrap();
    s.execute(
        "podcast.episode.applyPanelPicture",
        json!({"layers":[
            {"srcFile":"video.camera","srcTrack":0,"spec":{},"on":[[0,6]]}
        ]}),
    )
    .unwrap();
    let q = s.active_sequence().unwrap();
    assert!(q.video_tracks[0].enabled, "the Structure slate remains visible");
    assert!(q.video_tracks[0].items[0].enabled);
    assert!(!q.video_tracks[0].items[1].enabled);
    let picture = q.video_tracks.iter().find(|t| t.name == "Camera — edited").unwrap();
    assert_eq!(picture.items.len(), 1, "a Structure slate is not camera footage");
    assert_eq!(picture.items[0].start, Tick::from_seconds_f64(1.0));
    assert_eq!(picture.items[0].duration, Tick::from_seconds_f64(5.0));
}

#[test]
fn picture_bundle_applies_one_punch_decision_to_repeated_occurrences() {
    let mut s = fixture();
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    let before = s.project.clone();
    let mut payload = bundle(&s);
    payload["bundle"]["sidebar"] = json!([]);
    payload["bundle"]["frame"] = json!([]);
    payload["bundle"]["chapters"] = json!([]);
    payload["bundle"]["punches"] = json!([
        {"id":"punch","start":1,"end":2,"scale":125},
        {"id":"punch","start":4,"end":5,"scale":125}
    ]);
    s.execute("podcast.episode.applyPanelPicture", payload).unwrap();

    let seq = s.state.active_sequence.unwrap();
    let record = &s.project.podcast_episodes[&seq];
    assert_eq!(record.applied_decisions.iter().filter(|id| id.as_str() == "punch").count(), 1);
    let receipt: Value = serde_json::from_str(&record.documents["native-panel-picture.json"]).unwrap();
    let track = s.active_sequence().unwrap().video_tracks.iter().find(|t| t.id.0 == receipt["cameraTracks"][0].as_u64().unwrap()).unwrap();
    for seconds in [1.0, 4.0] {
        let clip = track.items.iter().find(|c| c.start == Tick::from_seconds_f64(seconds)).unwrap();
        let scale = clip.effect("motion").and_then(|effect| effect.param("scale")).and_then(|param| param.value.as_f64());
        assert_eq!(scale, Some(125.0));
    }
    let after = s.project.clone();
    s.undo().unwrap();
    assert_eq!(s.project, before);
    s.redo().unwrap();
    assert_eq!(s.project, after);
}

#[test]
fn picture_punch_pieces_touching_after_cut_rounding_share_a_frame_boundary() {
    let mut s = fixture();
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    let before = s.project.clone();
    let mut payload = bundle(&s);
    payload["bundle"]["punches"] = json!([
        {"id":"punch","start":1,"end":2.000000000000001,"scale":125},
        {"id":"punch","start":2,"end":3,"scale":125}
    ]);
    s.execute("podcast.episode.applyPanelPicture", payload).unwrap();
    let seq = s.state.active_sequence.unwrap();
    let record = &s.project.podcast_episodes[&seq];
    let receipt: Value = serde_json::from_str(&record.documents["native-panel-picture.json"]).unwrap();
    let track = s.active_sequence().unwrap().video_tracks.iter().find(|t| t.id.0 == receipt["cameraTracks"][0].as_u64().unwrap()).unwrap();
    for seconds in [1.0, 2.0] {
        let clip = track.items.iter().find(|c| c.start == Tick::from_seconds_f64(seconds)).unwrap();
        assert_eq!(clip.effect("motion").unwrap().param("scale").unwrap().value.as_f64(), Some(125.0));
    }
    s.undo().unwrap();
    assert_eq!(s.project, before);
}
