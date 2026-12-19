//! Offline media and relinking end to end: moved media opens offline (the slate renders),
//! relinking one file finds the others by folder remap, fingerprint mismatches are refused,
//! Make Offline, folder search and undo.

use assembly_media::DemoScene;
use assembly_project::ItemId;
use assembly_render::offline::{OfflineReason, slate_rgba8};
use serde_json::json;

use crate::Session;
use crate::media_test_util::{frame_rgba, make_movie, psnr, session_with, tmp_dir};
use crate::relink::{apply_remap, derive_remap};

const W: u32 = 160;
const H: u32 = 90;

/// A saved project at `<root>/Project/p.assembly` using `<root>/Media/{a,b}.mov`.
fn saved_project(root: &std::path::Path) -> (String, Vec<ItemId>) {
    let media = root.join("Media");
    std::fs::create_dir_all(&media).unwrap();
    let (a, b) = (media.join("a.mov"), media.join("b.mov"));
    make_movie(&a, DemoScene::Aurora, W, H, 12);
    make_movie(&b, DemoScene::CityNight, W, H, 12);
    let (mut s, items, _) = session_with(&[&a, &b]);
    let proj = root.join("Project");
    std::fs::create_dir_all(&proj).unwrap();
    let path = proj.join("p.assembly").to_string_lossy().into_owned();
    s.execute("file.save", json!({"path": path})).unwrap();
    (path, items)
}

fn open(path: &str) -> Session {
    let mut s = Session::default();
    s.execute("file.open", json!({"path": path})).unwrap();
    s
}

#[test]
fn identity_and_remap_helpers() {
    let a = crate::relink::identity_of_bytes(&vec![7u8; 3 << 20]);
    let mut v = vec![7u8; 3 << 20];
    v[(3 << 20) - 5] = 1;
    let b = crate::relink::identity_of_bytes(&v);
    assert_eq!(a.size, b.size);
    assert_ne!(a.fingerprint, b.fingerprint, "a change in the last MiB changes the fingerprint");
    assert_eq!(derive_remap("/Volumes/A/shoot/day1/a.mov", "/Users/me/shoot/day1/a.mov"), Some(("/Volumes/A".into(), "/Users/me".into())));
    assert_eq!(derive_remap(r"D:\proj\media\a.mov", "/Volumes/D/proj/media/a.mov"), Some(("D:".into(), "/Volumes/D".into())));
    assert_eq!(apply_remap(r"D:\proj\media\b.mov", "D:", "/Volumes/D").as_deref(), Some("/Volumes/D/proj/media/b.mov"));
    assert_eq!(apply_remap("/Volumes/AB/x.mov", "/Volumes/A", "/x"), None, "prefix must end at a separator");
}

