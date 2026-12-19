//! Scene Edit Detection on generated footage with known cut points: a movie made with our own
//! ProRes encoder from two demo scenes (no ffmpeg needed), and an H.264 file that ffmpeg (fixture
//! generator only) builds from three lavfi sources.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use assembly_media::generators::GeneratorSource;
use assembly_media::{DemoScene, Generator, MediaSource};
use assembly_project::{ClipId, ItemId, ItemKind, Label, MediaClip, MediaRef, PodcastEpisode, Project, SequenceSettings, Track, TrackId, TrackKind};
use assembly_time::{FrameRate, Tick, TimeRange};
use serde_json::json;

use crate::Session;
use crate::media_test_util::{session_with, tmp_dir};

/// Write a 24 fps ProRes movie of demo scenes played one after the other: `shots` = (scene,
/// frames). The cuts are at the running sums of the frame counts.
fn make_cut_movie(path: &Path, shots: &[(DemoScene, i64)], w: u32, h: u32) {
    let rate = FrameRate::FPS_24;
    let mut p = Project::new("fixture");
    let seq = p.new_sequence("s", SequenceSettings { width: w, height: h, frame_rate: rate, ..Default::default() }, 1, 1, None);
    let mut sources: Vec<(ItemId, assembly_media::SharedSource)> = Vec::new();
    let mut at = Tick::ZERO;
    for (k, (scene, frames)) in shots.iter().enumerate() {
        let dur = rate.tick_of(*frames);
        // each shot starts at a different point of its scene
        let src = GeneratorSource::new(Generator::Demo(*scene), w, h, rate, rate.tick_of(200));
        let clip = MediaClip {
            media: MediaRef::Generator(Generator::Demo(*scene)),
            info: src.info().clone(),
            interpret: Default::default(),
            mark_in: None,
            mark_out: None,
            markers: vec![],
            offline: false,
            proxy: None,
            identity: None,
        };
        let item = p.add_item(&format!("shot{k}"), Label::Iris, ItemKind::Media(clip), None);
        let mut v = p.make_track_item(item, TrackKind::Video, at, TimeRange::new(rate.tick_of(10 * k as i64), dur), rate).unwrap();
        for e in &mut v.effects {
            assembly_project::resolve_auto_points(e, (w, h), (w, h));
        }
        p.sequence_mut(seq).unwrap().video_tracks[0].items.push(v);
        sources.push((item, Arc::new(src)));
        at += dur;
    }
    let settings = assembly_export::ExportSettings { format: assembly_export::Format::ProRes, path: path.to_string_lossy().into_owned(), ..Default::default() };
    let provider = move |id: ItemId| sources.iter().find(|(i, _)| *i == id).map(|(_, s)| s.clone());
    assembly_export::export(&Arc::new(p), seq, &settings, &provider, &Default::default()).unwrap();
}

fn select_v1(s: &mut Session) -> assembly_project::ClipId {
    let c = s.active_sequence().unwrap().video_tracks[0].items[0].id;
    s.execute("timeline.select", json!({"clips": [c.0]})).unwrap();
    c
}

