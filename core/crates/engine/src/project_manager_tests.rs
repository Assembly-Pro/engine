//! Project Manager: collect copies used media (excluding unused clips) and the copy opens and
//! plays; consolidate trims to the used range plus handles and every edit stays in place.

use assembly_media::{DemoScene, FrameRequest, MediaKind};
use assembly_project::{ClipId, ItemId, ItemKind, Label, MediaRef, PodcastEpisode};
use assembly_time::FrameRate;
use serde_json::json;

use crate::Session;
use crate::media_test_util::{frame_rgba, make_movie, psnr, session_with, tmp_dir};

fn project(root: &std::path::Path) -> (Session, Vec<ItemId>, String) {
    let media = root.join("Media");
    std::fs::create_dir_all(&media).unwrap();
    let (a, b, unused) = (media.join("a.mov"), media.join("b.mov"), media.join("unused.mov"));
    make_movie(&a, DemoScene::Aurora, 160, 90, 48);
    make_movie(&b, DemoScene::Dunes, 160, 90, 24);
    make_movie(&unused, DemoScene::Plasma, 160, 90, 12);
    let (mut s, items, _) = session_with(&[&a, &b]);
    s.execute("file.import", json!({"paths": [unused.to_string_lossy()]})).unwrap();
    // use only frames 20..32 of a (V1 + A1)
    let seq = s.state.active_sequence.unwrap();
    let mut p = (*s.project).clone();
    let rate = assembly_time::FrameRate::FPS_24;
    let q = p.sequence_mut(seq).unwrap();
    for t in q.all_tracks_mut() {
        let it = t.items.iter_mut().find(|i| i.item == items[0]).unwrap();
        it.source_in = rate.tick_of(20);
        it.duration = rate.tick_of(12);
        for x in t.items.iter_mut().filter(|i| i.item == items[1]) {
            x.start = rate.tick_of(12);
        }
    }
    s.project = std::sync::Arc::new(p);
    let path = root.join("p.assembly").to_string_lossy().into_owned();
    s.execute("file.save", json!({"path": path})).unwrap();
    (s, items, path)
}

fn opened(path: &str) -> Session {
    let mut s = Session::default();
    let r = s.execute("file.open", json!({"path": path})).unwrap();
    assert_eq!(r["missingMedia"], json!(0), "{r}");
    s
}

#[test]
fn collecting_an_image_sequence_keeps_prior_collections_frames() {
    let root = tmp_dir("pm-sequence-collision");
    let source = root.join("Frames");
    std::fs::create_dir_all(&source).unwrap();
    let frames: Vec<_> = (0..2).map(|n| source.join(format!("frame-{n:04}.png"))).collect();
    for frame in &frames {
        image::RgbaImage::from_pixel(8, 8, image::Rgba([10, 20, 30, 255])).save(frame).unwrap();
    }
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    s.execute("prefs.set", json!({"key": "media.indeterminateTimebase", "value": "25"})).unwrap();
    let imported = s.execute("file.importImageSequence", json!({"path": frames[0]})).unwrap();
    let item = ItemId(imported["items"][0].as_u64().unwrap());
    let end = s.active_sequence().unwrap().duration();
    s.execute("timeline.place", json!({"item": item.0, "track": "V1", "time": end.0})).unwrap();
    s.execute("file.saveAs", json!({"path": root.join("source.assembly")})).unwrap();
    let destination = root.join("Collected");

    let first = s.execute("file.projectManager", json!({"destination": destination, "projectName": "First", "wait": true})).unwrap();
    let first_frame =
        std::path::PathBuf::from(first["files"].as_array().unwrap().iter().find(|file| file["item"] == json!(item.0)).unwrap()["to"].as_str().unwrap());
    let first_bytes = std::fs::read(&first_frame).unwrap();
    let first_project = first["project"].as_str().unwrap();
    for frame in &frames {
        image::RgbaImage::from_pixel(8, 8, image::Rgba([90, 80, 70, 255])).save(frame).unwrap();
    }

    let second = s.execute("file.projectManager", json!({"destination": destination, "projectName": "Second", "wait": true})).unwrap();
    let second_frame =
        std::path::PathBuf::from(second["files"].as_array().unwrap().iter().find(|file| file["item"] == json!(item.0)).unwrap()["to"].as_str().unwrap());
    let jobs = s.execute("jobs.list", json!({})).unwrap();
    assert!(jobs.as_array().unwrap().iter().all(|job| job["result"].get("error").is_none()), "{jobs}");
    assert_ne!(first_frame.parent(), second_frame.parent());
    assert_eq!(std::fs::read(&first_frame).unwrap(), first_bytes);
    assert_eq!(std::fs::read(&second_frame).unwrap(), std::fs::read(&frames[0]).unwrap());
    for (project, expected) in [(first_project, &first_frame), (second["project"].as_str().unwrap(), &second_frame)] {
        let reopened = opened(project);
        let MediaRef::File { path } = &reopened.project.item(item).unwrap().as_media().unwrap().media else { panic!("collected sequence is not file media") };
        assert_eq!(std::path::Path::new(path), expected.as_path());
    }

    let replaced = s.execute("file.projectManager", json!({"destination": destination, "projectName": "Second", "overwrite": true, "wait": true})).unwrap();
    assert_eq!(replaced["project"], second["project"]);
    assert_eq!(std::fs::read(&first_frame).unwrap(), first_bytes);
    assert_eq!(std::fs::read(&second_frame).unwrap(), std::fs::read(&frames[0]).unwrap());
    std::fs::remove_dir_all(&root).unwrap();
}

