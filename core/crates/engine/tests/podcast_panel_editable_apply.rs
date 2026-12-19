use assembly_engine::{Session, podcast_graphics};
use assembly_project::{ClipId, ItemId, PodcastEpisode};
use assembly_time::Tick;
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};

fn fixture() -> Session {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":640,"height":360,"fps":30,"video":2})).unwrap();
    let seq = s.state.active_sequence.unwrap();
    s.edit("Attach disposable episode", |project, _| {
        project.podcast_episodes.insert(
            seq,
            PodcastEpisode {
                package_path: "/synthetic".into(),
                media_path: String::new(),
                documents: BTreeMap::new(),
                warnings: vec![],
                cut_review: BTreeMap::new(),
                source_sequence: None,
                applied_cuts: vec![],
                sources: vec![],
                applied_decisions: vec![],
            },
        );
        Ok(())
    })
    .unwrap();
    s
}
fn scene() -> Value {
    json!({"version":1,"width":640,"height":360,"fps":30,"duration":8,
        "source":{"overlay":{"id":"diagram"}},"layers":[
        {"key":"title","name":"Title","kind":"text","text":"Generated title","font":"Inter","size":30,"position":[100,100],"fill":[1,1,1,1]},
        {"key":"box","name":"Box","kind":"rect","rect":[100,40],"position":[150,120],"fill":[1,0,0,1],"keys":[
            {"path":"transform/opacity","time":0,"value":0,"hold":true},
            {"path":"transform/opacity","time":4,"value":100,"hold":true}]}]})
}
fn payload() -> Value {
    json!({"group":"gfx","hostSegments":[],"overlays":[
        {"id":"diagram-window-1","sourceId":"diagram","start":1,"end":3,"sourceIn":1,"scene":scene()},
        {"id":"diagram-window-2","sourceId":"diagram","start":3,"end":5,"sourceIn":4,"scene":scene()}]})
}
fn receipts(s: &Session) -> Value {
    serde_json::from_str(&s.project.podcast_episodes[&s.state.active_sequence.unwrap()].documents["native-panel-media.json"]).unwrap()
}
#[test]
fn cut_windows_keep_full_composition_clock_and_reject_out_of_bounds_atomically() {
    let mut s = fixture();
    let p = payload();
    s.execute("podcast.episode.placePanelMedia", p.clone()).unwrap();
    let r = receipts(&s);
    assert_eq!(r["gfx"][0]["item"], r["gfx"][1]["item"], "all cut windows share the editable source");
    let source = s.source(ItemId(r["gfx"][0]["item"].as_u64().unwrap())).unwrap();
    let frame = |seconds| source.video_frame(assembly_media::FrameRequest::full(Tick::from_seconds_f64(seconds))).unwrap().to_rgba8();
    assert_ne!(frame(1.0), frame(4.0), "the later cut window samples the later animated reveal");
    for (index, offset) in [(0, 1.0), (1, 4.0)] {
        let clip = s.active_sequence().unwrap().find_item(ClipId(r["gfx"][index]["clip"].as_u64().unwrap())).unwrap().1;
        assert_eq!(clip.source_in, Tick::from_seconds_f64(offset));
        assert_eq!(clip.duration, Tick::from_seconds_f64(2.0));
        let item = ItemId(r["gfx"][index]["item"].as_u64().unwrap());
        assert_eq!(podcast_graphics::describe(&s, item).unwrap()["generation"]["recipe"]["duration"], 8);
    }
    let before = s.project.clone();
    let n = s.history.undo.len();
    let mut invalid = p;
    invalid["overlays"][1]["sourceIn"] = json!(7);
    assert!(s.execute("podcast.episode.placePanelMedia", invalid).unwrap_err().to_string().contains("composition duration"));
    assert_eq!(s.project, before);
    assert_eq!(s.history.undo.len(), n);
}
#[test]
fn native_reapply_preserves_clip_settings_split_lineage_manual_text_keys_and_history() {
    let mut s = fixture();
    let p = payload();
    s.execute("podcast.episode.placePanelMedia", p.clone()).unwrap();
    let r = receipts(&s);
    let item = ItemId(r["gfx"][0]["item"].as_u64().unwrap());
    let clip = ClipId(r["gfx"][0]["clip"].as_u64().unwrap());
    let info = podcast_graphics::describe(&s, item).unwrap();
    let title = info["generation"]["layers"]["title"].as_u64().unwrap();
    s.execute(
        "podcast.graphic.command",
        json!({"item":item.0,"commands":[
        {"id":"layer.setText","params":{"layer":title,"text":"My manual title"}},
        {"id":"prop.addKey","params":{"layer":title,"path":"transform/position","time":2,"value":[230,180,0]}}]}),
    )
    .unwrap();
    s.execute("timeline.razor", json!({"clip":clip.0,"time":Tick::from_seconds_f64(2.0).0})).unwrap();
    s.edit("Manual clip appearance and placement", |project, _| {
        let seq = safe_seq(project);
        let q = project.sequence_mut(seq).unwrap();
        let c = q.find_item_mut(clip).unwrap().1;
        c.name = "Manual name".into();
        c.start += Tick::from_seconds_f64(0.1);
        c.duration -= Tick::from_seconds_f64(0.1);
        c.scale_to_frame = false;
        Ok(())
    })
    .unwrap();
    let before = s.project.clone();
    let clips = s.active_sequence().unwrap().video_tracks.clone();
    let manual_info = podcast_graphics::describe(&s, item).unwrap();
    let manual_layer = manual_info["layers"].as_array().unwrap().iter().find(|l| l["id"] == title).unwrap().clone();
    let n = s.history.undo.len();
    let revision = s.revision;
    let same = s.execute("podcast.episode.placePanelMedia", p.clone()).unwrap();
    assert_eq!(same["survivors"], json!(["diagram-window-1", "diagram-window-2"]));
    assert_eq!(s.project, before);
    assert_eq!(s.history.undo.len(), n);
    assert_eq!(s.revision, revision);
    let mut changed = p.clone();
    for entry in changed["overlays"].as_array_mut().unwrap() {
        entry["scene"]["layers"][0]["text"] = json!("New generated title");
        entry["scene"]["layers"][1]["fill"] = json!([0, 1, 0, 1]);
    }
    s.execute("podcast.episode.placePanelMedia", changed.clone()).unwrap();
    assert_eq!(s.history.undo.len(), n + 1);
    assert_eq!(s.active_sequence().unwrap().video_tracks, clips);
    assert_eq!(receipts(&s)["gfx"][0]["children"], split_children(&before, &s));
    let after = s.project.clone();
    let info = podcast_graphics::describe(&s, item).unwrap();
    let layer = info["layers"].as_array().unwrap().iter().find(|l| l["id"] == title).unwrap();
    assert_eq!(layer["text"], "My manual title");
    assert_eq!(layer["id"], title);
    assert_eq!(*layer, manual_layer, "text, properties and manual keyframes survive regeneration");
    s.undo().unwrap();
    assert_eq!(s.project, before);
    s.redo().unwrap();
    assert_eq!(s.project, after);
    let mut reopen = fixture();
    reopen.project = Arc::new(assembly_format::decode(&assembly_format::encode(&after, true).unwrap()).unwrap().project);
    reopen.state.active_sequence = s.state.active_sequence;
    assert_eq!(podcast_graphics::describe(&reopen, item).unwrap(), info);
    let n = reopen.history.undo.len();
    reopen.execute("podcast.episode.placePanelMedia", changed).unwrap();
    assert_eq!(reopen.project, after);
    assert_eq!(reopen.history.undo.len(), n);
    let mut invalid = p;
    invalid["overlays"][0]["start"] = json!(0);
    assert!(s.execute("podcast.episode.placePanelMedia", invalid).unwrap_err().to_string().contains("timing or source identity changed"));
    assert_eq!(s.project, after);
    assert!(s.execute("podcast.episode.placePanelMedia", json!({"group":"gfx","overlays":[]})).is_err());
    assert_eq!(s.project, after);
}
fn safe_seq(project: &assembly_project::Project) -> ItemId {
    *project.podcast_episodes.keys().next().unwrap()
}
fn split_children(before: &assembly_project::Project, s: &Session) -> Value {
    let seq = s.state.active_sequence.unwrap();
    let r: Value = serde_json::from_str(&before.podcast_episodes[&seq].documents["native-panel-media.json"]).unwrap();
    r["gfx"][0]["children"].clone()
}

