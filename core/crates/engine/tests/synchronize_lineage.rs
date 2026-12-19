use assembly_engine::{Services, Session};
use assembly_media::{Generator, generators::GeneratorSource};
use assembly_project::{ClipId, ItemId, Track, TrackId, TrackKind};
use assembly_time::{FrameRate, Tick};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};

struct Files(BTreeMap<String, Vec<u8>>);
impl Services for Files {
    fn read_file(&self, path: &str) -> std::io::Result<Vec<u8>> {
        self.0.get(path).cloned().ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound))
    }
    fn write_file(&self, _: &str, _: &[u8]) -> std::io::Result<()> {
        panic!("Synchronize must not write into the episode package");
    }
}

fn seconds(value: f64) -> Tick {
    Tick::from_seconds_f64(value)
}

fn fixture(group: &str) -> (Session, ClipId, [ClipId; 2], ClipId, ItemId, TrackId) {
    let mut files = BTreeMap::from([
        (
            "/episode/edits.json".into(),
            serde_json::to_vec(&json!({"version":2,"episode":{"id":"sync","title":"Synchronize regression","durationSeconds":10},"edits":[]})).unwrap(),
        ),
        ("/episode/transcript.json".into(), br#"{"words":[]}"#.to_vec()),
        ("/episode/recording.camera".into(), vec![1]),
    ]);
    for (name, color) in [("old", [220, 30, 20, 255]), ("new", [20, 220, 30, 255])] {
        let image = image::RgbaImage::from_pixel(16, 16, image::Rgba(color));
        let mut bytes = std::io::Cursor::new(Vec::new());
        image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        files.insert(format!("/episode/{name}.png"), bytes.into_inner());
    }
    let mut s = Session::new(Arc::new(Files(files)));
    s.media.register_opener(|name, _| {
        name.ends_with(".camera")
            .then(|| Ok(Arc::new(GeneratorSource::new(Generator::BarsAndTone, 640, 360, FrameRate::FPS_25, seconds(10.0))) as assembly_media::SharedSource))
    });
    s.execute("podcast.episode.import", json!({"path":"/episode","media":"/episode/recording.camera"})).unwrap();
    s.execute("podcast.episode.placePanelMedia", json!({"group":group,"overlays":[{"id":"one","start":2,"end":8,"assetPath":"/episode/old.png"}]})).unwrap();
    let receipt = s.execute("podcast.episode.panelInspect", json!({})).unwrap()["documents"]["native-panel-media.json"][group][0].clone();
    let owned = ItemId(receipt["item"].as_u64().unwrap());
    let parent = ClipId(receipt["clip"].as_u64().unwrap());
    let sequence = s.state.active_sequence.unwrap();
    let target = s.active_sequence().unwrap().find_item(parent).unwrap().0;
    let (reference, moved, manual) = s
        .edit("Set up linked synchronization clips", |p, _| {
            let reference = ClipId(p.alloc_id());
            let moved = [ClipId(p.alloc_id()), ClipId(p.alloc_id())];
            let manual = ClipId(p.alloc_id());
            let link = p.alloc_id();
            let reference_track = TrackId(p.alloc_id());
            let audio_track = TrackId(p.alloc_id());
            let q = p.sequence_mut(sequence).unwrap();
            let mut video = q.video_tracks[0].items[0].clone();
            let mut audio = q.audio_tracks[0].items[0].clone();
            video.id = reference;
            video.link = None;
            video.start = seconds(3.0);
            video.duration = seconds(1.0);
            let mut track = Track::new(reference_track, TrackKind::Video, "Reference".into());
            track.items.push(video.clone());
            q.video_tracks.push(track);
            video.id = moved[0];
            video.link = Some(link);
            video.start = seconds(9.0);
            q.track_mut(target).unwrap().items.push(video);
            audio.id = moved[1];
            audio.link = Some(link);
            audio.start = seconds(9.0);
            audio.duration = seconds(1.0);
            let mut track = Track::new(audio_track, TrackKind::Audio, "Linked audio".into());
            track.items.push(audio);
            q.audio_tracks.push(track);
            let mut item = q.find_item(parent).unwrap().1.clone();
            item.id = manual;
            item.link = None;
            item.start = seconds(8.0);
            item.duration = seconds(1.0);
            q.track_mut(target).unwrap().items.push(item);
            q.track_mut(target).unwrap().items.sort_by_key(|c| c.start);
            Ok((reference, moved, manual))
        })
        .unwrap();
    s.state.selection = vec![reference, moved[0]];
    (s, reference, moved, manual, owned, target)
}

#[test]
fn synchronize_retains_exact_panel_descendants_for_clear_and_reapply_after_reopen() {
    for group in ["captions", "sidebar", "gfx"] {
        for replace in [false, true] {
            let (mut s, reference, moved, manual, owned, target) = fixture(group);
            let before = s.project.clone();
            let history = s.history.undo.len();
            let result = s.execute("clip.synchronize", json!({"method":"in","reference":reference.0})).unwrap();
            assert_eq!(result["moved"], 1);
            assert_eq!(result["reference"], 0);
            assert_eq!(result["clips"][0]["start"], seconds(3.0).0);
            assert_eq!(result["clips"][1]["start"], seconds(3.0).0);
            assert_eq!(s.state.selection, moved);
            let q = s.active_sequence().unwrap();
            assert_eq!(q.find_item(moved[0]).unwrap().0, target);
            for id in moved {
                let clip = q.find_item(id).unwrap().1;
                assert_eq!((clip.start, clip.source_in, clip.duration), (seconds(3.0), Tick::ZERO, seconds(1.0)));
            }
            assert_eq!(q.find_item(moved[0]).unwrap().1.link, q.find_item(moved[1]).unwrap().1.link);
            assert_eq!(q.find_item(reference).unwrap().1, before.sequence(s.state.active_sequence.unwrap()).unwrap().find_item(reference).unwrap().1);
            let descendants: Vec<_> = q.video_tracks.iter().flat_map(|t| &t.items).filter(|c| c.item == owned && c.id != manual).map(|c| c.id.0).collect();
            assert_eq!(descendants.len(), 2, "{group}: synchronization must exercise an overwrite split");
            let receipt = s.execute("podcast.episode.panelInspect", json!({})).unwrap()["documents"]["native-panel-media.json"][group][0].clone();
            let tracked: Vec<_> =
                receipt["clip"].as_u64().into_iter().chain(receipt["children"].as_array().into_iter().flatten().filter_map(Value::as_u64)).collect();
            assert!(descendants.iter().all(|id| tracked.contains(id)), "{group}: every split descendant needs an exact receipt");
            assert!(!tracked.contains(&manual.0));
            let edited = s.project.clone();
            assert_eq!(s.history.undo.len(), history + 1);
            assert_eq!(s.undo().unwrap(), "Synchronize (in)");
            assert_eq!(s.project, before);
            s.redo().unwrap();
            assert_eq!(s.project, edited);
            assert_eq!(s.state.selection, moved);
            s.project = Arc::new(assembly_format::decode(&assembly_format::encode(&edited, true).unwrap()).unwrap().project);
            let overlays = if replace { json!([{"id":"one","start":2,"end":8,"assetPath":"/episode/new.png"}]) } else { json!([]) };
            s.execute("podcast.episode.placePanelMedia", json!({"group":group,"overlays":overlays})).unwrap();
            let remaining: Vec<_> = s.active_sequence().unwrap().video_tracks.iter().flat_map(|t| &t.items).filter(|c| c.item == owned).map(|c| c.id).collect();
            assert_eq!(remaining, vec![manual], "{group}: Clear/reapply must remove only panel-owned fragments");
            for id in moved {
                assert!(s.active_sequence().unwrap().find_item(id).is_some());
            }
            let cleared = s.project.clone();
            s.undo().unwrap();
            assert_eq!(s.project, edited);
            s.redo().unwrap();
            assert_eq!(s.project, cleared);
        }
    }
}

#[test]
fn synchronize_malformed_receipt_rolls_back_project_selection_revision_and_history() {
    for document in ["{", "[]"] {
        let (mut s, reference, _, _, _, _) = fixture("sidebar");
        let sequence = s.state.active_sequence.unwrap();
        s.edit("Malformed receipt", |p, _| {
            p.podcast_episodes.get_mut(&sequence).unwrap().documents.insert("native-panel-media.json".into(), document.into());
            Ok(())
        })
        .unwrap();
        let before = s.project.clone();
        let state = serde_json::to_value(&s.state).unwrap();
        let revision = s.revision;
        let history = (s.history.undo.len(), s.history.redo.len());
        assert!(s.execute("clip.synchronize", json!({"method":"in","reference":reference.0})).is_err());
        assert_eq!(s.project, before);
        assert_eq!(serde_json::to_value(&s.state).unwrap(), state);
        assert_eq!(s.revision, revision);
        assert_eq!((s.history.undo.len(), s.history.redo.len()), history);
    }
}

#[test]
fn synchronize_zero_move_does_not_read_receipts_or_create_history() {
    let (mut s, reference, moved, _, _, _) = fixture("captions");
    let sequence = s.state.active_sequence.unwrap();
    s.edit("Already aligned with malformed receipt", |p, _| {
        for id in moved {
            p.sequence_mut(sequence).unwrap().find_item_mut(id).unwrap().1.start = seconds(3.0);
        }
        p.podcast_episodes.get_mut(&sequence).unwrap().documents.insert("native-panel-media.json".into(), "{".into());
        Ok(())
    })
    .unwrap();
    let before = s.project.clone();
    let state = serde_json::to_value(&s.state).unwrap();
    let revision = s.revision;
    let history = (s.history.undo.len(), s.history.redo.len());
    assert_eq!(s.execute("clip.synchronize", json!({"method":"in","reference":reference.0})).unwrap()["moved"], 0);
    assert_eq!(s.project, before);
    assert_eq!(serde_json::to_value(&s.state).unwrap(), state);
    assert_eq!(s.revision, revision);
    assert_eq!((s.history.undo.len(), s.history.redo.len()), history);
}

#[test]
fn synchronize_without_panel_receipts_keeps_native_alignment_selection_and_history() {
    let (mut s, reference, moved, _, _, _) = fixture("captions");
    let sequence = s.state.active_sequence.unwrap();
    s.edit("Remove episode receipts", |p, _| {
        p.podcast_episodes.remove(&sequence);
        Ok(())
    })
    .unwrap();
    let before = s.project.clone();
    let history = s.history.undo.len();
    assert_eq!(s.execute("clip.synchronize", json!({"method":"in","reference":reference.0})).unwrap()["moved"], 1);
    assert_eq!(s.state.selection, moved);
    for id in moved {
        assert_eq!(s.active_sequence().unwrap().find_item(id).unwrap().1.start, seconds(3.0));
    }
    assert_eq!(s.history.undo.len(), history + 1);
    let edited = s.project.clone();
    assert_eq!(s.undo().unwrap(), "Synchronize (in)");
    assert_eq!(s.project, before);
    s.redo().unwrap();
    assert_eq!(s.project, edited);
}

#[test]
fn synchronize_locked_destination_rolls_back_project_state_and_history() {
    let (mut s, reference, _, _, _, target) = fixture("sidebar");
    let sequence = s.state.active_sequence.unwrap();
    s.edit("Lock destination", |p, _| {
        p.sequence_mut(sequence).unwrap().track_mut(target).unwrap().locked = true;
        Ok(())
    })
    .unwrap();
    let before = s.project.clone();
    let state = serde_json::to_value(&s.state).unwrap();
    let revision = s.revision;
    let history = (s.history.undo.len(), s.history.redo.len());
    assert!(s.execute("clip.synchronize", json!({"method":"in","reference":reference.0})).is_err());
    assert_eq!(s.project, before);
    assert_eq!(serde_json::to_value(&s.state).unwrap(), state);
    assert_eq!(s.revision, revision);
    assert_eq!((s.history.undo.len(), s.history.redo.len()), history);
}
