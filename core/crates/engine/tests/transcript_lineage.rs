use assembly_engine::{Services, Session};
use assembly_media::{Generator, generators::GeneratorSource};
use assembly_project::ItemId;
use assembly_time::{FrameRate, Tick};
use serde_json::json;
use std::{collections::BTreeMap, sync::Arc};

struct Files(BTreeMap<String, Vec<u8>>);
impl Services for Files {
    fn read_file(&self, path: &str) -> std::io::Result<Vec<u8>> {
        self.0.get(path).cloned().ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound))
    }
    fn write_file(&self, _: &str, _: &[u8]) -> std::io::Result<()> {
        panic!("Import must never write into the episode package");
    }
}

fn fixture(change: impl FnOnce(&mut BTreeMap<String, Vec<u8>>)) -> Session {
    let mut files = BTreeMap::new();
    for (folder, title, media) in [("/a", "Design Conversations", "voice.wav"), ("/b", "Science Weekly", "video.camera")] {
        let sheet = json!({"version":2,"episode":{"id":folder,"title":title,"durationSeconds":6,
            "sources":[{"id":"main","role":if folder == "/a" { "audio" } else { "video" },"file":media}],
            "speakers":[{"id":7,"name":"Morgan"}]},"edits":[
            {"id":"topic","kind":"topic","start":0,"label":"Opening","status":"approved"},
            {"id":"cut","kind":"cut","start":2,"end":3,"label":"Repeat","status":"approved","applied":true},
            {"id":"future","kind":"future_edit","start":4,"label":"Future feature","status":"pending","custom":{"value":42}}
        ],"custom":{"keep":"exactly"}});
        files.insert(format!("{folder}/edits.json"), serde_json::to_vec_pretty(&sheet).unwrap());
        files.insert(
            format!("{folder}/transcript.json"),
            serde_json::to_vec(&json!({"words":[
                {"word":"Hello,","start":3,"end":4,"speaker":7,"confidence":0.8},
                {"word":"podcast.","start":4,"end":5,"speaker":7}
            ]}))
            .unwrap(),
        );
        files.insert(format!("{folder}/graphics-edits.json"), br#"{ "overlays": [{"element":"chart","custom":"retain"}] }"#.to_vec());
        let bytes = if folder == "/a" { assembly_media::wav::write_wav16(&vec![0.1; 6 * 8000], 1, 8000) } else { vec![1, 2, 3] };
        files.insert(format!("{folder}/{media}"), bytes);
    }
    change(&mut files);
    let s = Session::new(Arc::new(Files(files)));
    s.media.register_opener(|name, _| {
        name.ends_with(".camera").then(|| {
            Ok(Arc::new(GeneratorSource::new(Generator::BarsAndTone, 640, 360, FrameRate::FPS_25, Tick::from_seconds_f64(6.0))) as assembly_media::SharedSource)
        })
    });
    s
}

fn panel_razor_fixture() -> Session {
    let mut s = fixture(|files| {
        for (name, color) in [("old", [220, 30, 20, 255]), ("new", [20, 220, 30, 255])] {
            let image = image::RgbaImage::from_pixel(640, 360, image::Rgba(color));
            let mut bytes = std::io::Cursor::new(Vec::new());
            image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
            files.insert(format!("/b/{name}.png"), bytes.into_inner());
        }
    });
    s.execute("podcast.episode.import", json!({"path":"/b"})).unwrap();
    s
}

#[test]
fn transcript_raster_edits_clear_and_reapply_preserve_lineage_and_history() {
    for command in ["transcript.extract", "transcript.lift"] {
        for group in ["captions", "sidebar"] {
            for replace in [false, true] {
                let mut s = panel_razor_fixture();
                s.execute("podcast.episode.placePanelMedia", json!({"group":group,"overlays":[{"id":"one","start":2,"end":8,"assetPath":"/b/old.png"}]}))
                    .unwrap();
                s.execute("captions.add", json!({"seconds":2,"durationSeconds":6,"text":"Native text caption"})).unwrap();
                let receipt = s.execute("podcast.episode.panelInspect", json!({})).unwrap()["documents"]["native-panel-media.json"][group][0].clone();
                let clip = assembly_project::ClipId(receipt["clip"].as_u64().unwrap());
                let item = ItemId(receipt["item"].as_u64().unwrap());
                let seq = s.state.active_sequence.unwrap();
                let manual = s
                    .edit("Place unrelated same-media clip", |project, _| {
                        let id = assembly_project::ClipId(project.alloc_id());
                        let q = project.sequence_mut(seq).unwrap();
                        let (track, source) = q.find_item(clip).unwrap();
                        let mut manual = source.clone();
                        manual.id = id;
                        manual.start = Tick::from_seconds_f64(9.0);
                        manual.duration = Tick::from_seconds_f64(1.0);
                        q.track_mut(track).unwrap().items.push(manual);
                        Ok(id)
                    })
                    .unwrap();
                s.edit("Sync-lock panel track", |project, _| {
                    let q = project.sequence_mut(seq).unwrap();
                    let (track, _) = q.find_item(clip).unwrap();
                    q.track_mut(track).unwrap().sync_lock = true;
                    Ok(())
                })
                .unwrap();
                // Lift affects only targeted, unlocked tracks.
                let mut targeting = s.targeting();
                targeting.targeted = vec![s.active_sequence().unwrap().find_item(clip).unwrap().0];
                s.state.targeting.insert(seq, targeting);
                s.execute("markers.markIn", json!({"time":Tick::from_seconds_f64(3.0).0})).unwrap();
                s.execute(
                    "markers.markOut",
                    json!({"time":(Tick::from_seconds_f64(4.0) - s.active_sequence().unwrap().settings.frame_rate.frame_duration()).0}),
                )
                .unwrap();
                s.state.ripple_sequence_markers = true;
                s.execute("markers.add", json!({"time":Tick::from_seconds_f64(6.0).0,"name":"Keep marker"})).unwrap();
                let before = s.project.clone();
                let history = s.history.undo.len();
                let range = s.execute(command, json!({"from":0})).unwrap();
                assert_eq!(range["start"], Tick::from_seconds_f64(3.0).0);
                assert_eq!(s.playhead(), Tick::from_seconds_f64(3.0));
                assert!(s.active_sequence().unwrap().mark_in.is_none());
                assert!(s.active_sequence().unwrap().mark_out.is_none());
                assert_eq!(s.history.undo.len(), history + 1, "Lift and receipt lineage share one Undo");
                let lifted = s.project.clone();
                let receipt = s.execute("podcast.episode.panelInspect", json!({})).unwrap()["documents"]["native-panel-media.json"][group][0].clone();
                let children = receipt["children"].as_array().unwrap();
                assert_eq!(children.len(), 1, "Only the surviving raster fragment belongs to the receipt");
                let left = s.active_sequence().unwrap().find_item(clip).unwrap().1;
                assert_eq!(left.start, Tick::from_seconds_f64(2.0));
                assert_eq!(left.duration, Tick::from_seconds_f64(1.0));
                assert_eq!(left.source_in, Tick::ZERO);
                let right = assembly_project::ClipId(children[0].as_u64().unwrap());
                let (_, fragment) = s.active_sequence().unwrap().find_item(right).unwrap();
                assert_eq!(fragment.start, Tick::from_seconds_f64(if command == "transcript.extract" { 3.0 } else { 4.0 }));
                assert_eq!(fragment.duration, Tick::from_seconds_f64(4.0));
                assert_eq!(fragment.source_in, Tick::from_seconds_f64(2.0));
                assert_eq!(s.active_sequence().unwrap().markers.iter().find(|marker| marker.name == "Keep marker").unwrap().start, Tick::from_seconds_f64(6.0));
                assert_eq!(
                    s.active_sequence().unwrap().find_item(manual).unwrap().1.start,
                    Tick::from_seconds_f64(if command == "transcript.extract" { 8.0 } else { 9.0 })
                );
                assert!(s.active_sequence().unwrap().caption_tracks.iter().any(|track| !track.captions.is_empty()));
                let text_captions = s.active_sequence().unwrap().caption_tracks.clone();
                s.undo().unwrap();
                assert_eq!(s.project, before);
                s.redo().unwrap();
                assert_eq!(s.project, lifted);
                s.project = Arc::new(assembly_format::decode(&assembly_format::encode(&lifted, true).unwrap()).unwrap().project);
                assert_eq!(s.project, lifted);
                let overlays = if replace { json!([{"id":"one","start":2,"end":8,"assetPath":"/b/new.png"}]) } else { json!([]) };
                s.execute("podcast.episode.placePanelMedia", json!({"group":group,"overlays":overlays})).unwrap();
                let same_media: Vec<_> =
                    s.active_sequence().unwrap().video_tracks.iter().flat_map(|t| &t.items).filter(|c| c.item == item).map(|c| c.id).collect();
                assert_eq!(same_media, vec![manual], "Clear/reapply removes every old panel fragment and preserves the manual same-media clip");
                assert_eq!(s.active_sequence().unwrap().caption_tracks, text_captions);
                let replaced = s.project.clone();
                s.project = Arc::new(assembly_format::decode(&assembly_format::encode(&replaced, true).unwrap()).unwrap().project);
                assert_eq!(s.project, replaced);
                s.undo().unwrap();
                assert_eq!(s.project, lifted);
                s.redo().unwrap();
                assert_eq!(s.project, replaced);
            }
        }
    }
}

#[test]
fn transcript_raster_malformed_receipt_rolls_back_project_and_history() {
    for command in ["transcript.extract", "transcript.lift"] {
        for document in ["{", "[]"] {
            let mut s = panel_razor_fixture();
            s.execute("podcast.episode.placePanelMedia", json!({"group":"sidebar","overlays":[{"id":"one","start":2,"end":8,"assetPath":"/b/old.png"}]}))
                .unwrap();
            let receipt = s.execute("podcast.episode.panelInspect", json!({})).unwrap()["documents"]["native-panel-media.json"]["sidebar"][0].clone();
            let clip = assembly_project::ClipId(receipt["clip"].as_u64().unwrap());
            let seq = s.state.active_sequence.unwrap();
            let mut targeting = s.targeting();
            targeting.targeted = vec![s.active_sequence().unwrap().find_item(clip).unwrap().0];
            s.state.targeting.insert(seq, targeting);
            s.edit("Corrupt panel receipt", |project, _| {
                project.podcast_episodes.get_mut(&seq).unwrap().documents.insert("native-panel-media.json".into(), document.into());
                Ok(())
            })
            .unwrap();
            s.execute("markers.markIn", json!({"time":Tick::from_seconds_f64(3.0).0})).unwrap();
            s.execute("markers.markOut", json!({"time":(Tick::from_seconds_f64(4.0) - s.active_sequence().unwrap().settings.frame_rate.frame_duration()).0}))
                .unwrap();
            let before = s.project.clone();
            let history = s.history.undo.len();
            let revision = s.revision;
            assert!(s.execute(command, json!({"from":0})).is_err());
            assert_eq!(s.project, before);
            assert_eq!(s.history.undo.len(), history);
            assert_eq!(s.revision, revision);
        }
    }
}

#[test]
fn transcript_edits_without_episode_keep_range_history_and_labels() {
    for (command, label, duration) in [("transcript.extract", "Extract Text", 5.0), ("transcript.lift", "Lift Text", 6.0)] {
        let mut s = panel_razor_fixture();
        let sequence = s.state.active_sequence.unwrap();
        Arc::make_mut(&mut s.project).podcast_episodes.clear();
        let before = s.project.clone();
        let history = s.history.undo.len();
        let result = s.execute(command, json!({"from":0,"to":0})).unwrap();
        assert_eq!(result["start"], Tick::from_seconds_f64(3.0).0);
        assert_eq!(s.active_sequence().unwrap().duration(), Tick::from_seconds_f64(duration));
        assert_eq!(s.history.undo.len(), history + 1);
        assert_eq!(s.history.undo.last().unwrap().0, label);
        assert_eq!(s.state.active_sequence, Some(sequence));
        s.undo().unwrap();
        assert_eq!(s.project, before);
    }
}
