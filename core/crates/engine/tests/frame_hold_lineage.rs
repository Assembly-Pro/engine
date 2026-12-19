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

fn panel_fixture() -> Session {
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
fn frame_hold_retains_only_true_panel_descendants_atomically() {
    for replace in [false, true] {
        let mut s = panel_fixture();
        for group in ["captions", "sidebar"] {
            s.execute("podcast.episode.placePanelMedia", json!({"group":group,"overlays":[{"id":"one","start":1,"end":5,"assetPath":"/b/old.png"}]})).unwrap();
        }
        let seq = s.state.active_sequence.unwrap();
        let inspected = s.execute("podcast.episode.panelInspect", json!({})).unwrap();
        let mut originals = Vec::new();
        for group in ["captions", "sidebar"] {
            let receipt = &inspected["documents"]["native-panel-media.json"][group][0];
            originals.push((group, assembly_project::ClipId(receipt["clip"].as_u64().unwrap()), ItemId(receipt["item"].as_u64().unwrap())));
        }
        let camera =
            s.active_sequence().unwrap().video_tracks.iter().flat_map(|t| &t.items).find(|i| !originals.iter().any(|(_, _, item)| *item == i.item)).unwrap().id;
        let partner = s
            .edit("Linked camera placement", |project, _| {
                let link = project.alloc_id();
                let id = assembly_project::ClipId(project.alloc_id());
                let track = assembly_project::TrackId(project.alloc_id());
                let q = project.sequence_mut(seq).unwrap();
                let (_, camera_item) = q.find_item_mut(camera).unwrap();
                camera_item.link = Some(link);
                let mut partner = camera_item.clone();
                partner.id = id;
                let mut tr = assembly_project::Track::new(track, assembly_project::TrackKind::Video, "Linked camera".into());
                tr.sync_lock = true;
                tr.items.push(partner);
                q.video_tracks.push(tr);
                Ok(id)
            })
            .unwrap();
        s.edit("Sync-lock overlays", |project, _| {
            let q = project.sequence_mut(seq).unwrap();
            for (_, id, _) in &originals {
                let (track, _) = q.find_item(*id).unwrap();
                q.track_mut(track).unwrap().sync_lock = true;
            }
            Ok(())
        })
        .unwrap();
        s.state.selection = vec![camera];
        s.set_playhead(Tick::from_seconds_f64(3.0));
        let expected_hold = s.active_sequence().unwrap().find_item(camera).unwrap().1.moving_source_time_at(s.playhead());
        let before = s.project.clone();
        let history = s.history.undo.len();
        let result = s.execute("clip.insertFrameHoldSegment", json!({"clip":camera.0,"time":Tick::from_seconds_f64(3.0).0,"seconds":2})).unwrap();
        let freeze = assembly_project::ClipId(result["clip"].as_u64().unwrap());
        assert_eq!(s.history.undo.len(), history + 1);
        assert_eq!(s.history.undo.last().unwrap().0, "Insert Frame Hold Segment");
        assert_eq!(s.state.selection, vec![freeze]);
        let frozen = s.active_sequence().unwrap().find_item(freeze).unwrap().1.clone();
        assert_eq!(frozen.start, Tick::from_seconds_f64(3.0));
        assert_eq!(frozen.duration, Tick::from_seconds_f64(2.0));
        assert_eq!(frozen.frame_hold, Some(expected_hold));
        assert_eq!(frozen.source_in, expected_hold);
        assert!(frozen.link.is_none());
        let inspected = s.execute("podcast.episode.panelInspect", json!({})).unwrap();
        for (group, id, _) in &originals {
            let receipt = &inspected["documents"]["native-panel-media.json"][group][0];
            let children = receipt["children"].as_array().expect("Split overlays retain right descendants");
            assert_eq!(children.len(), 1);
            let child = assembly_project::ClipId(children[0].as_u64().unwrap());
            assert_ne!(child, freeze);
            let left = s.active_sequence().unwrap().find_item(*id).unwrap().1;
            let right = s.active_sequence().unwrap().find_item(child).unwrap().1;
            assert_eq!((left.start, left.duration, left.source_in), (Tick::from_seconds_f64(1.0), Tick::from_seconds_f64(2.0), Tick::ZERO));
            assert_eq!((right.start, right.duration, right.source_in), (Tick::from_seconds_f64(5.0), Tick::from_seconds_f64(2.0), Tick::from_seconds_f64(2.0)));
        }
        let q = s.active_sequence().unwrap();
        let camera_left = q.find_item(camera).unwrap().1;
        let partner_left = q.find_item(partner).unwrap().1;
        assert_eq!(camera_left.link, partner_left.link);
        let camera_track = q.find_item(camera).unwrap().0;
        let partner_track = q.find_item(partner).unwrap().0;
        let camera_right = q.track(camera_track).unwrap().items.iter().find(|i| i.start == Tick::from_seconds_f64(5.0)).unwrap();
        let partner_right = q.track(partner_track).unwrap().items.iter().find(|i| i.start == Tick::from_seconds_f64(5.0)).unwrap();
        assert_eq!(camera_right.link, partner_right.link);
        assert_ne!(camera_right.link, camera_left.link);
        assert_eq!(camera_right.source_in, expected_hold);
        assert_eq!(partner_right.source_in, expected_hold);
        let after = s.project.clone();
        s.undo().unwrap();
        assert_eq!(s.project, before);
        s.redo().unwrap();
        assert_eq!(s.project, after);
        s.project = Arc::new(assembly_format::decode(&assembly_format::encode(&after, true).unwrap()).unwrap().project);
        for (group, _, item) in &originals {
            let overlays = if replace { json!([{"id":"one","start":1,"end":5,"assetPath":"/b/new.png"}]) } else { json!([]) };
            s.execute("podcast.episode.placePanelMedia", json!({"group":group,"overlays":overlays})).unwrap();
            assert!(!s.active_sequence().unwrap().video_tracks.iter().flat_map(|t| &t.items).any(|i| i.item == *item), "Clear/reapply removes both fragments");
        }
        assert_eq!(s.active_sequence().unwrap().find_item(freeze).unwrap().1, &frozen);
    }
}

#[test]
fn inserting_freeze_from_panel_asset_does_not_own_the_new_freeze() {
    let mut s = panel_fixture();
    s.execute("podcast.episode.placePanelMedia", json!({"group":"captions","overlays":[{"id":"one","start":1,"end":5,"assetPath":"/b/old.png"}]})).unwrap();
    let receipt = s.execute("podcast.episode.panelInspect", json!({})).unwrap()["documents"]["native-panel-media.json"]["captions"][0].clone();
    let clip = receipt["clip"].as_u64().unwrap();
    let result = s.execute("clip.insertFrameHoldSegment", json!({"clip":clip,"time":Tick::from_seconds_f64(3.0).0,"seconds":2})).unwrap();
    let freeze = assembly_project::ClipId(result["clip"].as_u64().unwrap());
    let frozen = s.active_sequence().unwrap().find_item(freeze).unwrap().1.clone();
    let receipt = s.execute("podcast.episode.panelInspect", json!({})).unwrap()["documents"]["native-panel-media.json"]["captions"][0].clone();
    assert_eq!(receipt["children"].as_array().unwrap().len(), 1);
    assert_ne!(receipt["children"][0], freeze.0);
    s.execute("podcast.episode.placePanelMedia", json!({"group":"captions","overlays":[]})).unwrap();
    let same_media: Vec<_> = s.active_sequence().unwrap().video_tracks.iter().flat_map(|t| &t.items).filter(|i| i.item == frozen.item).collect();
    assert_eq!(same_media, vec![&frozen], "Freeze is newly placed media, not a split descendant");
}

#[test]
fn invalid_receipts_roll_back_frame_hold_and_selection() {
    for command in ["clip.insertFrameHoldSegment", "clip.frameHold"] {
        let mut s = panel_fixture();
        let seq = s.state.active_sequence.unwrap();
        let camera = s.active_sequence().unwrap().video_tracks.iter().flat_map(|t| &t.items).next().unwrap().id;
        s.edit("Invalid receipt fixture", |project, _| {
            project.podcast_episodes.get_mut(&seq).unwrap().documents.insert("native-panel-media.json".into(), "invalid".into());
            Ok(())
        })
        .unwrap();
        s.state.selection = vec![camera];
        let before = s.project.clone();
        let state = s.state.clone();
        let revision = s.revision;
        let history = s.history.undo.len();
        assert!(s.execute(command, json!({"clip":camera.0,"time":Tick::from_seconds_f64(3.0).0,"seconds":2})).is_err());
        assert_eq!(s.project, before);
        assert_eq!(serde_json::to_value(&s.state).unwrap(), serde_json::to_value(&state).unwrap());
        assert_eq!(s.revision, revision);
        assert_eq!(s.history.undo.len(), history);
    }
}

#[test]
fn add_frame_hold_retains_frozen_panel_descendants_and_history() {
    for replace in [false, true] {
        let mut s = panel_fixture();
        let mut parents = Vec::new();
        for group in ["captions", "sidebar"] {
            s.execute("podcast.episode.placePanelMedia", json!({"group":group,"overlays":[{"id":"one","start":1,"end":5,"assetPath":"/b/old.png"}]})).unwrap();
            let receipt = s.execute("podcast.episode.panelInspect", json!({})).unwrap()["documents"]["native-panel-media.json"][group][0].clone();
            parents.push((group, assembly_project::ClipId(receipt["clip"].as_u64().unwrap()), ItemId(receipt["item"].as_u64().unwrap())));
        }
        let at = Tick::from_seconds_f64(3.0);
        let clips: Vec<_> = parents.iter().map(|(_, id, _)| id.0).collect();
        let before = s.project.clone();
        let history = s.history.undo.len();
        let result = s.execute("clip.frameHold", json!({"clips":clips,"time":at.0})).unwrap();
        let held: Vec<_> = result["clips"].as_array().unwrap().iter().map(|v| assembly_project::ClipId(v.as_u64().unwrap())).collect();
        assert_eq!(held.len(), 2);
        assert_eq!(s.state.selection, held);
        assert_eq!(s.history.undo.len(), history + 1);
        assert_eq!(s.history.undo.last().unwrap().0, "Add Frame Hold");
        let inspected = s.execute("podcast.episode.panelInspect", json!({})).unwrap();
        for ((group, parent, _), child) in parents.iter().zip(&held) {
            let receipt = &inspected["documents"]["native-panel-media.json"][group][0];
            assert_eq!(receipt["children"], json!([child.0]), "Add Frame Hold retains the exact frozen split descendant");
            let left = s.active_sequence().unwrap().find_item(*parent).unwrap().1;
            let right = s.active_sequence().unwrap().find_item(*child).unwrap().1;
            assert_eq!((left.start, left.duration, left.frame_hold), (Tick::from_seconds_f64(1.0), Tick::from_seconds_f64(2.0), None));
            assert_eq!(
                (right.start, right.duration, right.source_in, right.frame_hold),
                (at, Tick::from_seconds_f64(2.0), Tick::from_seconds_f64(2.0), Some(Tick::from_seconds_f64(2.0)))
            );
        }
        let after = s.project.clone();
        s.undo().unwrap();
        assert_eq!(s.project, before);
        s.redo().unwrap();
        assert_eq!(s.project, after);
        s.project = Arc::new(assembly_format::decode(&assembly_format::encode(&after, true).unwrap()).unwrap().project);
        for (group, _, item) in &parents {
            let overlays = if replace { json!([{"id":"one","start":1,"end":5,"assetPath":"/b/new.png"}]) } else { json!([]) };
            s.execute("podcast.episode.placePanelMedia", json!({"group":group,"overlays":overlays})).unwrap();
            assert!(
                !s.active_sequence().unwrap().video_tracks.iter().flat_map(|t| &t.items).any(|i| i.item == *item),
                "Clear/reapply removes the frozen split descendant"
            );
        }
    }
}

#[test]
fn add_frame_hold_at_overlay_start_keeps_the_existing_receipt_id() {
    let mut s = panel_fixture();
    s.execute("podcast.episode.placePanelMedia", json!({"group":"sidebar","overlays":[{"id":"one","start":1,"end":5,"assetPath":"/b/old.png"}]})).unwrap();
    let before = s.execute("podcast.episode.panelInspect", json!({})).unwrap()["documents"]["native-panel-media.json"]["sidebar"][0].clone();
    let clip = assembly_project::ClipId(before["clip"].as_u64().unwrap());
    let result = s.execute("clip.frameHold", json!({"clip":clip.0,"time":Tick::from_seconds_f64(1.0).0})).unwrap();
    assert_eq!(result["clips"], json!([clip.0]));
    assert_eq!(s.state.selection, vec![clip]);
    assert_eq!(s.active_sequence().unwrap().find_item(clip).unwrap().1.frame_hold, Some(Tick::ZERO));
    let after = s.execute("podcast.episode.panelInspect", json!({})).unwrap()["documents"]["native-panel-media.json"]["sidebar"][0].clone();
    assert_eq!(after, before, "Holding from the existing start creates no split descendant");
}