#[test]
fn selected_source_upsert_clear_ids_keeps_matching_native_fragments_and_other_sources() {
    let mut s = fixture();
    let mut p = payload();
    let mut other = p["overlays"][0].clone();
    other["id"] = json!("unselected");
    other["sourceId"] = json!("other");
    other["start"] = json!(6);
    other["end"] = json!(8);
    p["overlays"].as_array_mut().unwrap().push(other);
    s.execute("podcast.episode.placePanelMedia", p.clone()).unwrap();
    let before = s.project.clone();
    let old = receipts(&s);
    let n = s.history.undo.len();
    let mut selected = payload();
    selected["mode"] = json!("upsert");
    selected["clearIds"] = json!(["diagram-window-1", "diagram-window-2"]);
    s.execute("podcast.episode.placePanelMedia", selected.clone()).unwrap();
    assert_eq!(s.project, before);
    assert_eq!(s.history.undo.len(), n);
    for entry in selected["overlays"].as_array_mut().unwrap() {
        entry["scene"]["layers"][1]["fill"] = json!([0, 0, 1, 1]);
    }
    s.execute("podcast.episode.placePanelMedia", selected).unwrap();
    let now = receipts(&s);
    assert_eq!(now["gfx"][2], old["gfx"][2]);
    let other = ItemId(old["gfx"][2]["item"].as_u64().unwrap());
    assert_eq!(s.project.podcast_graphics[&other], before.podcast_graphics[&other]);
    assert_eq!(s.active_sequence().unwrap().video_tracks, before.sequence(s.state.active_sequence.unwrap()).unwrap().video_tracks);
}

