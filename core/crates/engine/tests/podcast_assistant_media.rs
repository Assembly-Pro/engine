use std::sync::Arc;

use assembly_engine::Session;
use assembly_media::{AudioStreamInfo, MediaKind};
use assembly_project::{ItemId, MediaRef, Project};
use assembly_time::{FrameRate, TICKS_PER_SECOND, Tick};
use serde_json::{Value, json};

fn session() -> Session {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":640,"height":360,"fps":30,"video":2,"audio":2})).unwrap();
    s
}

fn source(s: &mut Session, kind: MediaKind) -> ItemId {
    let added = s.execute("file.newBarsAndTone", json!({"seconds":10})).unwrap();
    let id = ItemId(added["item"].as_u64().unwrap());
    let media = Arc::make_mut(&mut s.project).item_mut(id).unwrap().as_media_mut().unwrap();
    media.info.kind = kind;
    media.info.duration = Tick(TICKS_PER_SECOND * 10);
    if kind == MediaKind::AudioOnly {
        media.info.video = None;
    }
    media.info.audio =
        if kind == MediaKind::Still { None } else { Some(AudioStreamInfo { sample_rate: 48000, channels: 2, codec: "pcm".into(), bits_per_sample: Some(24) }) };
    id
}

fn snapshot(s: &Session) -> (Arc<Project>, Value, u64, usize, usize) {
    (s.project.clone(), serde_json::to_value(&s.state).unwrap(), s.revision, s.history.undo.len(), s.history.redo.len())
}

fn request(s: &mut Session, commands: Value) -> Value {
    let context = s.execute("podcast.assistant.context", json!({})).unwrap();
    json!({"revision":context["revision"],"sequence":context["sequence"],"state":context["state"],"commands":commands})
}

fn inspect(s: &mut Session, item: ItemId) -> Value {
    s.execute("podcast.assistant.inspect", json!({"scope":"media","item":item.0})).unwrap()["entries"][0].clone()
}

#[test]
fn media_inspection_exposes_stored_metadata_without_claiming_readability() {
    let mut s = session();
    let id = source(&mut s, MediaKind::Movie);
    let media = Arc::make_mut(&mut s.project).item_mut(id).unwrap().as_media_mut().unwrap();
    media.media = MediaRef::File { path: "/not-probed/録音.mov".into() };
    media.proxy = Some(MediaRef::File { path: "/not-probed/proxy.mov".into() });
    media.info.container = "mov".into();
    media.info.start_timecode = Some(900);
    media.info.file_size = Some(12345);
    media.mark_in = Some(Tick(TICKS_PER_SECOND));
    media.mark_out = Some(Tick(TICKS_PER_SECOND * 3));
    media.interpret.frame_rate = Some(FrameRate::FPS_25);
    media.interpret.ignore_alpha = true;
    let expected_video = serde_json::to_value(&media.info.video).unwrap();
    let expected_interpretation = serde_json::to_value(&media.interpret).unwrap();
    let before = snapshot(&s);
    let row = inspect(&mut s, id);
    assert_eq!(row["item"], id.0);
    assert_eq!(row["kind"], "Movie");
    assert_eq!(row["source"]["File"]["path"], "/not-probed/録音.mov");
    assert_eq!(row["video"], expected_video);
    assert_eq!(row["audio"]["sample_rate"], 48000);
    assert_eq!(row["audio"]["channels"], 2);
    assert_eq!(row["audio"]["bits_per_sample"], 24);
    assert_eq!(row["durationTicks"], TICKS_PER_SECOND * 10);
    assert_eq!(row["container"], "mov");
    assert_eq!(row["startTimecodeFrames"], 900);
    assert_eq!(row["fileSizeBytes"], 12345);
    assert_eq!(row["sourceMarks"], json!({"inTicks":TICKS_PER_SECOND,"outTicks":TICKS_PER_SECOND*3,"outInclusive":true}));
    assert_eq!(row["interpretation"], expected_interpretation);
    assert_eq!(row["effectiveFrameRate"], json!(FrameRate::FPS_25));
    assert_eq!(row["units"]["ticksPerSecond"], TICKS_PER_SECOND);
    assert_eq!(row["offline"], false);
    assert_eq!(row["proxy"]["File"]["path"], "/not-probed/proxy.mov");
    assert_eq!(row["readability"], "unknown");
    assert_eq!(snapshot(&s), before);

    Arc::make_mut(&mut s.project).item_mut(id).unwrap().as_media_mut().unwrap().offline = true;
    let before = snapshot(&s);
    let offline = inspect(&mut s, id);
    assert_eq!(offline["offline"], true);
    assert_eq!(offline["readability"], "unknown");
    assert_eq!(snapshot(&s), before);
}

