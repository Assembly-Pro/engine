//! SRC-012 / TL-027: per-channel source patching. A source edited in as several audio clips
//! (Modify ▸ Audio Channels) sends each clip to its own patched track, or skips it when that
//! channel is unpatched; on a plain sequence and on a podcast-episode sequence.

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
        Ok(())
    }
}

/// (clip source channels, track index) of every audio clip starting at `at`.
fn audio_at(s: &Session, at: Tick) -> Vec<(Vec<u16>, usize)> {
    let q = s.active_sequence().unwrap();
    let mut out: Vec<_> =
        q.audio_tracks.iter().enumerate().flat_map(|(k, t)| t.items.iter().filter(|i| i.start == at).map(move |i| (i.source_channels.clone(), k))).collect();
    out.sort_by_key(|x| x.1);
    out
}

fn patch_channels_and_edit(s: &mut Session, item: ItemId) {
    s.execute("project.select", json!({"items": [item.0]})).unwrap();
    let r = s.execute("clip.audioChannels", json!({"format": "mono"})).unwrap();
    assert_eq!(r["items"][0]["clips"], json!([[0], [1]]), "the test source has two channels");
    s.execute("sequence.addTracks", json!({"video": 0, "audio": 2})).unwrap();
    s.state.source_item = Some(item);
    let a = |s: &Session, k: usize| s.active_sequence().unwrap().audio_tracks[k].id.0;

    // channel 2 → A3 (channel 1 stays on A1)
    let a4 = a(s, 2);
    s.execute("timeline.setTargeting", json!({"track": a4, "sourcePatch": true, "channel": 2})).unwrap();
    let at = s.sequence_rate().snap_nearest(Tick::from_seconds_f64(30.0));
    s.set_playhead(at);
    s.execute("source.overwrite", json!({})).unwrap();
    assert_eq!(audio_at(s, at), vec![(vec![0], 0), (vec![1], 2)], "one audio clip per channel, each on its patched track");
    let ids: Vec<_> = s.active_sequence().unwrap().audio_tracks.iter().flat_map(|t| t.items.iter().filter(|i| i.start == at).map(|i| i.link)).collect();
    assert!(ids.iter().all(|l| l.is_some() && *l == ids[0]), "the channel clips stay linked");
    s.execute("edit.undo", json!({})).unwrap();
    assert!(audio_at(s, at).is_empty());
    s.execute("edit.redo", json!({})).unwrap();
    assert_eq!(audio_at(s, at).len(), 2);

    // channel 1 off: only channel 2 is edited in
    let a1 = a(s, 0);
    s.execute("timeline.setTargeting", json!({"track": a1, "sourcePatch": false, "channel": 1})).unwrap();
    let at2 = s.sequence_rate().snap_nearest(Tick::from_seconds_f64(40.0));
    s.set_playhead(at2);
    s.execute("source.overwrite", json!({})).unwrap();
    assert_eq!(audio_at(s, at2), vec![(vec![1], 2)]);

    // moving channel 1 onto channel 2's track swaps them
    s.execute("timeline.setTargeting", json!({"track": a1, "sourcePatch": true, "channel": 1})).unwrap();
    s.execute("timeline.setTargeting", json!({"track": a4, "sourcePatch": true, "channel": 1})).unwrap();
    let tg = s.targeting();
    assert_eq!((tg.audio_dest.map(|t| t.0), tg.audio_channel_dests.first().copied().flatten().map(|t| t.0)), (Some(a4), Some(a1)));
}

#[test]
fn per_channel_source_patching_on_a_plain_sequence() {
    let mut s = Session::default();
    let item = ItemId(s.execute("file.newBarsAndTone", json!({"seconds": 60})).unwrap()["item"].as_u64().unwrap());
    s.execute("file.newSequenceFromClip", json!({"items": [item.0]})).unwrap();
    patch_channels_and_edit(&mut s, item);
}

#[test]
fn per_channel_source_patching_on_a_podcast_episode_sequence() {
    let files = BTreeMap::from([
        (
            "/episode/edits.json".into(),
            serde_json::to_vec(&json!({"version":2,"episode":{"id":"patch","title":"Patch","durationSeconds":60},"edits":[]})).unwrap(),
        ),
        ("/episode/transcript.json".into(), br#"{"words":[]}"#.to_vec()),
        ("/episode/recording.camera".into(), vec![1]),
    ]);
    let mut s = Session::new(Arc::new(Files(files)));
    s.media.register_opener(|name, _| {
        name.ends_with(".camera").then(|| {
            Ok(Arc::new(GeneratorSource::new(Generator::BarsAndTone, 640, 360, FrameRate::FPS_25, Tick::from_seconds_f64(60.0)))
                as assembly_media::SharedSource)
        })
    });
    s.execute("podcast.episode.import", json!({"path":"/episode","media":"/episode/recording.camera"})).unwrap();
    let seq = s.state.active_sequence.unwrap();
    assert!(s.project.podcast_episodes.contains_key(&seq), "an episode sequence");
    let item = s.project.items.values().find(|i| i.as_media().is_some_and(|_| i.has_audio())).map(|i| i.id).unwrap();
    s.execute("podcast.episode.placePanelMedia", json!({"group":"broll","overlays":[]})).ok();
    assert!(s.project.podcast_episodes[&seq].documents.contains_key("native-panel-media.json"), "edits take the podcast lineage path");
    patch_channels_and_edit(&mut s, item);
}