#[test]
fn unchanged_host_framing_request_preserves_later_manual_camera_adjustment() {
    use assembly_media::{Generator, MediaSource, generators::GeneratorSource};
    use assembly_project::{ItemKind, Label, MediaClip, MediaRef, PodcastSource, TrackKind};
    use assembly_time::{FrameRate, TimeRange};
    let mut s = fixture();
    let seq = s.state.active_sequence.unwrap();
    let camera = s
        .edit("Synthetic camera", |project, _| {
            let duration = Tick::from_seconds_f64(12.0);
            let info = GeneratorSource::new(Generator::BarsAndTone, 640, 360, FrameRate::FPS_30, duration).info().clone();
            let item = project.add_item(
                "Camera",
                Label::Rose,
                ItemKind::Media(MediaClip {
                    media: MediaRef::Generator(Generator::BarsAndTone),
                    info,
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
            let clip = project.make_track_item(item, TrackKind::Video, Tick::ZERO, TimeRange::new(Tick::ZERO, duration), FrameRate::FPS_30).unwrap();
            let id = clip.id;
            let q = project.sequence_mut(seq).unwrap();
            let track = q.video_tracks[0].id;
            q.video_tracks[0].items.push(clip);
            project.podcast_episodes.get_mut(&seq).unwrap().sources.push(PodcastSource {
                id: "main".into(),
                item,
                offset: Tick::ZERO,
                video_track: Some(track),
                audio_track: None,
                sync_method: "synthetic".into(),
            });
            Ok(id)
        })
        .unwrap();
    let mut p = payload();
    p["hostSegments"] = json!([{"start":0,"end":12,"scale":75,"x":0.5,"y":0.5}]);
    s.execute("podcast.episode.placePanelMedia", p.clone()).unwrap();
    s.edit("Manual camera scale", |project, _| {
        let clip = project.sequence_mut(seq).unwrap().find_item_mut(camera).unwrap().1;
        clip.effects.iter_mut().find(|effect| effect.effect == "motion").unwrap().params.get_mut("scale").unwrap().value =
            assembly_project::ParamValue::Float(83.0);
        Ok(())
    })
    .unwrap();
    let before = s.project.clone();
    let n = s.history.undo.len();
    s.execute("podcast.episode.placePanelMedia", p.clone()).unwrap();
    assert_eq!(s.project, before);
    assert_eq!(s.history.undo.len(), n);
    for overlay in p["overlays"].as_array_mut().unwrap() {
        overlay["scene"]["layers"][1]["fill"] = json!([0, 0, 1, 1]);
    }
    s.execute("podcast.episode.placePanelMedia", p.clone()).unwrap();
    assert_eq!(
        s.active_sequence().unwrap().video_tracks,
        before.sequence(seq).unwrap().video_tracks,
        "changed artwork must retain manual camera framing when its requested footprint is unchanged"
    );
    let mut alternate = p.clone();
    alternate["mode"] = json!("upsert");
    alternate["hostSegments"][0]["scale"] = json!(65);
    for (index, overlay) in alternate["overlays"].as_array_mut().unwrap().iter_mut().enumerate() {
        overlay["id"] = json!(format!("alternate-{index}"));
        overlay["sourceId"] = json!("alternate");
    }
    s.execute("podcast.episode.placePanelMedia", alternate).unwrap();
    let after_alternate = s.project.clone();
    let n = s.history.undo.len();
    p["mode"] = json!("upsert");
    assert!(s.execute("podcast.episode.placePanelMedia", p).unwrap_err().to_string().contains("Camera framing changed"));
    assert_eq!(s.project, after_alternate);
    assert_eq!(s.history.undo.len(), n);
}

#[test]
fn changed_source_window_identity_is_refused_without_replacing_native_clips() {
    let mut s = fixture();
    let p = payload();
    s.execute("podcast.episode.placePanelMedia", p.clone()).unwrap();
    let before = s.project.clone();
    let n = s.history.undo.len();
    let mut changed = p;
    changed["overlays"][0]["id"] = json!("diagram-new-window");
    assert!(s.execute("podcast.episode.placePanelMedia", changed).unwrap_err().to_string().contains("topology changed"));
    assert_eq!(s.project, before);
    assert_eq!(s.history.undo.len(), n);
}

#[test]
fn changed_or_unknown_camera_mapping_on_existing_native_source_refuses_atomically() {
    let mut s = fixture();
    let p = payload();
    s.execute("podcast.episode.placePanelMedia", p.clone()).unwrap();
    let before = s.project.clone();
    let n = s.history.undo.len();
    let mut changed = p;
    changed["hostSegments"] = json!([{"start":1,"end":3,"scale":70}]);
    // A differing prior selected-source request cannot authorize overwriting current Picture.
    assert!(s.execute("podcast.episode.placePanelMedia", changed).unwrap_err().to_string().contains("Camera framing changed"));
    assert_eq!(s.project, before);
    assert_eq!(s.history.undo.len(), n);
}

#[test]
fn malformed_saved_camera_signature_returns_error_without_panicking_or_mutating_project() {
    let mut s = fixture();
    let seq = s.state.active_sequence.unwrap();
    s.edit("Malformed signature fixture", |project, _| {
        project.podcast_episodes.get_mut(&seq).unwrap().documents.insert("native-panel-media.json".into(), r#"{"_hostSegments":[]}"#.into());
        Ok(())
    })
    .unwrap();
    let before = s.project.clone();
    let n = s.history.undo.len();
    let mut p = payload();
    p["hostSegments"] = json!([{"start":1,"end":3,"scale":70}]);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| s.execute("podcast.episode.placePanelMedia", p)));
    assert!(result.unwrap().unwrap_err().to_string().contains("Invalid saved camera framing signature"));
    assert_eq!(s.project, before);
    assert_eq!(s.history.undo.len(), n);
}

#[test]
fn deleted_or_disabled_native_fragments_refuse_reapply_without_false_completion_or_resurrection() {
    for mode in ["deleted", "clip-disabled", "track-disabled", "unowned-copy", "different-source"] {
        let mut s = fixture();
        let mut p = payload();
        p["overlays"].as_array_mut().unwrap().truncate(1);
        s.execute("podcast.episode.placePanelMedia", p.clone()).unwrap();
        let receipt = receipts(&s)["gfx"][0].clone();
        let clip = ClipId(receipt["clip"].as_u64().unwrap());
        let seq = s.state.active_sequence.unwrap();
        s.edit("Manual graphic removal fixture", |project, _| {
            let unowned = ClipId(project.alloc_id());
            let q = project.sequence_mut(seq).unwrap();
            let track = q.find_item(clip).unwrap().0;
            match mode {
                "deleted" => q.track_mut(track).unwrap().items.retain(|c| c.id != clip),
                "clip-disabled" => q.find_item_mut(clip).unwrap().1.enabled = false,
                "track-disabled" => q.track_mut(track).unwrap().enabled = false,
                "unowned-copy" => q.find_item_mut(clip).unwrap().1.id = unowned,
                "different-source" => q.find_item_mut(clip).unwrap().1.item = ItemId(u64::MAX),
                _ => unreachable!(),
            }
            Ok(())
        })
        .unwrap();
        let before = s.project.clone();
        let n = s.history.undo.len();
        let revision = s.revision;
        for changed_generation in [false, true] {
            let mut request = p.clone();
            if changed_generation {
                request["overlays"][0]["scene"]["layers"][1]["fill"] = json!([0, 1, 0, 1]);
            }
            let result = s.execute("podcast.episode.placePanelMedia", request);
            assert!(result.unwrap_err().to_string().contains("no enabled owned timeline fragments"), "{mode}, changed={changed_generation}");
            assert_eq!(s.project, before, "{mode}");
            assert_eq!(s.history.undo.len(), n);
            assert_eq!(s.revision, revision);
        }
    }
}

#[test]
fn enabled_owned_split_descendant_still_allows_native_reapply_after_primary_deletion() {
    let mut s = fixture();
    let mut p = payload();
    p["overlays"].as_array_mut().unwrap().truncate(1);
    s.execute("podcast.episode.placePanelMedia", p.clone()).unwrap();
    let receipt = receipts(&s)["gfx"][0].clone();
    let clip = ClipId(receipt["clip"].as_u64().unwrap());
    s.execute("timeline.razor", json!({"clip":clip.0,"time":Tick::from_seconds_f64(2.0).0})).unwrap();
    let seq = s.state.active_sequence.unwrap();
    s.edit("Delete primary while retaining split child", |project, _| {
        let q = project.sequence_mut(seq).unwrap();
        let track = q.find_item(clip).unwrap().0;
        q.track_mut(track).unwrap().items.retain(|c| c.id != clip);
        Ok(())
    })
    .unwrap();
    let before = s.project.clone();
    let n = s.history.undo.len();
    let result = s.execute("podcast.episode.placePanelMedia", p.clone()).unwrap();
    assert_eq!(result["placed"], 1);
    assert_eq!(result["survivors"], json!(["diagram-window-1"]));
    assert_eq!(s.project, before);
    assert_eq!(s.history.undo.len(), n);
    p["overlays"][0]["scene"]["layers"][1]["fill"] = json!([0, 1, 0, 1]);
    s.execute("podcast.episode.placePanelMedia", p).unwrap();
    assert_eq!(s.active_sequence().unwrap().video_tracks, before.sequence(seq).unwrap().video_tracks);
    assert!(s.active_sequence().unwrap().find_item(clip).is_none(), "manual deletion remains authoritative");
}