#[test]
fn media_pages_include_only_sources_and_preserve_optional_streams() {
    let mut s = session();
    let audio = source(&mut s, MediaKind::AudioOnly);
    let still = source(&mut s, MediaKind::Still);
    let movie = source(&mut s, MediaKind::Movie);
    let before = snapshot(&s);
    let mut ids = Vec::new();
    for offset in 0..3 {
        let page = s.execute("podcast.assistant.inspect", json!({"scope":"media","offset":offset,"limit":1})).unwrap();
        assert_eq!(page["total"], 3);
        assert_eq!(page["entries"].as_array().unwrap().len(), 1);
        ids.push(page["entries"][0]["item"].as_u64().unwrap());
        assert_eq!(page["nextOffset"], if offset < 2 { json!(offset + 1) } else { Value::Null });
    }
    assert_eq!(ids, vec![audio.0, still.0, movie.0]);
    let audio_row = inspect(&mut s, audio);
    assert!(audio_row["video"].is_null());
    assert_eq!(audio_row["audio"]["channels"], 2);
    let still_row = inspect(&mut s, still);
    assert!(still_row["audio"].is_null());
    assert!(still_row["video"].is_object());
    assert!(still_row["sourceMarks"]["inTicks"].is_null());
    assert!(still_row["sourceMarks"]["outTicks"].is_null());
    assert!(still_row["proxy"].is_null());
    assert_eq!(still_row["readability"], "unknown");
    let empty = s.execute("podcast.assistant.inspect", json!({"scope":"media","offset":u32::MAX})).unwrap();
    assert_eq!(empty["entries"], json!([]));
    assert!(empty["nextOffset"].is_null());
    assert_eq!(snapshot(&s), before);
}

#[test]
fn explicit_bad_media_targets_and_invalid_paging_fail_without_changes() {
    let mut s = session();
    let sequence = s.state.active_sequence.unwrap().0;
    let before = snapshot(&s);
    for params in [
        json!({"scope":"media","item":u64::MAX}),
        json!({"scope":"media","item":sequence}),
        json!({"scope":"media","item":-1}),
        json!({"scope":"media","item":"1"}),
        json!({"scope":"media","limit":0}),
        json!({"scope":"media","limit":101}),
        json!({"scope":"media","offset":-1}),
        json!({"scope":"media","offset":u64::MAX}),
        json!({"scope":"media","probe":true}),
    ] {
        assert!(s.execute("podcast.assistant.inspect", params.clone()).is_err(), "accepted {params}");
        assert_eq!(snapshot(&s), before);
    }
    let empty = s.execute("podcast.assistant.inspect", json!({"scope":"media"})).unwrap();
    assert_eq!(empty["total"], 0);
    assert_eq!(empty["entries"], json!([]));
    assert_eq!(snapshot(&s), before);
}