#[test]
fn detects_cuts_in_our_own_render_and_applies_cuts_markers_and_subclips() {
    let dir = tmp_dir("scene-own");
    let path = dir.join("cuts.mov");
    // Ocean Sunset 20 frames, City Night 16, Forest 14: cuts at frames 20 and 36
    make_cut_movie(&path, &[(DemoScene::OceanSunset, 20), (DemoScene::CityNight, 16), (DemoScene::Forest, 14)], 160, 90);
    let (mut s, items, _) = session_with(&[&path]);
    let rate = s.sequence_rate();
    assert!(!s.is_enabled("clip.sceneEditDetection"), "nothing selected");
    select_v1(&mut s);
    assert!(s.is_enabled("clip.sceneEditDetection"));
    let n_undo = s.history.undo.len();
    let r = s.execute("clip.sceneEditDetection", json!({"wait": true, "applyCuts": true, "generateMarkers": true, "createSubclips": true})).unwrap();
    assert_eq!(r["clips"][0]["cuts"], json!([rate.tick_of(20).0, rate.tick_of(36).0]), "{r}");
    assert_eq!(s.history.undo.len(), n_undo + 1, "one undo step");
    assert_eq!(s.history.undo.last().unwrap().0, "Scene Edit Detection");
    // cuts: V1 and the linked A1 are in three pieces
    let q = s.active_sequence().unwrap();
    let starts: Vec<Tick> = q.video_tracks[0].items.iter().map(|i| i.start).collect();
    assert_eq!(starts, vec![Tick::ZERO, rate.tick_of(20), rate.tick_of(36)]);
    q.check().unwrap();
    // markers on the master clip, in media time
    let m = s.project.item(items[0]).unwrap().as_media().unwrap();
    assert_eq!(m.markers.iter().map(|x| x.start).collect::<Vec<_>>(), vec![rate.tick_of(20), rate.tick_of(36)]);
    // one subclip per shot in a "<clip> Scenes" bin
    let subs: Vec<TimeRange> = s
        .project
        .items
        .values()
        .filter_map(|i| match &i.kind {
            ItemKind::Subclip { parent, range, .. } if *parent == items[0] => Some(*range),
            _ => None,
        })
        .collect();
    assert_eq!(
        subs,
        vec![
            TimeRange::new(Tick::ZERO, rate.tick_of(20)),
            TimeRange::new(rate.tick_of(20), rate.tick_of(16)),
            TimeRange::new(rate.tick_of(36), rate.tick_of(14))
        ]
    );
    assert!(s.project.root.children.iter().any(|c| matches!(c, assembly_project::BinEntry::Bin(b) if b.name == "cuts.mov Scenes" && b.children.len() == 3)));
    // undo restores everything
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.active_sequence().unwrap().video_tracks[0].items.len(), 1);
    assert!(s.project.item(items[0]).unwrap().as_media().unwrap().markers.is_empty());
    assert!(!s.project.items.values().any(|i| matches!(i.kind, ItemKind::Subclip { .. })));
    // sensitivity 0 still finds these hard cuts; nothing chosen to do is an error
    select_v1(&mut s);
    let r = s.execute("clip.sceneEditDetection", json!({"wait": true, "applyCuts": false, "generateMarkers": true, "sensitivity": 0})).unwrap();
    assert_eq!(r["clips"][0]["cuts"].as_array().unwrap().len(), 2);
    assert!(s.execute("clip.sceneEditDetection", json!({"applyCuts": false})).is_err());
}

