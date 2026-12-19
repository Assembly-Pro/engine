use assembly_engine::{Services, Session};
use assembly_media::{Generator, generators::GeneratorSource};
use assembly_project::{ClipId, ItemId, Track, TrackId, TrackKind};
use assembly_time::{FrameRate, Tick};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};

const NUDGES: [&str; 6] =
    ["timeline.nudgeLeft", "timeline.nudgeRight", "timeline.nudgeLeft5", "timeline.nudgeRight5", "timeline.nudgeUp", "timeline.nudgeDown"];

struct Files(BTreeMap<String, Vec<u8>>);
impl Services for Files {
    fn read_file(&self, path: &str) -> std::io::Result<Vec<u8>> {
        self.0.get(path).cloned().ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound))
    }
    fn write_file(&self, _: &str, _: &[u8]) -> std::io::Result<()> {
        panic!("Keyboard edits must not write into the episode package");
    }
}

fn fixture(group: &str, command: &str) -> (Session, ClipId, ClipId, ItemId, TrackId) {
    let mut files = BTreeMap::from([
        (
            "/episode/edits.json".into(),
            serde_json::to_vec(&json!({"version":2,"episode":{"id":"nudge","title":"Nudge regression","durationSeconds":10},"edits":[]})).unwrap(),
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
        name.ends_with(".camera").then(|| {
            Ok(Arc::new(GeneratorSource::new(Generator::BarsAndTone, 640, 360, FrameRate::FPS_25, Tick::from_seconds_f64(10.0)))
                as assembly_media::SharedSource)
        })
    });
    s.execute("podcast.episode.import", json!({"path":"/episode","media":"/episode/recording.camera"})).unwrap();
    s.execute("podcast.episode.placePanelMedia", json!({"group":group,"overlays":[{"id":"one","start":2,"end":8,"assetPath":"/episode/old.png"}]})).unwrap();
    let receipt = s.execute("podcast.episode.panelInspect", json!({})).unwrap()["documents"]["native-panel-media.json"][group][0].clone();
    let owned = ItemId(receipt["item"].as_u64().unwrap());
    let parent = ClipId(receipt["clip"].as_u64().unwrap());
    let sequence = s.state.active_sequence.unwrap();
    let target = s.active_sequence().unwrap().find_item(parent).unwrap().0;
    let frame = s.sequence_rate().frame_duration();
    let (manual, stationary) = s
        .edit("Unrelated same-media clips", |p, _| {
            let manual = ClipId(p.alloc_id());
            let stationary = ClipId(p.alloc_id());
            let source = TrackId(p.alloc_id());
            let q = p.sequence_mut(sequence).unwrap();
            let mut item = q.find_item(parent).unwrap().1.clone();
            item.id = manual;
            item.source_in = Tick::ZERO;
            item.link = None;
            let vertical = command.ends_with("Up") || command.ends_with("Down");
            item.start = if vertical {
                Tick::from_seconds_f64(3.0)
            } else if command.contains("Left") {
                Tick::from_seconds_f64(8.0)
            } else {
                Tick::from_seconds_f64(2.0) - frame
            };
            item.duration = if vertical { Tick::from_seconds_f64(1.0) } else { frame };
            if vertical {
                let index = q.video_tracks.iter().position(|t| t.id == target).unwrap();
                let mut track = Track::new(source, TrackKind::Video, "Manual overlay".into());
                track.items.push(item.clone());
                q.video_tracks.insert(if command.ends_with("Up") { index } else { index + 1 }, track);
            } else {
                q.track_mut(target).unwrap().items.push(item.clone());
            }
            item.id = stationary;
            item.start = Tick::from_seconds_f64(9.0);
            item.duration = frame;
            q.track_mut(target).unwrap().items.push(item);
            q.track_mut(target).unwrap().items.sort_by_key(|c| c.start);
            Ok((manual, stationary))
        })
        .unwrap();
    s.state.selection = vec![manual];
    (s, manual, stationary, owned, target)
}

#[test]
fn keyboard_nudges_retain_exact_panel_descendants_through_reopen_clear_and_reapply() {
    for group in ["captions", "sidebar", "gfx"] {
        for command in NUDGES {
            for replace in [false, true] {
                let (mut s, manual, stationary, owned, target) = fixture(group, command);
                let frame = s.sequence_rate().frame_duration();
                let start = s.active_sequence().unwrap().find_item(manual).unwrap().1.start;
                let delta = if command.contains("Left") { -frame } else { frame };
                let delta = if command.ends_with('5') { Tick(delta.0 * 5) } else { delta };
                let before = s.project.clone();
                let history = s.history.undo.len();
                let result = s.execute(command, json!({})).unwrap();
                assert_eq!(s.state.selection, vec![manual], "{command}");
                let (track, moved) = s.active_sequence().unwrap().find_item(manual).unwrap();
                assert_eq!(track, target);
                if command.ends_with("Up") || command.ends_with("Down") {
                    assert_eq!(result, json!({"moved":1}));
                    assert_eq!(moved.start, start);
                } else {
                    assert_eq!(result, json!({"delta":delta.0}));
                    assert_eq!(moved.start, start + delta);
                }
                let expected_fragments = if command.ends_with('5') || command.ends_with("Up") || command.ends_with("Down") { 2 } else { 1 };
                let descendants: Vec<_> = s
                    .active_sequence()
                    .unwrap()
                    .video_tracks
                    .iter()
                    .flat_map(|t| &t.items)
                    .filter(|c| c.item == owned && c.id != manual && c.id != stationary)
                    .map(|c| c.id.0)
                    .collect();
                assert_eq!(descendants.len(), expected_fragments, "{group} {command}: exercise an overwrite split");
                let receipt = s.execute("podcast.episode.panelInspect", json!({})).unwrap()["documents"]["native-panel-media.json"][group][0].clone();
                let tracked: Vec<_> =
                    receipt["clip"].as_u64().into_iter().chain(receipt["children"].as_array().into_iter().flatten().filter_map(Value::as_u64)).collect();
                assert!(descendants.iter().all(|id| tracked.contains(id)), "{group} {command}: every split descendant needs an exact receipt");
                assert!(!tracked.contains(&manual.0) && !tracked.contains(&stationary.0));
                let edited = s.project.clone();
                assert_eq!(s.history.undo.len(), history + 1);
                assert_eq!(s.history.undo.last().unwrap().0, "Nudge");
                s.undo().unwrap();
                assert_eq!(s.project, before);
                assert_eq!(s.state.selection, vec![manual]);
                s.redo().unwrap();
                assert_eq!(s.project, edited);
                assert_eq!(s.state.selection, vec![manual]);
                s.project = Arc::new(assembly_format::decode(&assembly_format::encode(&edited, true).unwrap()).unwrap().project);
                let overlays = if replace { json!([{"id":"one","start":2,"end":8,"assetPath":"/episode/new.png"}]) } else { json!([]) };
                s.execute("podcast.episode.placePanelMedia", json!({"group":group,"overlays":overlays})).unwrap();
                let mut remaining: Vec<_> =
                    s.active_sequence().unwrap().video_tracks.iter().flat_map(|t| &t.items).filter(|c| c.item == owned).map(|c| c.id).collect();
                remaining.sort();
                assert_eq!(remaining, vec![manual, stationary], "{group} {command}: Clear/reapply removes only panel-owned fragments");
                let cleared = s.project.clone();
                s.undo().unwrap();
                assert_eq!(s.project, edited);
                s.redo().unwrap();
                assert_eq!(s.project, cleared);
            }
        }
    }
}

#[test]
fn keyboard_nudge_malformed_receipts_roll_back_sequence_state_and_history() {
    for command in ["timeline.nudgeLeft5", "timeline.nudgeRight5", "timeline.nudgeUp", "timeline.nudgeDown"] {
        for document in ["{", "[]"] {
            let (mut s, _, _, _, _) = fixture("sidebar", command);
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
            assert!(s.execute(command, json!({})).is_err(), "{command}: malformed receipts must fail atomically");
            assert_eq!(s.project, before);
            assert_eq!(serde_json::to_value(&s.state).unwrap(), state);
            assert_eq!(s.revision, revision);
            assert_eq!((s.history.undo.len(), s.history.redo.len()), history);
        }
    }
}

#[test]
fn keyboard_nudge_at_sequence_start_is_still_a_zero_delta_without_an_undo_step() {
    for command in ["timeline.nudgeLeft", "timeline.nudgeLeft5"] {
        let (mut s, _, _, _, _) = fixture("captions", command);
        let sequence = s.state.active_sequence.unwrap();
        let original = s.active_sequence().unwrap().video_tracks[0].items[0].id;
        s.state.selection = vec![original];
        s.edit("Malformed receipt", |p, _| {
            p.podcast_episodes.get_mut(&sequence).unwrap().documents.insert("native-panel-media.json".into(), "{".into());
            Ok(())
        })
        .unwrap();
        let before = s.project.clone();
        let state = serde_json::to_value(&s.state).unwrap();
        let revision = s.revision;
        let history = (s.history.undo.len(), s.history.redo.len());
        assert_eq!(s.execute(command, json!({})).unwrap(), json!({"delta":0}));
        assert_eq!(s.project, before);
        assert_eq!(serde_json::to_value(&s.state).unwrap(), state);
        assert_eq!(s.revision, revision);
        assert_eq!((s.history.undo.len(), s.history.redo.len()), history);
    }
}
