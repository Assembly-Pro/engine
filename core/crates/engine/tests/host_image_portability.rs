use std::path::Path;
use std::sync::Arc;

use assembly_engine::Session;
use assembly_media::{Generator, MediaSource, generators::GeneratorSource};
use assembly_project::{ItemKind, Label, MediaClip, MediaRef, Project, SequenceSettings, TrackKind};
use assembly_time::{FrameRate, Tick, TimeRange};
use serde_json::{Value, json};

fn movie(path: &Path, generator: Generator, seconds: f64) {
    let rate = FrameRate::FPS_24;
    let duration = Tick::from_seconds_f64(seconds);
    let source = Arc::new(GeneratorSource::new(generator.clone(), 64, 36, rate, duration));
    let mut project = Project::new("Fixture media");
    let item = project.add_item(
        "Native source",
        Label::Blue,
        ItemKind::Media(MediaClip {
            media: MediaRef::Generator(generator),
            info: source.info().clone(),
            interpret: Default::default(),
            mark_in: None,
            mark_out: None,
            markers: Vec::new(),
            offline: false,
            proxy: None,
            identity: None,
        }),
        None,
    );
    let seq = project.new_sequence("Media", SequenceSettings { width: 64, height: 36, frame_rate: rate, ..Default::default() }, 1, 1, None);
    for kind in [TrackKind::Video, TrackKind::Audio] {
        if kind == TrackKind::Audio && source.info().audio.is_none() {
            continue;
        }
        let mut clip = project.make_track_item(item, kind, Tick::ZERO, TimeRange::new(Tick::ZERO, duration), rate).unwrap();
        for effect in &mut clip.effects {
            assembly_project::resolve_auto_points(effect, (64, 36), (64, 36));
        }
        let q = project.sequence_mut(seq).unwrap();
        match kind {
            TrackKind::Video => q.video_tracks[0].items.push(clip),
            _ => q.audio_tracks[0].items.push(clip),
        }
    }
    let provider = move |id| (id == item).then(|| source.clone() as assembly_media::SharedSource);
    assembly_export::export(
        &Arc::new(project),
        seq,
        &assembly_export::ExportSettings { format: assembly_export::Format::ProRes, path: path.to_string_lossy().into_owned(), ..Default::default() },
        &provider,
        &Default::default(),
    )
    .unwrap();
}

#[test]
fn applied_host_image_source_survives_collection_move_and_recollection() {
    let root = std::env::temp_dir().join(format!(
        "assembly-host-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    let package = root.join("package");
    std::fs::create_dir_all(&package).unwrap();
    movie(&package.join("main.mov"), Generator::BarsAndTone, 2.0);
    let host = package.join("host.png");
    let raster = package.join("flattened.png");
    image::RgbaImage::from_pixel(64, 36, image::Rgba([220u8, 30, 20, 255])).save(&host).unwrap();
    image::RgbaImage::from_pixel(64, 36, image::Rgba([10u8, 20, 40, 255])).save(&raster).unwrap();
    let bytes = std::fs::read(&host).unwrap();
    std::fs::write(
        package.join("edits.json"),
        json!({"version":1,"episode":{"id":"host-portable","title":"Host portability","durationSeconds":2,"sources":[{"file":"main.mov"}]},"edits":[]})
            .to_string(),
    )
    .unwrap();
    let payload = json!({"group":"broll","overlays":[{"id":"host","start":0,"end":2,"assetPath":raster,"recipe":{"hostImage":{"asset":host}}}]});
    let mut source = Session::default();
    source.execute("podcast.episode.import", json!({"path":package})).unwrap();
    let sequence = source.state.active_sequence.unwrap();
    source.execute("podcast.episode.placePanelMedia", payload.clone()).unwrap();
    let before = source.project.clone();
    let collected = source.execute("file.projectManager", json!({"destination":root.join("Collected"),"wait":true})).unwrap();
    assert!(source.execute("jobs.list", json!({})).unwrap()[0]["result"].get("error").is_none());
    assert_eq!(source.project, before);
    assert_eq!(std::fs::read(&host).unwrap(), bytes);
    let filename = Path::new(collected["project"].as_str().unwrap()).file_name().unwrap();
    std::fs::rename(&package, root.join("package-offline")).unwrap();
    let moved = root.join("Moved");
    std::fs::rename(root.join("Collected"), &moved).unwrap();
    let mut copy = Session::default();
    assert_eq!(copy.execute("file.open", json!({"path":moved.join(filename)})).unwrap()["missingMedia"], 0);
    let path = assembly_engine::project_manager::collected_asset(
        &copy.project,
        copy.project.podcast_episodes[&sequence].package_path.as_str(),
        host.to_str().unwrap(),
    )
    .expect("applied host source must be collected for regeneration");
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    let recipe: Value = serde_json::from_str(&copy.project.podcast_episodes[&sequence].documents["native-panel-media.json"]).unwrap();
    assert_eq!(recipe["broll"][0]["recipe"]["hostImage"]["asset"], json!(host));
    let regenerated = moved.join("regenerated.png");
    std::fs::write(&regenerated, std::fs::read(&path).unwrap()).unwrap();
    let mut reapply = payload;
    reapply["overlays"][0]["assetPath"] = json!(regenerated);
    let before = copy.project.clone();
    let history = copy.history.undo.len();
    copy.execute("podcast.episode.placePanelMedia", reapply).unwrap();
    let after = copy.project.clone();
    assert_eq!(copy.history.undo.len(), history + 1);
    copy.undo().unwrap();
    assert_eq!(copy.project, before);
    copy.redo().unwrap();
    assert_eq!(copy.project, after);
    let second = copy.execute("file.projectManager", json!({"destination":root.join("Recollected"),"wait":true})).unwrap();
    assert!(copy.execute("jobs.list", json!({})).unwrap()[0]["result"].get("error").is_none());
    let second_name = Path::new(second["project"].as_str().unwrap()).file_name().unwrap();
    std::fs::rename(&moved, root.join("Moved-offline")).unwrap();
    let mut reopened = Session::default();
    assert_eq!(reopened.execute("file.open", json!({"path":root.join("Recollected").join(second_name)})).unwrap()["missingMedia"], 0);
    let path = assembly_engine::project_manager::collected_asset(
        &reopened.project,
        reopened.project.podcast_episodes[&sequence].package_path.as_str(),
        host.to_str().unwrap(),
    )
    .unwrap();
    assert_eq!(std::fs::read(path).unwrap(), bytes);
    std::fs::remove_dir_all(root).unwrap();
}