#[test]
fn background_job_reports_progress_and_cancel_changes_nothing() {
    let dir = tmp_dir("scene-job");
    let path = dir.join("job.mov");
    make_cut_movie(&path, &[(DemoScene::Dunes, 18), (DemoScene::Plasma, 18)], 128, 72);
    let (mut s, _, _) = session_with(&[&path]);
    select_v1(&mut s);
    let r = s.execute("clip.sceneEditDetection", json!({})).unwrap();
    let job = r["job"].as_u64().unwrap();
    let t0 = std::time::Instant::now();
    loop {
        s.poll_persistence();
        let j = s.execute("jobs.list", json!({})).unwrap();
        let j = j.as_array().unwrap().iter().find(|x| x["id"] == job).unwrap().clone();
        if j["finished"] == true && s.scene_jobs.is_empty() {
            assert_eq!(j["total"], 36);
            assert_eq!(j["done"], 36);
            break;
        }
        assert!(t0.elapsed().as_secs() < 120, "job never finished");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(s.active_sequence().unwrap().video_tracks[0].items.len(), 2, "cut applied when the job finished");
    // a cancelled job leaves the project alone
    s.execute("edit.undo", json!({})).unwrap();
    select_v1(&mut s);
    let rev = s.revision;
    let r = s.execute("clip.sceneEditDetection", json!({})).unwrap();
    s.execute("jobs.cancel", json!({"job": r["job"]})).unwrap();
    let t0 = std::time::Instant::now();
    while !s.scene_jobs.is_empty() {
        s.poll_persistence();
        assert!(t0.elapsed().as_secs() < 120);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(s.revision, rev);
    assert_eq!(s.active_sequence().unwrap().video_tracks[0].items.len(), 1);
}

fn ffmpeg_fixture() -> Option<PathBuf> {
    let ffmpeg = assembly_testkit::oracle::ffmpeg_or_skip("scene_detect")?;
    let out = assembly_testkit::fixtures_dir("engine/scene").join("three_shots.mp4");
    assembly_testkit::fixtures::generate(&out, |tmp| {
        std::process::Command::new(&ffmpeg)
            .args(["-y", "-loglevel", "error"])
            .args(["-f", "lavfi", "-i", "testsrc2=size=192x108:rate=24:duration=1"])
            .args(["-f", "lavfi", "-i", "smptebars=size=192x108:rate=24:duration=1.5"])
            .args(["-t", "1", "-f", "lavfi", "-i", "mandelbrot=size=192x108:rate=24"])
            .args(["-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=3.5"])
            .args(["-filter_complex", "[0:v][1:v][2:v]concat=n=3:v=1:a=0,format=yuv420p[v]", "-map", "[v]", "-map", "3:a"])
            .args(["-c:v", "libx264", "-preset", "fast", "-g", "30", "-c:a", "aac", "-shortest"])
            .arg(tmp)
            .status()
            .is_ok_and(|s| s.success())
    })
}

/// ffmpeg-made H.264 + AAC: testsrc2 (24 frames), SMPTE bars (36), Mandelbrot zoom (24). The cuts
/// are at frames 24 and 60; the moving test pattern and the zoom don't trigger.
#[test]
fn detects_the_cuts_of_an_ffmpeg_concat_and_cuts_linked_audio() {
    let Some(src) = ffmpeg_fixture() else { return };
    let dir = tmp_dir("scene-ff");
    let media = dir.join("three_shots.mp4");
    std::fs::copy(&src, &media).unwrap();
    let (mut s, _, _) = session_with(&[&media]);
    let rate = s.sequence_rate();
    assert_eq!(rate, FrameRate::FPS_24);
    // link the V1 / A1 pair, as an edit from the Source monitor would
    let mut p = (*s.project).clone();
    let seq = s.state.active_sequence.unwrap();
    let q = p.sequence_mut(seq).unwrap();
    q.video_tracks[0].items[0].link = Some(7777);
    q.audio_tracks[0].items[0].link = Some(7777);
    s.project = Arc::new(p);
    select_v1(&mut s);
    for sensitivity in [20.0, 50.0, 80.0] {
        let r = s.execute("clip.sceneEditDetection", json!({"wait": true, "applyCuts": false, "generateMarkers": true, "sensitivity": sensitivity})).unwrap();
        assert_eq!(r["clips"][0]["cuts"], json!([rate.tick_of(24).0, rate.tick_of(60).0]), "sensitivity {sensitivity}: {r}");
        s.execute("edit.undo", json!({})).unwrap();
    }
    s.execute("clip.sceneEditDetection", json!({"wait": true})).unwrap();
    let q = s.active_sequence().unwrap();
    let v: Vec<Tick> = q.video_tracks[0].items.iter().map(|i| i.start).collect();
    let a: Vec<Tick> = q.audio_tracks[0].items.iter().map(|i| i.start).collect();
    assert_eq!(v, vec![Tick::ZERO, rate.tick_of(24), rate.tick_of(60)]);
    assert_eq!(a, v, "linked audio is cut too");
    // each piece keeps a link to its partner
    for (x, y) in q.video_tracks[0].items.iter().zip(&q.audio_tracks[0].items) {
        assert!(x.link.is_some() && x.link == y.link);
    }
}

fn panel_scene_fixture(path: &Path, group: &str) -> (Session, ItemId, ClipId, ClipId, ClipId) {
    let (mut s, items, seq) = session_with(&[path]);
    let mut p = (*s.project).clone();
    let pip_id = ClipId(p.alloc_id());
    let manual_id = ClipId(p.alloc_id());
    let pip_track = TrackId(p.alloc_id());
    let manual_track = TrackId(p.alloc_id());
    let q = p.sequence_mut(seq).unwrap();
    let root = q.video_tracks[0].items[0].id;
    q.video_tracks[0].items[0].link = Some(7777);
    q.audio_tracks[0].items[0].link = Some(7777);
    let mut pip = q.video_tracks[0].items[0].clone();
    pip.id = pip_id;
    let mut manual = pip.clone();
    manual.id = manual_id;
    manual.link = None;
    let mut track = Track::new(pip_track, TrackKind::Video, "Owned PIP".into());
    track.items.push(pip);
    q.video_tracks.push(track);
    let mut track = Track::new(manual_track, TrackKind::Video, "Unrelated same-media clip".into());
    track.items.push(manual);
    q.video_tracks.push(track);
    p.podcast_episodes.insert(
        seq,
        PodcastEpisode {
            package_path: path.to_string_lossy().into_owned(),
            media_path: path.to_string_lossy().into_owned(),
            documents: [(
                "native-panel-media.json".into(),
                json!({group:[{"id":"one","clip":root.0,"item":items[0].0,"children":[pip_id.0]}]}).to_string().into(),
            )]
            .into(),
            warnings: vec![],
            cut_review: Default::default(),
            source_sequence: None,
            applied_cuts: vec![],
            sources: vec![],
            applied_decisions: vec![],
        },
    );
    s.project = Arc::new(p);
    s.state.selection = vec![root];
    (s, seq, root, pip_id, manual_id)
}

fn scene_receipts(s: &Session, seq: ItemId) -> serde_json::Value {
    serde_json::from_str(&s.project.podcast_episodes[&seq].documents["native-panel-media.json"]).unwrap()
}

#[test]
fn animated_panel_scene_detection_clear_removes_every_numbered_png_fragment() {
    let dir = tmp_dir("scene-panel-animation");
    let movie = dir.join("cuts.mov");
    make_cut_movie(&movie, &[(DemoScene::OceanSunset, 20), (DemoScene::CityNight, 16), (DemoScene::Forest, 14)], 160, 90);
    for frame in 0..50 {
        let color = if frame < 20 {
            [240, 20, 20, 255]
        } else if frame < 36 {
            [20, 240, 20, 255]
        } else {
            [20, 20, 240, 255]
        };
        image::RgbaImage::from_pixel(160, 90, image::Rgba(color)).save(dir.join(format!("frame-{frame:07}.png"))).unwrap();
    }
    for group in ["captions", "gfx"] {
        let (mut s, seq, _, _, _) = panel_scene_fixture(&movie, group);
        s.execute(
            "podcast.episode.placePanelMedia",
            json!({"group":group,"overlays":[{"id":"animated","start":0,"end":50.0/24.0,"assetPath":dir.join("frame-0000000.png").to_string_lossy(),"imageSequence":true,"fps":24}]}),
        )
        .unwrap();
        let receipt = scene_receipts(&s, seq)[group][0].clone();
        let clip = ClipId(receipt["clip"].as_u64().unwrap());
        let item = ItemId(receipt["item"].as_u64().unwrap());
        s.state.selection = vec![clip];
        let before = s.project.clone();
        let history = s.history.undo.len();
        let r = s.execute("clip.sceneEditDetection", json!({"wait":true})).unwrap();
        assert_eq!(r["clips"][0]["cuts"], json!([FrameRate::FPS_24.tick_of(20).0, FrameRate::FPS_24.tick_of(36).0]));
        assert_eq!(s.history.undo.len(), history + 1);
        assert_eq!(scene_receipts(&s, seq)[group][0]["children"].as_array().unwrap().len(), 2);
        let after = s.project.clone();
        s.undo().unwrap();
        assert_eq!(s.project, before);
        s.redo().unwrap();
        assert_eq!(s.project, after);
        s.execute("podcast.episode.placePanelMedia", json!({"group":group,"overlays":[]})).unwrap();
        assert!(
            !s.project.sequence(seq).unwrap().video_tracks.iter().flat_map(|t| &t.items).any(|c| c.item == item),
            "{group}: every animation fragment clears"
        );
    }
}

#[test]
fn panel_scene_detection_clear_reapply_keeps_exact_video_and_pip_lineage() {
    let dir = tmp_dir("scene-panel");
    let path = dir.join("cuts.mov");
    make_cut_movie(&path, &[(DemoScene::OceanSunset, 20), (DemoScene::CityNight, 16), (DemoScene::Forest, 14)], 160, 90);
    for group in ["captions", "gfx", "broll"] {
        for replace in [false, true] {
            let (mut s, seq, root, pip, manual) = panel_scene_fixture(&path, group);
            let before = s.project.clone();
            let selection = s.state.selection.clone();
            let history = s.history.undo.len();
            // Analyse the owned child directly for the PIP case.
            if group == "broll" {
                s.state.selection = vec![pip];
            }
            s.execute("clip.sceneEditDetection", json!({"wait":true})).unwrap();
            assert_eq!(s.history.undo.len(), history + 1, "Cuts and receipt updates share one Undo");
            let q = s.project.sequence(seq).unwrap();
            assert_eq!(q.video_tracks[0].items.len(), 3);
            assert_eq!(q.video_tracks[1].items.len(), 3);
            assert_eq!(q.audio_tracks[0].items.len(), 3, "Linked audio still splits");
            assert_eq!(q.video_tracks[2].items.len(), 1, "Unlinked same-media placement is untouched");
            let expected: std::collections::BTreeSet<_> = q.video_tracks[..2].iter().flat_map(|t| &t.items).filter(|c| c.id != root).map(|c| c.id.0).collect();
            let receipt = &scene_receipts(&s, seq)[group][0];
            let actual: std::collections::BTreeSet<_> = receipt["children"].as_array().unwrap().iter().map(|c| c.as_u64().unwrap()).collect();
            assert_eq!(actual, expected, "{group}: every owned split is retained, with no unrelated or audio clips");
            let after = s.project.clone();
            s.undo().unwrap();
            assert_eq!(s.project, before);
            s.redo().unwrap();
            assert_eq!(s.project, after);
            assert_eq!(s.state.selection, if group == "broll" { vec![pip] } else { selection });
            s.project = Arc::new(assembly_format::decode(&assembly_format::encode(&after, true).unwrap()).unwrap().project);
            assert_eq!(s.project, after, "Lineage survives reopen");
            let overlays = if replace { json!([{"id":"one","start":0,"end":2,"assetPath":path.to_string_lossy()}]) } else { json!([]) };
            let history = s.history.undo.len();
            s.execute("podcast.episode.placePanelMedia", json!({"group":group,"overlays":overlays})).unwrap();
            assert_eq!(s.history.undo.len(), history + 1);
            let q = s.project.sequence(seq).unwrap();
            for owned in expected.iter().copied().chain([root.0]) {
                assert!(q.find_item(ClipId(owned)).is_none(), "{group}: Clear/reapply removes owned fragment {owned}");
            }
            assert!(q.find_item(manual).is_some(), "Manual same-media placement survives Clear/reapply");
            let cleared = s.project.clone();
            s.undo().unwrap();
            assert_eq!(s.project, after);
            s.redo().unwrap();
            assert_eq!(s.project, cleared);
        }
    }
}

#[test]
fn panel_scene_completion_uses_analyzed_sequence_after_active_sequence_switch() {
    let dir = tmp_dir("scene-switch");
    let path = dir.join("cuts.mov");
    make_cut_movie(&path, &[(DemoScene::OceanSunset, 20), (DemoScene::CityNight, 20)], 160, 90);
    let (mut s, seq, root, _, _) = panel_scene_fixture(&path, "captions");
    let rate = s.sequence_rate();
    let media_item = s.project.sequence(seq).unwrap().find_item(root).unwrap().1.item;
    let mut p = (*s.project).clone();
    let other = p.new_sequence("Other sequence", SequenceSettings::default(), 1, 1, None);
    let other_snapshot = p.sequence(other).unwrap().clone();
    s.project = Arc::new(p);
    s.state.active_sequence = Some(other);
    s.state.selection.clear();
    let before = s.project.clone();
    let history = s.history.undo.len();
    // A completed asynchronous job captured `seq` before the user switched sequences.
    s.scene_jobs.push(super::PendingScene {
        job: 99,
        seq,
        apply: super::SceneApply { cuts: true, markers: true, subclips: true },
        results: Arc::new(std::sync::Mutex::new(Some(vec![super::ClipScenes {
            clip: root,
            name: "Owned animation".into(),
            media_item,
            media_range: TimeRange::new(Tick::ZERO, rate.tick_of(40)),
            cuts: vec![(rate.tick_of(20), rate.tick_of(20))],
        }]))),
    });
    super::poll(&mut s);
    assert!(s.scene_jobs.is_empty());
    assert_eq!(s.state.active_sequence, Some(other));
    assert!(s.state.selection.is_empty());
    assert_eq!(s.project.sequence(other).unwrap(), &other_snapshot);
    assert_eq!(s.history.undo.len(), history + 1);
    assert_eq!(
        scene_receipts(&s, seq)["captions"][0]["children"].as_array().unwrap().len(),
        3,
        "Existing PIP and both new video fragments belong to the analyzed sequence"
    );
    assert_eq!(s.project.item(media_item).unwrap().as_media().unwrap().markers.len(), 1);
    assert_eq!(s.project.items.values().filter(|i| matches!(i.kind, ItemKind::Subclip { .. })).count(), 2);
    let after = s.project.clone();
    s.undo().unwrap();
    assert_eq!(s.project, before);
    s.redo().unwrap();
    assert_eq!(s.project, after);
}

#[test]
fn invalid_panel_scene_receipt_rolls_back_cuts_markers_subclips_and_history() {
    let dir = tmp_dir("scene-invalid");
    let path = dir.join("cuts.mov");
    make_cut_movie(&path, &[(DemoScene::OceanSunset, 20), (DemoScene::CityNight, 20)], 160, 90);
    let (mut s, seq, root, _, _) = panel_scene_fixture(&path, "captions");
    let rate = s.sequence_rate();
    let media_item = s.project.sequence(seq).unwrap().find_item(root).unwrap().1.item;
    let mut p = (*s.project).clone();
    p.podcast_episodes.get_mut(&seq).unwrap().documents.insert("native-panel-media.json".into(), "invalid JSON".into());
    s.project = Arc::new(p);
    let before = s.project.clone();
    let history = s.history.undo.len();
    let revision = s.revision;
    let selection = s.state.selection.clone();
    let result = super::apply_results(
        &mut s,
        seq,
        super::SceneApply { cuts: true, markers: true, subclips: true },
        vec![super::ClipScenes {
            clip: root,
            name: "Owned animation".into(),
            media_item,
            media_range: TimeRange::new(Tick::ZERO, rate.tick_of(40)),
            cuts: vec![(rate.tick_of(20), rate.tick_of(20))],
        }],
    );
    assert!(result.is_err(), "Invalid receipt must reject the atomic completion");
    assert_eq!(s.project, before);
    assert_eq!(s.history.undo.len(), history);
    assert_eq!(s.revision, revision);
    assert_eq!(s.state.selection, selection);
}