#[cfg(unix)]
#[test]
fn collecting_an_image_sequence_does_not_follow_an_occupied_folder_link() {
    let root = tmp_dir("pm-sequence-folder-link");
    let source = root.join("Frames");
    std::fs::create_dir_all(&source).unwrap();
    let frame = source.join("frame-0000.png");
    image::RgbaImage::from_pixel(8, 8, image::Rgba([10, 20, 30, 255])).save(&frame).unwrap();
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    s.execute("prefs.set", json!({"key": "media.indeterminateTimebase", "value": "25"})).unwrap();
    let imported = s.execute("file.importImageSequence", json!({"path": frame})).unwrap();
    let item = ItemId(imported["items"][0].as_u64().unwrap());
    let end = s.active_sequence().unwrap().duration();
    s.execute("timeline.place", json!({"item": item.0, "track": "V1", "time": end.0})).unwrap();
    s.execute("file.saveAs", json!({"path": root.join("source.assembly")})).unwrap();
    let destination = root.join("Collected");
    std::fs::create_dir_all(&destination).unwrap();
    let occupied = destination.join(format!("sequence-{}", item.0));
    std::os::unix::fs::symlink(root.join("missing"), &occupied).unwrap();

    let result = s.execute("file.projectManager", json!({"destination": destination, "wait": true})).unwrap();
    let collected =
        std::path::PathBuf::from(result["files"].as_array().unwrap().iter().find(|file| file["item"] == json!(item.0)).unwrap()["to"].as_str().unwrap());
    assert_ne!(collected.parent(), Some(occupied.as_path()));
    assert!(collected.is_file());
    assert!(std::fs::symlink_metadata(&occupied).unwrap().file_type().is_symlink());
    assert!(!root.join("missing").exists());
    std::fs::remove_dir_all(&root).unwrap();
}

fn saved_preview_project(root: &std::path::Path) -> (Session, std::path::PathBuf) {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    let project = root.join("p.assembly");
    s.execute("file.saveAs", json!({"path": project})).unwrap();
    let previews = crate::previews::dir_for_project(project.to_str().unwrap());
    std::fs::create_dir_all(&previews).unwrap();
    (s, previews)
}

