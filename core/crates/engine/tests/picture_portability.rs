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
fn collected_picture_background_reapplies_with_original_offline() {
    let root = std::env::temp_dir().join(format!(
        "assembly-picture-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    let package = root.join("package");
    std::fs::create_dir_all(&package).unwrap();
    movie(&package.join("main.mov"), Generator::BarsAndTone, 2.0);
    let background = package.join("background.png");
    image::RgbaImage::from_pixel(64, 36, image::Rgba([220u8, 30, 20, 255])).save(&background).unwrap();
    let bytes = std::fs::read(&background).unwrap();
    std::fs::write(
        package.join("edits.json"),
        json!({"version":1,"episode":{"id":"picture-portable","title":"Picture portability","durationSeconds":2,"sources":[{"file":"main.mov"}]},"edits":[]})
            .to_string(),
    )
    .unwrap();
    let payload = json!({"layers":[{"srcTrack":0,"spec":{},"on":[[0,2]],"background":background}]});
    let mut source = Session::default();
    source.execute("podcast.episode.import", json!({"path":package})).unwrap();
    let sequence = source.state.active_sequence.unwrap();
    source.execute("podcast.episode.applyPanelPicture", payload.clone()).unwrap();
    let collected = source.execute("file.projectManager", json!({"destination":root.join("Collected"),"wait":true})).unwrap();
    assert!(source.execute("jobs.list", json!({})).unwrap()[0]["result"].get("error").is_none());
    assert_eq!(std::fs::read(&background).unwrap(), bytes);
    let filename = Path::new(collected["project"].as_str().unwrap()).file_name().unwrap();
    std::fs::rename(&package, root.join("package-offline")).unwrap();
    let moved = root.join("Moved");
    std::fs::rename(root.join("Collected"), &moved).unwrap();
    let mut copy = Session::default();
    assert_eq!(copy.execute("file.open", json!({"path":moved.join(filename)})).unwrap()["missingMedia"], 0);
    copy.execute("sequence.open", json!({"item":sequence.0})).unwrap();
    let before = copy.project.clone();
    let history = copy.history.undo.len();
    let result = copy.execute("podcast.episode.applyPanelPicture", payload.clone());
    assert!(result.is_ok(), "obsolete original background must resolve after collection/move: {result:?}");
    let after = copy.project.clone();
    assert_eq!(copy.history.undo.len(), history + 1);
    copy.undo().unwrap();
    assert_eq!(copy.project, before);
    copy.redo().unwrap();
    assert_eq!(copy.project, after);
    let saved = moved.join("reapplied.assembly");
    copy.execute("file.saveAs", json!({"path":saved})).unwrap();
    let mut reopened = Session::default();
    assert_eq!(reopened.execute("file.open", json!({"path":saved})).unwrap()["missingMedia"], 0);
    reopened.execute("podcast.episode.applyPanelPicture", payload).unwrap();
    let aliases: Value = serde_json::from_str(&reopened.project.podcast_episodes[&sequence].documents["native-collected-media.json"]).unwrap();
    let item = aliases[background.to_str().unwrap()]["items"][0].as_u64().unwrap();
    let alternate = root.join("manual-background.png");
    image::RgbaImage::from_pixel(64, 36, image::Rgba([10u8, 20, 240, 255])).save(&alternate).unwrap();
    reopened.execute("media.relink", json!({"item":item,"path":alternate,"force":true,"relinkOthers":false})).unwrap();
    reopened.execute("podcast.episode.applyPanelPicture", json!({"layers":[{"srcTrack":0,"spec":{},"on":[[0,2]],"background":background}]})).unwrap();
    let backdrop = reopened.active_sequence().unwrap().video_tracks.iter().find(|track| track.name == "Picture backdrop").unwrap();
    assert!(
        matches!(&reopened.project.item(backdrop.items[0].item).unwrap().as_media().unwrap().media, MediaRef::File {path} if path == alternate.to_str().unwrap()),
        "manual relink takes precedence"
    );
    let before = reopened.project.clone();
    assert!(
        reopened
            .execute("podcast.episode.applyPanelPicture", json!({"layers":[{"srcTrack":0,"spec":{},"on":[[0,2]],"background":root.join("missing.png")}]}))
            .is_err()
    );
    assert_eq!(reopened.project, before);
    std::fs::remove_dir_all(root).unwrap();
}