#[test]
fn inspected_source_range_places_linked_media_with_one_undo() {
    let mut s = session();
    let id = source(&mut s, MediaKind::Movie);
    s.execute("project.setMarks", json!({"item":id.0,"in":TICKS_PER_SECOND,"out":TICKS_PER_SECOND*2})).unwrap();
    let before = snapshot(&s);
    let row = inspect(&mut s, id);
    let rate: FrameRate = serde_json::from_value(row["effectiveFrameRate"].clone()).unwrap();
    let source_in = row["sourceMarks"]["inTicks"].as_i64().unwrap();
    let duration = row["sourceMarks"]["outTicks"].as_i64().unwrap() + rate.frame_duration().0 - source_in;
    let plan = request(
        &mut s,
        json!([{"id":"timeline.place","params":{
            "item":row["item"],"track":"V2","audioTrack":"A2","time":TICKS_PER_SECOND*4,
            "sourceIn":source_in,"duration":duration,"insert":false
        }}]),
    );
    assembly_engine::podcast_assistant::preview_batch(&mut s, &plan).unwrap();
    assert_eq!(snapshot(&s), before);
    assembly_engine::podcast_assistant::apply_batch(&mut s, &plan).unwrap();
    assert_eq!(s.history.undo.len(), before.3 + 1);
    let q = s.active_sequence().unwrap();
    assert!(q.video_tracks[0].items.is_empty());
    assert!(q.audio_tracks[0].items.is_empty());
    assert_eq!(q.video_tracks[1].items.len(), 1);
    assert_eq!(q.audio_tracks[1].items.len(), 1);
    let video = &q.video_tracks[1].items[0];
    let audio = &q.audio_tracks[1].items[0];
    for clip in [video, audio] {
        assert_eq!(clip.item, id);
        assert_eq!(clip.start.0, TICKS_PER_SECOND * 4);
        assert_eq!(clip.source_in.0, source_in);
        assert_eq!(clip.duration.0, duration);
    }
    assert!(video.link.is_some());
    assert_eq!(video.link, audio.link);
    s.undo().unwrap();
    assert_eq!(s.project, before.0);
}

#[test]
fn placement_batches_reject_stale_and_failed_plans_atomically() {
    let mut s = session();
    let id = source(&mut s, MediaKind::Movie);
    let placement = json!({"id":"timeline.place","params":{"item":id.0,"track":"V1","audioTrack":"A1","time":0,"duration":TICKS_PER_SECOND}});
    let stale = request(&mut s, json!([placement.clone()]));
    s.execute("sequence.addTracks", json!({"video":1})).unwrap();
    let before = snapshot(&s);
    assert!(assembly_engine::podcast_assistant::preview_batch(&mut s, &stale).is_err());
    assert!(assembly_engine::podcast_assistant::apply_batch(&mut s, &stale).is_err());
    assert_eq!(snapshot(&s), before);

    let failed = request(
        &mut s,
        json!([
            placement,
            {"id":"timeline.place","params":{"item":u64::MAX,"track":"V1","time":0}}
        ]),
    );
    assert!(assembly_engine::podcast_assistant::preview_batch(&mut s, &failed).is_err());
    assert!(assembly_engine::podcast_assistant::apply_batch(&mut s, &failed).is_err());
    assert_eq!(snapshot(&s), before);
}

#[test]
fn media_inspection_does_not_authorize_file_or_media_mutations() {
    let mut s = session();
    for id in ["file.import", "media.relink", "media.createProxies"] {
        let page = s.execute("podcast.assistant.catalog", json!({"query":id})).unwrap();
        let entry = page["entries"].as_array().unwrap().iter().find(|row| row["id"] == id).unwrap();
        assert_eq!(entry["proposalAllowed"], false);
        let denied = request(&mut s, json!([{"id":id,"params":{}}]));
        let before = snapshot(&s);
        assert!(assembly_engine::podcast_assistant::preview_batch(&mut s, &denied).is_err());
        assert!(assembly_engine::podcast_assistant::apply_batch(&mut s, &denied).is_err());
        assert_eq!(snapshot(&s), before);
    }
}