#[test]
fn moved_media_opens_offline_and_relinks_others_by_folder() {
    let root = tmp_dir("relink-moved");
    let (path, items) = saved_project(&root);
    let online = frame_rgba(&mut open(&path), 3, 1.0).2;
    // move the media folder
    let moved = root.join("Moved").join("Media");
    std::fs::create_dir_all(moved.parent().unwrap()).unwrap();
    std::fs::rename(root.join("Media"), &moved).unwrap();

    let mut s = Session::default();
    let r = s.execute("file.open", json!({"path": path})).unwrap();
    assert_eq!(r["missingMedia"], json!(2), "{r}");
    assert!(s.offline.prompt, "the Link Media dialog is requested");
    let (w, h, px) = frame_rgba(&mut s, 3, 1.0);
    let slate = slate_rgba8(w, h, "a.mov", OfflineReason::Missing);
    assert!(psnr(&px, &slate) > 40.0, "offline clip renders the offline slate");
    let m = s.execute("media.findMissing", json!({})).unwrap();
    assert_eq!(m["missing"].as_array().unwrap().len(), 2);

    // link a; b follows by the derived folder remap
    let r = s.execute("media.relink", json!({"item": items[0].0, "path": moved.join("a.mov").to_string_lossy()})).unwrap();
    assert_eq!(r["relinked"].as_array().unwrap().len(), 2, "{r}");
    assert_eq!(r["remaining"], json!([]));
    assert!(!s.offline.prompt);
    assert_eq!(frame_rgba(&mut s, 3, 1.0).2, online, "relinked media renders as before the move");
    let b_path = s.project.item(items[1]).unwrap().as_media().unwrap().media.clone();
    assert_eq!(b_path, assembly_project::MediaRef::File { path: moved.join("b.mov").to_string_lossy().into_owned() });
    // undo brings the old (missing) paths back, and the slate with them
    s.execute("edit.undo", json!({})).unwrap();
    assert!(psnr(&frame_rgba(&mut s, 3, 1.0).2, &slate) > 40.0);
    s.execute("edit.redo", json!({})).unwrap();
    assert_eq!(frame_rgba(&mut s, 3, 1.0).2, online);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn auto_relink_by_prefix_and_by_folder_search() {
    let root = tmp_dir("relink-auto");
    let (path, items) = saved_project(&root);
    let dest = root.join("Archive").join("2026");
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::rename(root.join("Media"), dest.join("Media")).unwrap();
    let mut s = open(&path);
    let r = s.execute("media.autoRelink", json!({"from": root.join("Media").to_string_lossy(), "to": dest.join("Media").to_string_lossy()})).unwrap();
    assert_eq!(r["relinked"].as_array().unwrap().len(), 2, "{r}");
    assert!(s.execute("media.findMissing", json!({})).unwrap()["missing"].as_array().unwrap().is_empty());

    // again, this time searching a folder tree
    let mut s = open(&path);
    let r = s.execute("media.search", json!({"folder": root.to_string_lossy(), "item": items[1].0})).unwrap();
    let c = &r["results"][0]["candidates"][0];
    assert_eq!(c["identityMatch"], json!(true), "{r}");
    let r = s.execute("media.autoRelink", json!({"folder": root.to_string_lossy()})).unwrap();
    assert_eq!(r["relinked"].as_array().unwrap().len(), 2, "{r}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn fingerprint_mismatch_is_refused_unless_forced() {
    let root = tmp_dir("relink-mismatch");
    let (path, items) = saved_project(&root);
    std::fs::remove_dir_all(root.join("Media")).unwrap();
    // same name, duration, size and rate — different pictures
    let other = root.join("Other");
    std::fs::create_dir_all(&other).unwrap();
    make_movie(&other.join("a.mov"), DemoScene::Dunes, W, H, 12);
    let mut s = open(&path);
    let e = s.execute("media.relink", json!({"item": items[0].0, "path": other.join("a.mov").to_string_lossy()})).unwrap_err().to_string();
    assert!(e.contains("not the same file"), "{e}");
    assert_eq!(s.offline.missing.len(), 2, "nothing changed");
    let r =
        s.execute("media.relink", json!({"item": items[0].0, "path": other.join("a.mov").to_string_lossy(), "force": true, "relinkOthers": false})).unwrap();
    assert_eq!(r["relinked"].as_array().unwrap().len(), 1);
    assert_eq!(r["remaining"], json!([items[1].0]));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn relink_refuses_changed_audio_stream_presence_without_changing_project() {
    let root = tmp_dir("relink-audio-presence");
    let audible = root.join("Audible/take.mov");
    let silent = root.join("Silent/take.mov");
    std::fs::create_dir_all(audible.parent().unwrap()).unwrap();
    std::fs::create_dir_all(silent.parent().unwrap()).unwrap();
    make_movie(&audible, DemoScene::Aurora, 64, 36, 4);
    let (fixture, _, sequence) = session_with(&[&audible]);
    let settings = assembly_export::ExportSettings {
        format: assembly_export::Format::ProRes,
        path: silent.to_string_lossy().into_owned(),
        include_audio: false,
        ..Default::default()
    };
    let provider = fixture.media.full_res_provider(fixture.project.clone(), fixture.services.clone());
    assembly_export::export(&fixture.project, sequence, &settings, &provider, &Default::default()).unwrap();

    // Legacy projects have no fingerprint; newer projects can explicitly uncheck Clip ID.
    // Metadata matching must still catch both lost audio and unexpected added audio.
    for original_has_audio in [true, false] {
        for recorded_identity in [false, true] {
            let (matching, wrong) = if original_has_audio { (&audible, &silent) } else { (&silent, &audible) };
            let original = root.join("take.mov");
            std::fs::copy(matching, &original).unwrap();
            let mut s = Session::default();
            let imported = s.execute("file.import", json!({"paths":[original]})).unwrap();
            let item = ItemId(imported["items"][0].as_u64().unwrap());
            assert_eq!(s.project.item(item).unwrap().as_media().unwrap().info.audio.is_some(), original_has_audio);
            if !recorded_identity {
                std::sync::Arc::make_mut(&mut s.project).item_mut(item).unwrap().as_media_mut().unwrap().identity = None;
            }
            std::fs::remove_file(&original).unwrap();
            crate::relink::refresh(&mut s);
            assert_eq!(s.offline.missing, vec![item]);
            let before = s.project.clone();
            let offline = s.offline.clone();
            let history = s.history.undo.len();
            let options = crate::relink::MatchOptions { clip_id: !recorded_identity, ..Default::default() };
            let candidate = crate::relink::check_candidate(&s, item, &wrong.to_string_lossy(), &options).unwrap();
            assert!(!candidate.ok, "Audio presence mismatch passed metadata matching");
            assert_eq!(candidate.problems, ["audio stream presence differs"]);
            let mut params = json!({"item":item.0,"path":wrong,"match":options,"relinkOthers":false});
            let error = s.execute("media.relink", params.clone()).unwrap_err().to_string();
            assert!(error.contains("audio stream presence differs"), "{error}");
            assert_eq!(s.project, before);
            assert_eq!(s.offline, offline);
            assert_eq!(s.history.undo.len(), history);

            // A moved original still links normally, and explicit overrides remain available.
            s.execute("media.relink", json!({"item":item.0,"path":matching,"relinkOthers":false})).unwrap();
            assert!(s.offline.missing.is_empty());
            assert_eq!(s.project.item(item).unwrap().as_media().unwrap().info.audio.is_some(), original_has_audio);
            s.undo().unwrap();
            assert_eq!(s.project, before);
            let unchecked = crate::relink::MatchOptions { metadata: false, ..options };
            assert!(crate::relink::check_candidate(&s, item, &wrong.to_string_lossy(), &unchecked).unwrap().ok);
            params["force"] = json!(true);
            s.execute("media.relink", params).unwrap();
            assert_eq!(s.project.item(item).unwrap().as_media().unwrap().info.audio.is_some(), !original_has_audio);
        }
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn make_offline_shows_the_slate_until_relinked() {
    let root = tmp_dir("relink-offline");
    let (path, items) = saved_project(&root);
    let mut s = open(&path);
    let online = frame_rgba(&mut s, 3, 1.0);
    s.execute("project.select", json!({"items": [items[0].0]})).unwrap();
    s.execute("media.makeOffline", json!({})).unwrap();
    let (w, h, px) = frame_rgba(&mut s, 3, 1.0);
    assert!(psnr(&px, &slate_rgba8(w, h, "a.mov", OfflineReason::MadeOffline)) > 40.0);
    let st = s.execute("media.status", json!({"item": items[0].0})).unwrap();
    assert_eq!(st[0]["status"], json!("offline"));
    assert!(root.join("Media/a.mov").exists(), "media stays on disk by default");
    let a = root.join("Media/a.mov").to_string_lossy().into_owned();
    s.execute("media.relink", json!({"item": items[0].0, "path": a})).unwrap();
    assert_eq!(frame_rgba(&mut s, 3, 1.0), online);
    let _ = std::fs::remove_dir_all(&root);
}

fn write_animation(dir: &std::path::Path, prefix: &str, offset: u8) -> String {
    std::fs::create_dir_all(dir).unwrap();
    for n in 0..4 {
        image::RgbaImage::from_pixel(32, 18, image::Rgba([offset + n * 20, 99, 7, 255])).save(dir.join(format!("{prefix}{n:04}.png"))).unwrap();
    }
    dir.join(format!("{prefix}0000.png")).to_string_lossy().into_owned()
}

fn animation_session(first: &str) -> (Session, ItemId) {
    let mut s = Session::default();
    s.execute("prefs.set", json!({"key":"media.indeterminateTimebase","value":"25"})).unwrap();
    let r = s.execute("file.import", json!({"paths":[first],"imageSequence":true})).unwrap();
    let item = ItemId(r["items"][0].as_u64().unwrap());
    (s, item)
}

fn animation_red(s: &Session, item: ItemId, frame: i64) -> u8 {
    let source = s.media.source_for(&s.project, item, &*s.services).unwrap();
    let frame = source.video_frame(assembly_media::FrameRequest::full(source.info().frame_rate().tick_of(frame))).unwrap();
    match &frame.data {
        assembly_frame::PixelData::Rgba8(pixels) => pixels[0],
        _ => panic!("Animation fixture must decode RGBA"),
    }
}

#[test]
fn numbered_animation_relinks_after_move_with_frames_history_and_reopen() {
    let root = tmp_dir("relink-animation");
    let first = write_animation(&root.join("Original"), "frame-", 10);
    let (mut s, item) = animation_session(&first);
    let info = s.project.item(item).unwrap().as_media().unwrap().info.clone();
    assert_eq!(info.kind, assembly_media::MediaKind::ImageSequence);
    assert_eq!(info.frame_rate(), assembly_time::FrameRate::FPS_25);
    assert_eq!(info.duration, info.frame_rate().tick_of(4));
    assert_eq!(animation_red(&s, item, 0), 10);
    assert_eq!(animation_red(&s, item, 3), 70);
    let path = root.join("animation.assembly").to_string_lossy().into_owned();
    s.execute("file.save", json!({"path":path})).unwrap();
    std::fs::rename(root.join("Original"), root.join("Moved")).unwrap();
    let mut s = open(&path);
    assert_eq!(s.offline.missing, vec![item]);
    let before = s.project.clone();
    let history = s.history.undo.len();
    let wrong = write_animation(&root.join("Wrong"), "frame-", 80);
    assert!(s.execute("media.relink", json!({"item":item.0,"path":wrong})).is_err());
    assert_eq!(s.project, before);
    assert_eq!(s.history.undo.len(), history);
    let moved = root.join("Moved/frame-0000.png").to_string_lossy().into_owned();
    s.execute("media.relink", json!({"item":item.0,"path":moved})).unwrap();
    let relinked = s.project.clone();
    assert_eq!(s.history.undo.len(), history + 1);
    let linked_info = s.project.item(item).unwrap().as_media().unwrap().info.clone();
    assert_eq!(linked_info.kind, info.kind);
    assert_eq!(linked_info.frame_rate(), info.frame_rate());
    assert_eq!(linked_info.duration, info.duration);
    assert_eq!(animation_red(&s, item, 0), 10);
    assert_eq!(animation_red(&s, item, 3), 70);
    s.undo().unwrap();
    assert_eq!(s.project, before);
    s.redo().unwrap();
    assert_eq!(s.project, relinked);
    assert_eq!(animation_red(&s, item, 3), 70);
    s.execute("file.save", json!({"path":path})).unwrap();
    let reopened = open(&path);
    assert!(reopened.offline.missing.is_empty());
    assert_eq!(reopened.project.item(item).unwrap().as_media().unwrap().info, linked_info);
    assert_eq!(animation_red(&reopened, item, 0), 10);
    assert_eq!(animation_red(&reopened, item, 3), 70);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn forced_animation_relink_opens_sequence_when_cheap_name_check_fails() {
    let root = tmp_dir("relink-forced-animation");
    let first = write_animation(&root.join("Original"), "frame-", 10);
    let (mut s, item) = animation_session(&first);
    let replacement = write_animation(&root.join("Replacement"), "other-", 80);
    std::fs::remove_file(root.join("Replacement/other-0003.png")).unwrap();
    s.execute("media.relink", json!({"item":item.0,"path":replacement,"force":true,"relinkOthers":false})).unwrap();
    let info = &s.project.item(item).unwrap().as_media().unwrap().info;
    assert_eq!(info.kind, assembly_media::MediaKind::ImageSequence);
    assert_eq!(info.frame_rate(), assembly_time::FrameRate::FPS_25);
    assert_eq!(info.duration, info.frame_rate().tick_of(3));
    assert_eq!(animation_red(&s, item, 0), 80);
    assert_eq!(animation_red(&s, item, 2), 120);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn generated_panel_animation_relinks_and_updates_live_receipt_path() {
    let root = tmp_dir("relink-panel-animation");
    let first = write_animation(&root.join("Frames"), "frame-", 10);
    let episode = root.join("Episode");
    std::fs::create_dir_all(&episode).unwrap();
    std::fs::write(
        episode.join("edits.json"),
        json!({"version":2,"episode":{"id":"animation","title":"Animation","durationSeconds":1},"edits":[]}).to_string(),
    )
    .unwrap();
    let voice = episode.join("voice.wav");
    std::fs::write(&voice, assembly_media::wav::write_wav16(&vec![0.1; 8000], 1, 8000)).unwrap();
    let mut s = Session::default();
    s.execute("podcast.episode.import", json!({"path":episode.to_string_lossy(),"media":voice.to_string_lossy()})).unwrap();
    s.execute(
        "podcast.episode.placePanelMedia",
        json!({"group":"gfx","overlays":[{"id":"animated-title","start":0,"end":0.16,"assetPath":first,"imageSequence":true,"fps":25}]}),
    )
    .unwrap();
    let receipt = s.execute("podcast.episode.panelInspect", json!({})).unwrap()["documents"]["native-panel-media.json"]["gfx"][0].clone();
    let item = ItemId(receipt["item"].as_u64().unwrap());
    assert_eq!(animation_red(&s, item, 3), 70);
    let sequence = s.state.active_sequence.unwrap();
    let voice_item = s.active_sequence().unwrap().audio_tracks[0].items[0].item;
    let version = s
        .edit("Receipt identity fixture", |project, _| {
            let settings = project.sequence(sequence).unwrap().settings.clone();
            let record = project.podcast_episodes.get_mut(&sequence).unwrap();
            let mut receipts: serde_json::Value = serde_json::from_str(&record.documents["native-panel-media.json"]).unwrap();
            receipts["gfx"][0]["recipe"] = json!({"originalAsset":first});
            receipts["gfx"].as_array_mut().unwrap().extend([
                json!({"id":"other-item","item":voice_item.0,"assetPath":first}),
                json!({"id":"raster","item":999,"rasterItem":item.0,"assetPath":first,"recipe":{"originalAsset":first}}),
                json!({"id":"legacy","assetPath":first}),
                json!({"id":"different-reference","item":item.0,"assetPath":"/already/other.png"}),
                json!({"id":"invalid-raster","item":item.0,"rasterItem":null,"assetPath":first}),
            ]);
            record.documents.insert("native-panel-media.json".into(), receipts.to_string().into());
            let mut version_record = record.clone();
            version_record.source_sequence = Some(sequence);
            let version = project.new_sequence("Version", settings, 0, 0, None);
            project.podcast_episodes.insert(version, version_record);
            Ok(version)
        })
        .unwrap();
    let path = root.join("panel.assembly").to_string_lossy().into_owned();
    s.execute("file.save", json!({"path":path})).unwrap();
    std::fs::rename(root.join("Frames"), root.join("MovedFrames")).unwrap();
    let mut s = open(&path);
    let moved = root.join("MovedFrames/frame-0000.png").to_string_lossy().into_owned();
    let before = s.project.clone();
    let history = s.history.undo.len();
    let wrong = root.join("Wrong");
    std::fs::create_dir_all(&wrong).unwrap();
    for n in 0..4 {
        image::RgbaImage::from_pixel(64, 36, image::Rgba([80, 99, 7, 255])).save(wrong.join(format!("frame-{n:04}.png"))).unwrap();
    }
    assert!(s.execute("media.relink", json!({"item":item.0,"path":wrong.join("frame-0000.png").to_string_lossy()})).is_err());
    assert_eq!(s.project, before);
    assert_eq!(s.history.undo.len(), history);
    s.execute("media.relink", json!({"item":item.0,"path":moved})).unwrap();
    assert_eq!(animation_red(&s, item, 0), 10);
    assert_eq!(animation_red(&s, item, 3), 70);
    let inspected = s.execute("podcast.episode.panelInspect", json!({})).unwrap();
    assert_eq!(
        inspected["documents"]["native-panel-media.json"]["gfx"][0]["assetPath"], moved,
        "Receipt assetPath is a live reference and must follow its native media item"
    );
    assert_eq!(s.history.undo.len(), history + 1);
    for sequence in [sequence, version] {
        let receipts: serde_json::Value = serde_json::from_str(&s.project.podcast_episodes[&sequence].documents["native-panel-media.json"]).unwrap();
        assert_eq!(receipts["gfx"][0]["assetPath"], moved);
        assert_eq!(receipts["gfx"][0]["recipe"]["originalAsset"], first);
        assert_eq!(receipts["gfx"][1]["assetPath"], first, "Same path with a different media identity stays untouched");
        assert_eq!(receipts["gfx"][2]["assetPath"], moved, "rasterItem takes precedence over item");
        assert_eq!(receipts["gfx"][2]["recipe"]["originalAsset"], first);
        assert_eq!(receipts["gfx"][3]["assetPath"], first, "Legacy receipt without identity stays untouched");
        assert_eq!(receipts["gfx"][4]["assetPath"], "/already/other.png", "Only the exact old path changes");
        assert_eq!(receipts["gfx"][5]["assetPath"], first, "Untrustworthy rasterItem does not fall through to item");
        assert_eq!(s.project.podcast_episodes[&sequence].package_path, before.podcast_episodes[&sequence].package_path);
        assert_eq!(s.project.podcast_episodes[&sequence].documents["edits.json"], before.podcast_episodes[&sequence].documents["edits.json"]);
    }
    let relinked = s.project.clone();
    s.undo().unwrap();
    assert_eq!(s.project, before);
    s.redo().unwrap();
    assert_eq!(s.project, relinked);
    s.execute("file.save", json!({"path":path})).unwrap();
    let mut reopened = open(&path);
    assert_eq!(animation_red(&reopened, item, 3), 70);
    assert_eq!(
        reopened.project.podcast_episodes[&sequence].documents["native-panel-media.json"],
        relinked.podcast_episodes[&sequence].documents["native-panel-media.json"]
    );
    let destination = root.join("Collected");
    let result = reopened.execute("file.projectManager", json!({"destination":destination,"wait":true})).unwrap();
    let jobs = reopened.execute("jobs.list", json!({})).unwrap();
    assert!(jobs[0]["result"].get("error").is_none(), "{jobs}");
    std::fs::rename(root.join("MovedFrames"), root.join("HiddenFrames")).unwrap();
    let collected = open(result["project"].as_str().unwrap());
    let collected_media = &collected.project.item(item).unwrap().as_media().unwrap().media;
    let assembly_project::MediaRef::File { path: collected_path } = collected_media else { panic!("Collected animation is not file media") };
    assert!(std::path::Path::new(collected_path).starts_with(destination));
    let receipts: serde_json::Value = serde_json::from_str(&collected.project.podcast_episodes[&sequence].documents["native-panel-media.json"]).unwrap();
    assert_eq!(receipts["gfx"][0]["assetPath"], *collected_path);
    assert_eq!(receipts["gfx"][0]["recipe"]["originalAsset"], first);
    assert_eq!(animation_red(&collected, item, 0), 10);
    assert_eq!(animation_red(&collected, item, 3), 70);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn relink_still_and_audio_keeps_existing_media_kinds() {
    for still in [true, false] {
        let root = tmp_dir("relink-still-audio");
        let original = root.join(if still { "image.png" } else { "voice.wav" });
        if still {
            image::RgbaImage::from_pixel(32, 18, image::Rgba([70, 99, 7, 255])).save(&original).unwrap();
        } else {
            std::fs::write(&original, assembly_media::wav::write_wav16(&vec![0.1; 8000], 1, 8000)).unwrap();
        }
        let mut s = Session::default();
        let imported = s.execute("file.import", json!({"paths":[original.to_string_lossy()],"imageSequence":false})).unwrap();
        let item = ItemId(imported["items"][0].as_u64().unwrap());
        let info = s.project.item(item).unwrap().as_media().unwrap().info.clone();
        let dir = root.join("Moved");
        std::fs::create_dir_all(&dir).unwrap();
        let moved = dir.join(original.file_name().unwrap());
        std::fs::rename(&original, &moved).unwrap();
        s.execute("media.relink", json!({"item":item.0,"path":moved.to_string_lossy()})).unwrap();
        let linked = &s.project.item(item).unwrap().as_media().unwrap().info;
        assert_eq!(linked.kind, info.kind);
        assert_eq!(linked.duration, info.duration);
        let _ = std::fs::remove_dir_all(root);
    }
}

#[test]
fn search_missing_root_reports_the_path_without_changing_references() {
    let root = tmp_dir("relink-missing-root");
    let (path, items) = saved_project(&root);
    let mut s = open(&path);
    let before = s.project.item(items[0]).unwrap().as_media().unwrap().media.clone();
    let missing = root.join("not-a-folder");
    for command in ["media.search", "media.autoRelink"] {
        let error = s.execute(command, json!({"folder": missing.to_string_lossy(), "item": items[0].0})).unwrap_err().to_string();
        assert!(error.contains(missing.to_str().unwrap()), "{error}");
    }
    assert_eq!(s.project.item(items[0]).unwrap().as_media().unwrap().media, before);
    let _ = std::fs::remove_dir_all(root);
}

#[cfg(unix)]
#[test]
fn folder_index_does_not_descend_symlink_cycles() {
    let root = tmp_dir("relink-symlink-cycle");
    std::fs::write(root.join("clip.mov"), b"synthetic").unwrap();
    std::os::unix::fs::symlink(&root, root.join("loop")).unwrap();
    // The file bound keeps the old implementation finite while exposing duplicate traversal.
    let index = crate::relink::index_folder(&root, 2).unwrap();
    assert_eq!(index.get("clip.mov").unwrap().len(), 1);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn folder_search_mixed_candidates_preserves_failed_refs_and_batch_undo() {
    let root = tmp_dir("relink-mixed-tree");
    let (path, items) = saved_project(&root);
    let original: Vec<_> = items.iter().map(|id| open(&path).project.item(*id).unwrap().as_media().unwrap().media.clone()).collect();
    let moved = root.join("Archive/deep/Media");
    std::fs::create_dir_all(moved.parent().unwrap()).unwrap();
    std::fs::rename(root.join("Media"), &moved).unwrap();
    std::fs::remove_file(moved.join("b.mov")).unwrap();
    make_movie(&moved.join("b.mov"), DemoScene::Dunes, W, H, 12);
    let bad = root.join("Other");
    std::fs::create_dir_all(&bad).unwrap();
    make_movie(&bad.join("a.mov"), DemoScene::Dunes, W, H, 12);
    let mut s = open(&path);
    let found = s.execute("media.search", json!({"folder": root, "item": items[0].0})).unwrap();
    let candidates = found["results"][0]["candidates"].as_array().unwrap();
    assert_eq!(candidates.len(), 2);
    assert!(candidates.iter().any(|c| c["ok"] == true));
    assert!(candidates.iter().any(|c| c["ok"] == false));
    let result = s.execute("media.autoRelink", json!({"folder": root})).unwrap();
    assert_eq!(result["relinked"].as_array().unwrap().len(), 1);
    assert_eq!(result["failed"].as_array().unwrap().len(), 1);
    assert_eq!(s.project.item(items[1]).unwrap().as_media().unwrap().media, original[1]);
    s.execute("edit.undo", json!({})).unwrap();
    for (id, reference) in items.iter().zip(original) {
        assert_eq!(s.project.item(*id).unwrap().as_media().unwrap().media, reference);
    }
    assert_eq!(apply_remap("/old/media-other/a.mov", "/old/media", "/new"), None);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn folder_index_reports_entry_limit_and_unreadable_root_paths() {
    let root = tmp_dir("relink-index-errors");
    std::fs::create_dir_all(root.join("one/two/three")).unwrap();
    let error = crate::relink::index_folder(&root, 2).unwrap_err().to_string();
    assert!(error.contains(root.to_str().unwrap()) && error.contains("limit"), "{error}");
    let file = root.join("not-a-directory");
    std::fs::write(&file, b"synthetic").unwrap();
    let error = crate::relink::index_folder(&file, 20).unwrap_err().to_string();
    assert!(error.contains(file.to_str().unwrap()), "{error}");
    let _ = std::fs::remove_dir_all(root);
}

/// A file whose video format has no decoder here (MPEG-4 Part 2 without the platform decoders)
/// shows the "unsupported format" slate, not black, keeps its sound, and says so in its status.
#[test]
fn undecodable_video_shows_the_unsupported_slate() {
    let Some(ffmpeg) = assembly_testkit::oracle::ffmpeg_or_skip("undecodable_video_shows_the_unsupported_slate") else { return };
    let path = assembly_testkit::fixtures_dir("engine").join("mpeg4_part2_tone.mp4");
    let path = assembly_testkit::fixtures::generate(&path, |tmp| {
        std::process::Command::new(&ffmpeg)
            .args([
                "-y",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=160x90:rate=24:duration=1",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=1",
            ])
            .args(["-c:v", "mpeg4", "-c:a", "aac", "-shortest"])
            .arg(tmp)
            .status()
            .is_ok_and(|s| s.success())
    });
    let Some(path) = path else { return };
    let (mut s, items, _) = session_with(&[&path]);
    let (w, h, px) = frame_rgba(&mut s, 3, 1.0);
    let st = s.media.offline_status(items[0]).expect("offline status");
    assert_eq!(st.reason, OfflineReason::Unsupported, "{}", st.error);
    let slate = slate_rgba8(w, h, &path.file_name().unwrap().to_string_lossy(), OfflineReason::Unsupported);
    assert!(psnr(&px, &slate) > 40.0, "the unsupported slate renders");
    assert_eq!(s.execute("media.status", json!({"item": items[0].0})).unwrap()[0]["status"], "unsupported");
    let src = s.media.source_for(&s.project, items[0], &*s.services).unwrap();
    let a = src.audio(4800, 4800, 48_000).unwrap();
    assert!(a.channels[0].iter().any(|v| v.abs() > 0.05), "sound still plays");
}

/// qc.sequence names missing footage as offline (with the relink fix) instead of calling its slate a frozen
/// picture or its sound a silence.
#[test]
fn qc_sequence_says_media_offline_not_frozen_or_silent() {
    let root = tmp_dir("relink-qc-offline");
    let media = root.join("Media");
    std::fs::create_dir_all(&media).unwrap();
    let a = media.join("a.mov");
    make_movie(&a, DemoScene::Aurora, W, H, 96); // 4 s
    let (mut s, _, _) = session_with(&[&a]);
    let path = root.join("p.assembly").to_string_lossy().into_owned();
    s.execute("file.save", json!({"path": path})).unwrap();
    std::fs::remove_file(&a).unwrap();
    let mut s = open(&path);
    let r = s.execute("qc.sequence", json!({})).unwrap();
    let f: Vec<String> = r["findings"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
    assert!(f.first().is_some_and(|l| l.contains("media offline") && l.contains("a.mov") && l.contains("media.relink")), "{f:?}");
    assert!(!f.iter().any(|l| l.contains("frozen picture") || l.contains("of silence")), "{f:?}");
}

/// qc.sequence names a video format with no decoder here (its slate) instead of calling it a frozen picture.
#[test]
fn qc_sequence_says_unsupported_format_not_frozen() {
    let Some(ffmpeg) = assembly_testkit::oracle::ffmpeg_or_skip("qc_sequence_says_unsupported_format_not_frozen") else { return };
    let path = assembly_testkit::fixtures_dir("engine").join("mpeg4_part2_4s.mp4");
    let path = assembly_testkit::fixtures::generate(&path, |tmp| {
        std::process::Command::new(&ffmpeg)
            .args([
                "-y",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=160x90:rate=24:duration=4",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=4",
            ])
            .args(["-c:v", "mpeg4", "-c:a", "aac", "-shortest"])
            .arg(tmp)
            .status()
            .is_ok_and(|s| s.success())
    });
    let Some(path) = path else { return };
    let (mut s, _, _) = session_with(&[&path]);
    let r = s.execute("qc.sequence", json!({})).unwrap();
    let f: Vec<String> = r["findings"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
    assert!(f.first().is_some_and(|l| l.contains("video format not supported") && l.contains("convert")), "{f:?}");
    assert!(!f.iter().any(|l| l.contains("frozen picture")), "{f:?}");
}

/// X-1: Make Offline with deleteFiles never deletes a file for good: it lands in the Trash with its
/// bytes intact (a second file of the same name gets a free name), and a missing Trash refuses
/// before anything changes. Runs itself again in a child process with HOME = a temp folder, so the
/// real Trash is never touched.
#[test]
fn make_offline_delete_files_moves_them_to_the_trash() {
    let marker = "appa-x1-trash-home";
    let home = std::env::var("HOME").unwrap_or_default();
    if !home.contains(marker) {
        if !cfg!(target_os = "macos") {
            return;
        }
        let fake = tmp_dir(marker);
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "relink_tests::make_offline_delete_files_moves_them_to_the_trash", "--nocapture", "--test-threads=1"])
            .env("HOME", &fake)
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&out.stdout);
        let _ = std::fs::remove_dir_all(&fake);
        assert!(out.status.success() && log.contains("1 passed"), "{log}{}", String::from_utf8_lossy(&out.stderr));
        return;
    }
    let home = std::path::PathBuf::from(home);
    let media = home.join("media");
    std::fs::create_dir_all(&media).unwrap();
    let a = media.join("clip.mov");
    make_movie(&a, DemoScene::Aurora, W, H, 4);
    let bytes = std::fs::read(&a).unwrap();

    // no Trash folder yet: refused, nothing offline, the file untouched
    let (mut s, items, _) = session_with(&[&a]);
    let e = s.execute("media.makeOffline", json!({"items": [items[0].0], "deleteFiles": true})).unwrap_err().to_string();
    assert!(e.contains("no Trash"), "{e}");
    assert!(a.exists());
    assert_eq!(s.execute("media.status", json!({"item": items[0].0})).unwrap()[0]["status"], "online");

    // with a Trash: moved there, bytes intact, the clip offline
    let trash = home.join(".Trash");
    std::fs::create_dir_all(&trash).unwrap();
    std::fs::write(trash.join("clip.mov"), b"older file").unwrap();
    let r = s.execute("media.makeOffline", json!({"items": [items[0].0], "deleteFiles": true})).unwrap();
    assert!(!a.exists(), "{r}");
    let to = trash.join("clip 2.mov");
    assert_eq!(r["trashed"][0]["to"], to.to_string_lossy().as_ref(), "{r}");
    assert_eq!(std::fs::read(&to).unwrap(), bytes, "the moved file keeps its bytes");
    assert_eq!(std::fs::read(trash.join("clip.mov")).unwrap(), b"older file", "an older Trash file is never overwritten");
    assert_eq!(s.execute("media.status", json!({"item": items[0].0})).unwrap()[0]["status"], "offline");
}

/// Make Offline with deleteFiles on a file on another disk (an external drive): it goes to that
/// disk's own Trash, as Finder does, and the result names where. The disk is a 20 MB temp disk image
/// made, attached, detached and deleted here; nothing goes near the real Trash.
#[test]
fn make_offline_delete_files_trashes_on_another_disk() {
    if !cfg!(target_os = "macos") || !std::path::Path::new(&std::env::var("HOME").unwrap_or_default()).join(".Trash").is_dir() {
        return;
    }
    struct Disk(std::path::PathBuf);
    impl Drop for Disk {
        fn drop(&mut self) {
            let _ = std::process::Command::new("hdiutil").args(["detach", "-force", "-quiet"]).arg(self.0.join("mnt")).status();
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let disk = Disk(tmp_dir("x1-other-disk"));
    let (img, mnt) = (disk.0.join("disk.dmg"), disk.0.join("mnt"));
    std::fs::create_dir_all(&mnt).unwrap();
    let hdiutil = |args: &[&str], paths: &[&std::path::Path]| std::process::Command::new("hdiutil").args(args).args(paths).status().is_ok_and(|s| s.success());
    if !hdiutil(&["create", "-size", "20m", "-fs", "APFS", "-volname", "x1test", "-quiet"], &[&img])
        || !hdiutil(&["attach", "-nobrowse", "-quiet", "-mountpoint"], &[&mnt, &img])
    {
        eprintln!("SKIP: could not make a temp disk image");
        return;
    }
    let a = mnt.join("clip.mov");
    make_movie(&a, DemoScene::Aurora, W, H, 4);
    let bytes = std::fs::read(&a).unwrap();
    let (mut s, items, _) = session_with(&[&a]);
    let r = s.execute("media.makeOffline", json!({"items": [items[0].0], "deleteFiles": true})).unwrap();
    assert_eq!(r["notTrashed"], json!([]), "{r}");
    let to = std::path::PathBuf::from(r["trashed"][0]["to"].as_str().unwrap());
    let real_mnt = std::fs::canonicalize(&mnt).unwrap();
    assert!(to.starts_with(real_mnt.join(".Trashes")), "into the disk's own Trash: {r}");
    assert!(!a.exists());
    assert_eq!(std::fs::read(&to).unwrap(), bytes, "the moved file keeps its bytes");
    assert_eq!(s.execute("media.status", json!({"item": items[0].0})).unwrap()[0]["status"], "offline");
}