#[test]
fn collect_rejects_destinations_inside_its_source_previews() {
    let root = tmp_dir("pm-preview-overlap");
    let (mut s, previews) = saved_preview_project(&root);
    let marker = previews.join("frame.bin");
    let nested = previews.join("Nested");
    std::fs::write(&marker, b"preview frame").unwrap();
    let normalized_nested = previews.join("missing/../Nested");
    for destination in [&previews, &nested, &normalized_nested] {
        for dry_run in [true, false] {
            let error = s
                .execute("file.projectManager", json!({"destination": destination, "includePreviews": true, "dryRun": dry_run, "wait": true}))
                .unwrap_err()
                .to_string();
            assert!(error.contains("outside the source previews"), "{error}");
            assert_eq!(std::fs::read(&marker).unwrap(), b"preview frame");
            assert!(!previews.join("Nested").exists());
        }
    }
    #[cfg(unix)]
    {
        let aliased = root.join("Aliased");
        std::fs::create_dir_all(&aliased).unwrap();
        std::os::unix::fs::symlink(previews.parent().unwrap(), aliased.join("Assembly Pro Engine Previews")).unwrap();
        for dry_run in [true, false] {
            let error = s
                .execute("file.projectManager", json!({"destination": aliased, "includePreviews": true, "dryRun": dry_run, "wait": true}))
                .unwrap_err()
                .to_string();
            assert!(error.contains("outside the source previews"), "{error}");
            assert_eq!(std::fs::read(&marker).unwrap(), b"preview frame");
        }
    }
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn collect_rejects_project_names_that_escape_the_destination() {
    let root = tmp_dir("pm-project-name");
    let (mut s, _) = saved_preview_project(&root);
    let sentinel = root.join("victim.assembly");
    std::fs::write(&sentinel, b"protected project").unwrap();
    let destination = root.join("Collected");
    for name in ["../victim".to_string(), root.join("victim").to_string_lossy().into_owned(), "..\\victim".to_string(), String::new()] {
        for dry_run in [true, false] {
            let error = s
                .execute("file.projectManager", json!({"destination": destination, "projectName": name, "dryRun": dry_run, "overwrite": true, "wait": true}))
                .unwrap_err()
                .to_string();
            assert!(error.contains("projectName"), "{error}");
            assert!(!destination.exists());
            assert_eq!(std::fs::read(&sentinel).unwrap(), b"protected project");
        }
    }
    let result = s.execute("file.projectManager", json!({"destination": destination, "projectName": "Épisode 1", "wait": true})).unwrap();
    assert_eq!(result["project"], json!(destination.join("Épisode 1.assembly").to_string_lossy()));
    let jobs = s.execute("jobs.list", json!({})).unwrap();
    assert!(jobs[0]["result"].get("error").is_none(), "{jobs}");
    assert!(destination.join("Épisode 1.assembly").is_file());
    assert_eq!(std::fs::read(&sentinel).unwrap(), b"protected project");
    std::fs::remove_dir_all(&root).unwrap();
}

#[cfg(unix)]
#[test]
fn collect_skips_preview_directory_symlink_cycles() {
    use std::process::{Command, Stdio};
    use std::time::Duration;

    if let Some(root) = std::env::var_os("ASSEMBLY_PREVIEW_CYCLE_ROOT").or_else(|| std::env::var_os("FILMCRAFT_PREVIEW_CYCLE_ROOT")) {
        let root = std::path::PathBuf::from(root);
        let project = root.join("p.assembly");
        let mut s = opened(project.to_str().unwrap());
        let destination = root.join("Collected");
        let dry = s.execute("file.projectManager", json!({"destination": destination, "includePreviews": true, "dryRun": true})).unwrap();
        assert!(dry["originalBytes"].as_u64().unwrap() >= 2 * b"preview frame".len() as u64);
        let result = s.execute("file.projectManager", json!({"destination": destination, "includePreviews": true, "wait": true})).unwrap();
        let jobs = s.execute("jobs.list", json!({})).unwrap();
        assert!(jobs[0]["result"].get("error").is_none(), "{jobs}");
        let copied = crate::previews::dir_for_project(result["project"].as_str().unwrap());
        assert_eq!(std::fs::read(copied.join("frame.bin")).unwrap(), b"preview frame");
        assert_eq!(std::fs::read(copied.join("linked.bin")).unwrap(), b"preview frame");
        assert!(!copied.join("loop").exists());
        return;
    }

    let root = tmp_dir("pm-preview-cycle");
    let (_, previews) = saved_preview_project(&root);
    std::fs::write(previews.join("frame.bin"), b"preview frame").unwrap();
    std::os::unix::fs::symlink(previews.join("frame.bin"), previews.join("linked.bin")).unwrap();
    std::os::unix::fs::symlink(&previews, previews.join("loop")).unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .arg("collect_skips_preview_directory_symlink_cycles")
        .env("ASSEMBLY_PREVIEW_CYCLE_ROOT", &root)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut status = None;
    for _ in 0..200 {
        if let Some(done) = child.try_wait().unwrap() {
            status = Some(done);
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    if status.is_none() {
        child.kill().unwrap();
        status = Some(child.wait().unwrap());
    }
    assert!(status.unwrap().success(), "preview collection failed or exceeded ten seconds");
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn collect_preserves_every_frame_of_a_panel_animation() {
    let root = tmp_dir("pm-panel-animation");
    let source = root.join("Panel Media");
    std::fs::create_dir_all(&source).unwrap();
    let paths: Vec<_> = (0..3)
        .map(|n| {
            let path = source.join(format!("frame-{n:07}.png"));
            image::RgbaImage::from_pixel(32, 18, image::Rgba([10 + n * 10, 99, 7, 255])).save(&path).unwrap();
            path
        })
        .collect();
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    s.execute("prefs.set", json!({"key": "media.indeterminateTimebase", "value": "25"})).unwrap();
    let imported = s.execute("file.importImageSequence", json!({"path": paths[0]})).unwrap();
    let item = ItemId(imported["items"][0].as_u64().unwrap());
    assert_eq!(s.project.item(item).unwrap().as_media().unwrap().info.kind, MediaKind::ImageSequence);
    let end = s.active_sequence().unwrap().duration();
    s.execute("timeline.place", json!({"item": item.0, "track": "V1", "time": end.0})).unwrap();
    let seq = s.state.active_sequence.unwrap();
    let mut project_data = (*s.project).clone();
    let receipt = json!({"gfx":[{"id":"animated-graphic","item":item.0,"assetPath":paths[0]},
        {"id":"unrelated-receipt","item":u64::MAX,"assetPath":paths[0]}]});
    project_data.podcast_episodes.insert(
        seq,
        PodcastEpisode {
            package_path: String::new(),
            media_path: String::new(),
            documents: [("native-panel-media.json".into(), receipt.to_string().into())].into(),
            warnings: Vec::new(),
            cut_review: Default::default(),
            source_sequence: None,
            applied_cuts: Vec::new(),
            sources: Vec::new(),
            applied_decisions: Vec::new(),
        },
    );
    s.project = std::sync::Arc::new(project_data);
    let project = root.join("animation.assembly");
    s.execute("file.saveAs", json!({"path": project})).unwrap();
    let destination = root.join("Collected");
    let dry = s.execute("file.projectManager", json!({"destination": destination, "dryRun": true})).unwrap();
    let images: Vec<_> = dry["files"].as_array().unwrap().iter().filter(|file| file["item"] == json!(item.0)).collect();
    assert_eq!(images.len(), 1);
    let expected_bytes: u64 = paths.iter().map(|path| std::fs::metadata(path).unwrap().len()).sum();
    assert!(dry["originalBytes"].as_u64().unwrap() >= expected_bytes);
    let result = s.execute("file.projectManager", json!({"destination": destination, "wait": true})).unwrap();
    let jobs = s.execute("jobs.list", json!({})).unwrap();
    assert!(jobs[0]["result"].get("error").is_none(), "{jobs}");
    std::fs::rename(&source, root.join("Panel Media-moved")).unwrap();
    let moved = root.join("Moved animation");
    std::fs::rename(&destination, &moved).unwrap();
    let t = opened(moved.join(std::path::Path::new(result["project"].as_str().unwrap()).file_name().unwrap()).to_str().unwrap());
    let src = t.media.source_for(&t.project, item, &*t.services).unwrap();
    assert_eq!(src.info().kind, MediaKind::ImageSequence);
    assert_eq!(src.info().duration, FrameRate::FPS_25.tick_of(3));
    let collected_path = match &t.project.item(item).unwrap().as_media().unwrap().media {
        MediaRef::File { path } => path,
        _ => panic!("collected animation is not file media"),
    };
    let receipt: serde_json::Value = serde_json::from_str(&t.project.podcast_episodes[&seq].documents["native-panel-media.json"]).unwrap();
    assert_eq!(receipt["gfx"][0]["assetPath"], json!(collected_path), "panel receipt follows collected media");
    assert_eq!(receipt["gfx"][1]["assetPath"], json!(paths[0]), "an unrelated item receipt must retain its path even when it shares the same filename");
    for (frame, red) in [(0, 10), (1, 20), (2, 30)] {
        let pixels = src.video_frame(FrameRequest::full(src.info().frame_rate().tick_of(frame))).unwrap();
        let assembly_frame::PixelData::Rgba8(data) = &pixels.data else { panic!("expected RGBA frame") };
        assert_eq!(data[0], red, "collected animation frame {frame}");
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn collect_files_copies_used_media_and_opens() {
    let root = tmp_dir("pm-collect");
    let (mut s, _, _) = project(&root);
    let before: Vec<Vec<u8>> = (0..36).step_by(5).map(|f| frame_rgba(&mut s, f, 1.0).2).collect();
    let dest = root.join("Collected");
    let dry = s.execute("file.projectManager", json!({"destination": dest.to_string_lossy(), "dryRun": true})).unwrap();
    assert_eq!(dry["files"].as_array().unwrap().len(), 2, "the unused clip is excluded: {dry}");
    assert_eq!(dry["excluded"], json!(1));
    let size = |n: &str| std::fs::metadata(root.join("Media").join(n)).unwrap().len();
    assert_eq!(dry["originalBytes"].as_u64().unwrap(), size("a.mov") + size("b.mov"));
    assert!(!dest.exists(), "a dry run writes nothing");
    let r = s.execute("file.projectManager", json!({"destination": dest.to_string_lossy(), "wait": true})).unwrap();
    let jobs = s.execute("jobs.list", json!({})).unwrap();
    assert!(jobs[0]["result"].get("error").is_none(), "{jobs}");
    // the copy opens with its media next to it, and plays the same frames
    std::fs::rename(root.join("Media"), root.join("Media-gone")).unwrap();
    let mut t = opened(r["project"].as_str().unwrap());
    for it in t.project.items.values().filter_map(|i| i.as_media()) {
        let MediaRef::File { path } = &it.media else { panic!() };
        assert!(path.starts_with(&*dest.to_string_lossy()), "{path}");
        assert!(it.identity.is_some());
    }
    let after: Vec<Vec<u8>> = (0..36).step_by(5).map(|f| frame_rgba(&mut t, f, 1.0).2).collect();
    assert_eq!(before, after);
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn collect_skips_a_dangling_media_destination_link() {
    let root = tmp_dir("pm-dangling-media-link");
    let (mut s, items, _) = project(&root);
    let destination = root.join("Collected");
    std::fs::create_dir_all(&destination).unwrap();
    let occupied = destination.join("a.mov");
    let external = root.join("outside.mov");
    std::os::unix::fs::symlink(&external, &occupied).unwrap();

    let result = s.execute("file.projectManager", json!({"destination": destination, "wait": true})).unwrap();
    let jobs = s.execute("jobs.list", json!({})).unwrap();
    assert!(jobs[0]["result"].get("error").is_none(), "{jobs}");
    let copied = result["files"].as_array().unwrap().iter().find(|file| file["item"] == json!(items[0].0)).unwrap()["to"].as_str().unwrap();
    assert!(!external.exists(), "collection must not write through an existing link");
    assert_eq!(std::path::Path::new(copied), destination.join("a 2.mov"));
    assert!(std::path::Path::new(copied).is_file());
    assert_eq!(std::fs::read_link(&occupied).unwrap(), external);
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn collect_reopens_podcast_with_its_copied_primary_media() {
    let root = tmp_dir("pm-portable-clock");
    std::fs::create_dir_all(&root).unwrap();
    let (mut s, items, source_project) = project(&root);
    let seq = s.state.active_sequence.unwrap();
    let original_media = root.join("Media/a.mov").to_string_lossy().into_owned();
    let mut p = (*s.project).clone();
    let duplicate_media = p.item(items[0]).unwrap().as_media().unwrap().clone();
    let duplicate = p.add_item("a second imported instance", Label::Blue, ItemKind::Media(duplicate_media), None);
    let rate = FrameRate::FPS_24;
    let mut duplicate_clip = p.sequence(seq).unwrap().video_tracks[0].items.iter().find(|clip| clip.item == items[0]).unwrap().clone();
    duplicate_clip.id = ClipId(p.alloc_id());
    duplicate_clip.item = duplicate;
    duplicate_clip.start = rate.tick_of(36);
    duplicate_clip.source_in = rate.tick_of(32);
    duplicate_clip.duration = rate.tick_of(12);
    duplicate_clip.link = None;
    p.sequence_mut(seq).unwrap().video_tracks[0].items.push(duplicate_clip);
    p.podcast_episodes.insert(
        seq,
        PodcastEpisode {
            package_path: root.join("episode/edits.json").to_string_lossy().into_owned(),
            media_path: original_media.clone(),
            documents: Default::default(),
            warnings: Vec::new(),
            cut_review: Default::default(),
            source_sequence: None,
            applied_cuts: Vec::new(),
            sources: Vec::new(),
            applied_decisions: Vec::new(),
        },
    );
    let original = p.sequence(seq).unwrap().clone();
    let edited = p.new_sequence("Edited", original.settings.clone(), 1, 0, None);
    let mut clip = original.video_tracks[0].items.iter().find(|clip| clip.item == items[0]).unwrap().clone();
    clip.id = ClipId(p.alloc_id());
    clip.link = None;
    p.sequence_mut(edited).unwrap().video_tracks[0].items.push(clip);
    let mut edited_record = p.podcast_episodes[&seq].clone();
    edited_record.source_sequence = Some(seq);
    p.podcast_episodes.insert(edited, edited_record);
    s.project = std::sync::Arc::new(p);
    assert!(s.execute("podcast.episode.seek", json!({"seconds": 1.5})).is_ok(), "both imported instances share the original clock");
    s.execute("file.save", json!({"path": source_project})).unwrap();

    let dest = root.join("Collected");
    let result = s.execute("file.projectManager", json!({"destination": dest.to_string_lossy(), "wait": true})).unwrap();
    let jobs = s.execute("jobs.list", json!({})).unwrap();
    assert!(jobs[0]["result"].get("error").is_none(), "{jobs}");
    let mut names: Vec<_> = std::fs::read_dir(&dest).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    assert_eq!(names, ["a.mov", "b.mov", "p.assembly"], "the second imported instance reuses one physical copy");
    assert_eq!(s.project.podcast_episodes[&seq].media_path, original_media, "collect must not edit the open source project");
    std::fs::rename(root.join("Media"), root.join("Media-moved")).unwrap();

    let moved = root.join("Moved collection");
    std::fs::rename(&dest, &moved).unwrap();
    let copy = opened(moved.join(std::path::Path::new(result["project"].as_str().unwrap()).file_name().unwrap()).to_str().unwrap());
    let copied_media = match &copy.project.item(items[0]).unwrap().as_media().unwrap().media {
        MediaRef::File { path } => path,
        _ => panic!("primary source is not file media"),
    };
    assert_ne!(copied_media, &original_media);
    let copied_duplicate = match &copy.project.item(duplicate).unwrap().as_media().unwrap().media {
        MediaRef::File { path } => path,
        _ => panic!("second source is not file media"),
    };
    assert_eq!(copied_duplicate, copied_media, "two imports of one recording must keep one episode clock");
    assert_eq!(copy.project.podcast_episodes[&seq].media_path, *copied_media);
    assert_eq!(copy.project.podcast_episodes[&edited].media_path, *copied_media);
    assert_eq!(copy.project.podcast_episodes[&seq].package_path, root.join("episode/edits.json").to_string_lossy());
    let mut copy = copy;
    assert!(copy.execute("podcast.episode.seek", json!({"seconds": 1.0})).is_ok(), "the copied episode clock must map to its timeline");
    assert!(copy.execute("podcast.episode.seek", json!({"seconds": 1.5})).is_ok(), "later use of the second imported instance must map too");
    copy.execute("sequence.open", json!({"item": edited.0})).unwrap();
    assert!(copy.execute("podcast.episode.seek", json!({"seconds": 1.0})).is_ok(), "the retained Edited sequence keeps its source clock");
}

#[test]
fn consolidate_trims_to_used_ranges_with_handles() {
    let root = tmp_dir("pm-consolidate");
    let (mut s, items, _) = project(&root);
    let frames = [0i64, 5, 11, 12, 20, 35];
    let before: Vec<Vec<u8>> = frames.iter().map(|f| frame_rgba(&mut s, *f, 1.0).2).collect();
    let dest = root.join("Consolidated");
    let r = s
        .execute(
            "file.projectManager",
            json!({"destination": dest.to_string_lossy(), "mode": "consolidate", "handles": 4, "preset": "prores_hq", "wait": true}),
        )
        .unwrap();
    let trim = &r["files"].as_array().unwrap().iter().find(|f| f["item"] == json!(items[0].0)).unwrap()["trim"];
    let rate = assembly_time::FrameRate::FPS_24;
    assert_eq!(trim["start"], json!(rate.tick_of(16).0), "used from frame 20, 4 handle frames: {r}");
    assert_eq!(trim["end"], json!(rate.tick_of(36).0), "used through frame 31, 4 handles: {r}");
    assert!(r["resultBytes"].as_u64().unwrap() > 0);
    let jobs = s.execute("jobs.list", json!({})).unwrap();
    assert!(jobs[0]["result"].get("error").is_none(), "{jobs}");
    let mut t = opened(r["project"].as_str().unwrap());
    let a = t.project.item(items[0]).unwrap().as_media().unwrap().clone();
    assert_eq!(a.info.duration, rate.tick_of(20), "a.mov now holds only the used range");
    for (k, f) in frames.iter().enumerate() {
        let q = psnr(&frame_rgba(&mut t, *f, 1.0).2, &before[k]);
        assert!(q > 38.0, "frame {f}: {q:.1} dB");
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn collect_reapplies_custom_censor_without_original_package() {
    check_collected_censor(true);
    check_collected_censor(false);
}

fn check_collected_censor(applied: bool) {
    let root = tmp_dir("pm-censor-portable");
    let package = root.join("episode");
    std::fs::create_dir_all(&package).unwrap();
    let voice = assembly_media::wav::write_wav16(&vec![0.2; 16000], 1, 8000);
    let sound = assembly_media::wav::write_wav16(&vec![0.3; 800], 1, 8000);
    std::fs::write(package.join("voice.wav"), voice).unwrap();
    std::fs::write(package.join("sound.wav"), sound).unwrap();
    let sheet = json!({"version":1,"episode":{"id":"portable","title":"Portable","durationSeconds":2,"sources":[{"file":"voice.wav"}]},
        "edits":[{"id":"censor","kind":"censor","start":0.5,"end":1.0,"status":"approved","treatment":"custom"}]});
    let overrides = json!({"version":1,"episodeId":"portable","censorAssets":{"custom":"sound.wav"}});
    std::fs::write(package.join("edits.json"), sheet.to_string()).unwrap();
    std::fs::write(package.join("premiere-overrides.json"), overrides.to_string()).unwrap();
    let mut s = Session::default();
    s.execute("podcast.episode.import", json!({"path":package})).unwrap();
    let original = s.state.active_sequence.unwrap();
    if applied {
        s.execute("podcast.episode.applyEdits", json!({})).unwrap();
        s.execute("sequence.open", json!({"item":original.0})).unwrap();
    }
    let source = s.project.clone();
    let result = s.execute("file.projectManager", json!({"destination":root.join("Collected"),"wait":true})).unwrap();
    let jobs = s.execute("jobs.list", json!({})).unwrap();
    assert!(jobs[0]["result"].get("error").is_none(), "{jobs}");
    assert_eq!(*s.project, *source, "collection leaves source project untouched");
    std::fs::rename(&package, root.join("episode-offline")).unwrap();
    let moved = root.join("Moved collection");
    std::fs::rename(root.join("Collected"), &moved).unwrap();
    let project_file = std::path::Path::new(result["project"].as_str().unwrap()).file_name().unwrap();
    let mut copy = opened(moved.join(project_file).to_str().unwrap());
    assert_eq!(copy.project.podcast_episodes[&original].package_path, source.podcast_episodes[&original].package_path);
    assert_eq!(copy.project.podcast_episodes[&original].documents["edits.json"], source.podcast_episodes[&original].documents["edits.json"]);
    assert_eq!(
        copy.project.podcast_episodes[&original].documents["premiere-overrides.json"],
        source.podcast_episodes[&original].documents["premiere-overrides.json"]
    );
    copy.execute("sequence.open", json!({"item":original.0})).unwrap();
    let reapplied = copy.execute("podcast.episode.applyEdits", json!({}));
    assert!(reapplied.is_ok(), "collected custom censor must reapply with package offline: {reapplied:?}");
    let sound_item = copy.active_sequence().unwrap().audio_tracks.iter().find(|track| track.name == "Censor SFX").unwrap().items[0].item;
    let sound_path = match &copy.project.item(sound_item).unwrap().as_media().unwrap().media {
        MediaRef::File { path } => path.clone(),
        _ => panic!("censor is not file media"),
    };
    assert!(std::path::Path::new(&sound_path).starts_with(&moved));
    assert_eq!(std::fs::read(&sound_path).unwrap(), std::fs::read(root.join("episode-offline/sound.wav")).unwrap());
    let saved_elsewhere = root.join("Saved elsewhere.assembly");
    copy.execute("file.saveAs", json!({"path":saved_elsewhere})).unwrap();
    let mut saved = opened(saved_elsewhere.to_str().unwrap());
    let expected_clock = copy.project.podcast_episodes[&original].media_path.clone();
    assert_eq!(saved.project.podcast_episodes[&original].media_path, expected_clock, "Save As preserves available collected media");
    let alias: serde_json::Value = serde_json::from_str(&saved.project.podcast_episodes[&original].documents["native-collected-media.json"]).unwrap();
    let source_sound = package.join("sound.wav").to_string_lossy().into_owned();
    let collected_sound_item = alias[&source_sound]["items"].as_array().unwrap().last().unwrap().as_u64().unwrap();
    let manual_sound = root.join("manual.wav");
    std::fs::write(&manual_sound, assembly_media::wav::write_wav16(&vec![0.7; 800], 1, 8000)).unwrap();
    saved.execute("media.relink", json!({"item":collected_sound_item,"path":manual_sound,"force":true,"relinkOthers":false})).unwrap();
    saved.execute("sequence.open", json!({"item":original.0})).unwrap();
    saved.execute("podcast.episode.applyEdits", json!({})).unwrap();
    let manual_item = saved.active_sequence().unwrap().audio_tracks.iter().find(|track| track.name == "Censor SFX").unwrap().items[0].item;
    assert!(
        matches!(&saved.project.item(manual_item).unwrap().as_media().unwrap().media, MediaRef::File { path } if path == manual_sound.to_str().unwrap()),
        "manual sound relink takes precedence over manifest"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn collected_restore_rejects_wrong_identity_and_traversal() {
    let root = tmp_dir("pm-restore-safety");
    let (mut s, items, _) = project(&root);
    let seq = s.state.active_sequence.unwrap();
    let mut project = (*s.project).clone();
    project.podcast_episodes.insert(
        seq,
        PodcastEpisode {
            package_path: root.join("episode/edits.json").to_string_lossy().into_owned(),
            media_path: root.join("Media/a.mov").to_string_lossy().into_owned(),
            documents: Default::default(),
            warnings: Vec::new(),
            cut_review: Default::default(),
            source_sequence: None,
            applied_cuts: Vec::new(),
            sources: Vec::new(),
            applied_decisions: Vec::new(),
        },
    );
    s.project = std::sync::Arc::new(project);
    let destination = root.join("Collected");
    let result = s.execute("file.projectManager", json!({"destination":destination,"wait":true})).unwrap();
    let data = std::fs::read(result["project"].as_str().unwrap()).unwrap();
    let original = assembly_format::decode(&data).unwrap().project;
    std::fs::rename(root.join("Media"), root.join("Media-offline")).unwrap();
    let moved = root.join("Moved");
    std::fs::rename(&destination, &moved).unwrap();
    let moved_project = moved.join("p.assembly");
    std::fs::write(moved.join("a.mov"), b"wrong file with matching filename").unwrap();
    let mut restored = original.clone();
    crate::project_manager::restore_collected(&mut restored, moved_project.to_str().unwrap(), &*s.services).unwrap();
    assert_eq!(
        restored.item(items[0]).unwrap().as_media().unwrap().media,
        original.item(items[0]).unwrap().as_media().unwrap().media,
        "a different file with matching name must not be rebound"
    );
    assert_ne!(
        restored.item(items[1]).unwrap().as_media().unwrap().media,
        original.item(items[1]).unwrap().as_media().unwrap().media,
        "the matching fingerprint may follow the project"
    );
    let mut malicious = original.clone();
    let record = malicious.podcast_episodes.get_mut(&seq).unwrap();
    let mut manifest: serde_json::Value = serde_json::from_str(&record.documents["native-collected-media.json"]).unwrap();
    for entry in manifest.as_object_mut().unwrap().values_mut() {
        entry["relative"] = json!("../Moved/b.mov");
    }
    record.documents.insert("native-collected-media.json".into(), manifest.to_string().into());
    crate::project_manager::restore_collected(&mut malicious, moved_project.to_str().unwrap(), &*s.services).unwrap();
    assert_eq!(
        malicious.item(items[1]).unwrap().as_media().unwrap().media,
        original.item(items[1]).unwrap().as_media().unwrap().media,
        "manifest traversal cannot rebind a file"
    );
    let mut relinked = original.clone();
    let manual = root.join("manual.mov").to_string_lossy().into_owned();
    relinked.item_mut(items[1]).unwrap().as_media_mut().unwrap().media = MediaRef::File { path: manual.clone() };
    crate::project_manager::restore_collected(&mut relinked, moved_project.to_str().unwrap(), &*s.services).unwrap();
    assert!(
        matches!(&relinked.item(items[1]).unwrap().as_media().unwrap().media, MediaRef::File { path } if path == &manual),
        "load restoration must preserve a manually changed path even when unavailable"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn collect_skips_blank_censor_values_and_keeps_valid_sounds() {
    let root = tmp_dir("pm-blank-censor");
    let package = root.join("episode");
    std::fs::create_dir_all(&package).unwrap();
    let sound = assembly_media::wav::write_wav16(&vec![0.3; 800], 1, 8000);
    std::fs::write(package.join("voice.wav"), assembly_media::wav::write_wav16(&vec![0.2; 8000], 1, 8000)).unwrap();
    std::fs::write(package.join("sound.wav"), &sound).unwrap();
    std::fs::write(
        package.join("edits.json"),
        json!({"version":1,"episode":{"id":"blank-censors","title":"Blank settings","durationSeconds":1,
        "sources":[{"file":"voice.wav"}]},"edits":[]})
        .to_string(),
    )
    .unwrap();
    let overrides = json!({"version":1,"episodeId":"blank-censors","censorCustomPath":"",
        "censorAssets":{"unset":"","whitespace":"   ","beep":"sound.wav"}})
    .to_string();
    std::fs::write(package.join("premiere-overrides.json"), &overrides).unwrap();
    let mut session = Session::default();
    session.execute("podcast.episode.import", json!({"path":package})).unwrap();
    let source = session.project.clone();
    let collected = session.execute("file.projectManager", json!({"destination":root.join("Collected"),"wait":true}));
    assert!(collected.is_ok(), "blank censor settings are unset values, not episode-directory paths: {collected:?}");
    let jobs = session.execute("jobs.list", json!({})).unwrap();
    assert!(jobs[0]["result"].get("error").is_none(), "{jobs}");
    assert_eq!(session.project, source, "collection preserves source project");
    assert_eq!(std::fs::read(root.join("Collected/sound.wav")).unwrap(), sound, "a valid configured sound is still collected");
    let collected = opened(collected.unwrap()["project"].as_str().unwrap());
    assert_eq!(
        collected.project.podcast_episodes.values().next().unwrap().documents["premiere-overrides.json"].as_ref(),
        overrides,
        "blank settings stay byte-identical provenance"
    );
    let _ = std::fs::remove_dir_all(root);
}

/// PRJ-058: Rename Media Files to Match Clip Names — the copies are named after the clips (made
/// file-safe, one extension, unique), and the collected project opens with them.
#[test]
fn collect_renames_media_files_to_clip_names() {
    let root = tmp_dir("pm-rename");
    let (mut s, items, _) = project(&root);
    s.execute("metadata.set", json!({"item": items[0].0, "field": "Name", "value": "Interview: wide"})).unwrap();
    s.execute("metadata.set", json!({"item": items[1].0, "field": "Name", "value": "Interview: wide.mov"})).unwrap();
    let dest = root.join("Renamed");
    let p = json!({"destination": dest.to_string_lossy(), "renameToClipNames": true, "dryRun": true});
    let dry = s.execute("file.projectManager", p).unwrap();
    let mut names: Vec<String> = dry["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| std::path::Path::new(f["to"].as_str().unwrap()).file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names.len(), 2, "{dry}");
    assert!(names.iter().all(|n| n.starts_with("Interview_ wide") && n.ends_with(".mov") && !n.ends_with(".mov.mov")), "{names:?}");
    assert_ne!(names[0], names[1], "unique names");
    // off by default: the original file names
    let dry = s.execute("file.projectManager", json!({"destination": dest.to_string_lossy(), "dryRun": true})).unwrap();
    assert!(dry["files"].as_array().unwrap().iter().any(|f| f["to"].as_str().unwrap().ends_with("a.mov")), "{dry}");
    let r = s.execute("file.projectManager", json!({"destination": dest.to_string_lossy(), "renameToClipNames": true, "wait": true})).unwrap();
    let t = opened(r["project"].as_str().unwrap());
    assert!(t.project.items.values().filter_map(|i| i.as_media()).all(|m| matches!(&m.media, MediaRef::File { path } if path.contains("Interview_ wide"))));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn consolidate_converts_image_sequences_to_clips() {
    let root = tmp_dir("pm-convert-sequences");
    let source = root.join("Frames");
    std::fs::create_dir_all(&source).unwrap();
    let paths: Vec<_> = (0..3)
        .map(|n| {
            let path = source.join(format!("frame-{n:04}.png"));
            image::RgbaImage::from_pixel(32, 18, image::Rgba([40 + n as u8 * 80, 99, 7, 255])).save(&path).unwrap();
            path
        })
        .collect();
    let mut s = Session::default();
    s.execute("file.openDemoProject", json!({})).unwrap();
    s.execute("prefs.set", json!({"key": "media.indeterminateTimebase", "value": "25"})).unwrap();
    let imported = s.execute("file.importImageSequence", json!({"path": paths[0]})).unwrap();
    let item = ItemId(imported["items"][0].as_u64().unwrap());
    let end = s.active_sequence().unwrap().duration();
    s.execute("timeline.place", json!({"item": item.0, "track": "V1", "time": end.0})).unwrap();
    s.execute("file.saveAs", json!({"path": root.join("seq.assembly")})).unwrap();
    let dest = root.join("Consolidated");
    let file_of = |r: &serde_json::Value| r["files"].as_array().unwrap().iter().find(|f| f["item"] == json!(item.0)).unwrap().clone();
    // off (default): the frames are copied as they are
    let base = json!({"destination": dest, "mode": "consolidate", "handles": 0, "preset": "prores_hq", "dryRun": true});
    let off = s.execute("file.projectManager", base.clone()).unwrap();
    assert!(file_of(&off)["trim"].is_null(), "{off}");
    // collect ignores the option
    let mut collect = base.clone();
    collect["mode"] = json!("collect");
    collect["convertImageSequences"] = json!(true);
    assert!(file_of(&s.execute("file.projectManager", collect).unwrap())["trim"].is_null());
    // on: the used frames become one movie
    let mut on = base;
    on["convertImageSequences"] = json!(true);
    on["dryRun"] = json!(false);
    on["wait"] = json!(true);
    let r = s.execute("file.projectManager", on).unwrap();
    let f = file_of(&r);
    assert!(f["to"].as_str().unwrap().ends_with(".mov"), "{r}");
    let jobs = s.execute("jobs.list", json!({})).unwrap();
    assert!(jobs[0]["result"].get("error").is_none(), "{jobs}");
    let t = opened(r["project"].as_str().unwrap());
    let src = t.media.source_for(&t.project, item, &*t.services).unwrap();
    assert_eq!(src.info().kind, MediaKind::Movie);
    assert_eq!(src.info().duration, FrameRate::FPS_25.tick_of(3));
    for (frame, red) in [(0i64, 40u8), (2, 200)] {
        let pixels = src.video_frame(FrameRequest::full(src.info().frame_rate().tick_of(frame))).unwrap();
        let data = pixels.to_rgba8();
        assert!(data[0].abs_diff(red) < 12, "frame {frame}: red {} vs {red}", data[0]);
    }
    let _ = std::fs::remove_dir_all(&root);
}
