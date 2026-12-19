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

fn rendered_color(session: &mut Session) -> [u8; 4] {
    session.set_playhead(Tick::from_seconds_f64(1.0));
    session.render_program(1.0).unwrap().over_black_rgba8()[..4].try_into().unwrap()
}

#[test]
fn collected_structure_reapplies_original_payload_and_preserves_history() {
    let evidence = std::env::var_os("AP_STRUCTURE_EVIDENCE_DIR");
    let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let root = evidence
        .as_ref()
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join(format!("assembly-structure-{}-{unique}", std::process::id())));
    assert!(!root.exists(), "fixture directory must be new");
    let package = root.join("package");
    std::fs::create_dir_all(&package).unwrap();
    movie(&package.join("main.mov"), Generator::BarsAndTone, 8.0);
    let intro = package.join("intro.mov");
    movie(&intro, Generator::ColorMatte { color: [1.0, 0.0, 0.0, 1.0] }, 5.0);
    let sheet = json!({"version":1,"episode":{"id":"structure-portable","title":"Structure portability","durationSeconds":8,"sources":[{"file":"main.mov"}]},
        "edits":[],"structure":{"segments":[{"id":"intro","label":"Five-second intro"}]}});
    std::fs::write(package.join("edits.json"), sheet.to_string()).unwrap();
    let payload = json!({"inserts":[{"path":intro,"at":0,"durationSeconds":5,"segId":"intro"}]});
    let original_bytes = std::fs::read(&intro).unwrap();
    let mut source = Session::default();
    source.execute("podcast.episode.import", json!({"path":package})).unwrap();
    let original = source.state.active_sequence.unwrap();
    source.execute("podcast.episode.applyStructure", payload.clone()).unwrap();
    let collected = source.execute("file.projectManager", json!({"destination":root.join("Collected"),"wait":true})).unwrap();
    let jobs = source.execute("jobs.list", json!({})).unwrap();
    assert!(jobs[0]["result"].get("error").is_none(), "{jobs}");
    assert_eq!(std::fs::read(&intro).unwrap(), original_bytes, "source footage remains untouched");
    let filename = Path::new(collected["project"].as_str().unwrap()).file_name().unwrap();
    std::fs::rename(&package, root.join("package-offline")).unwrap();
    let moved = root.join("Moved collection");
    std::fs::rename(root.join("Collected"), &moved).unwrap();
    let mut copy = Session::default();
    let opened = copy.execute("file.open", json!({"path":moved.join(filename)})).unwrap();
    assert_eq!(opened["missingMedia"], 0);
    copy.execute("sequence.open", json!({"item":original.0})).unwrap();
    let before = copy.project.clone();
    let history = copy.history.undo.len();
    let reapplied = copy.execute("podcast.episode.applyStructure", payload.clone());
    assert!(reapplied.is_ok(), "original Structure payload must reapply after collection moves and original assets go offline: {reapplied:?}");
    let after = copy.project.clone();
    let edited = copy.state.active_sequence.unwrap();
    assert_eq!(copy.history.undo.len(), history + 1, "Structure reapply is one Undo");
    assert_eq!(copy.active_sequence().unwrap().duration(), Tick::from_seconds_f64(13.0));
    let red = rendered_color(&mut copy);
    assert!(red[0] > 240 && red[1] < 10 && red[2] < 10, "intro renders red: {red:?}");
    let record = &copy.project.podcast_episodes[&copy.state.active_sequence.unwrap()];
    let receipt: Value = serde_json::from_str(&record.documents["native-panel-structure.json"]).unwrap();
    assert_eq!(receipt["inserts"], payload["inserts"], "receipt preserves the original payload path");
    assert_eq!(record.documents["edits.json"], before.podcast_episodes[&original].documents["edits.json"]);
    assert_eq!(record.package_path, before.podcast_episodes[&original].package_path);
    copy.undo().unwrap();
    assert_eq!(copy.project, before, "Undo restores exact project");
    copy.redo().unwrap();
    assert_eq!(copy.project, after, "Redo restores exact project");
    copy.execute("sequence.open", json!({"item":edited.0})).unwrap();
    let saved = moved.join("reapplied.assembly");
    copy.execute("file.saveAs", json!({"path":saved})).unwrap();
    let mut reopened = Session::default();
    assert_eq!(reopened.execute("file.open", json!({"path":saved})).unwrap()["missingMedia"], 0);
    assert_eq!(rendered_color(&mut reopened), red, "intro pixels survive reopen");
    reopened.execute("sequence.open", json!({"item":original.0})).unwrap();
    let missing_before = reopened.project.clone();
    let missing_history = reopened.history.undo.len();
    assert!(reopened.execute("podcast.episode.applyStructure", json!({"inserts":[{"path":root.join("uncollected.mov"),"at":0,"durationSeconds":5}]})).is_err());
    assert_eq!(reopened.project, missing_before, "uncollected missing footage fails atomically");
    assert_eq!(reopened.history.undo.len(), missing_history);
    let aliases: Value = serde_json::from_str(&reopened.project.podcast_episodes[&original].documents["native-collected-media.json"]).unwrap();
    let item = aliases[intro.to_str().unwrap()]["items"][0].as_u64().unwrap();
    let collected_path = match &reopened.project.item(assembly_project::ItemId(item)).unwrap().as_media().unwrap().media {
        MediaRef::File { path } => std::path::PathBuf::from(path),
        _ => panic!("intro is not file media"),
    };
    let offline_copy = collected_path.with_file_name("intro-offline.mov");
    std::fs::rename(&collected_path, &offline_copy).unwrap();
    let mut missing_copy = Session::default();
    assert!(missing_copy.execute("file.open", json!({"path":saved})).unwrap()["missingMedia"].as_u64().unwrap() > 0);
    missing_copy.execute("sequence.open", json!({"item":original.0})).unwrap();
    let missing_project = missing_copy.project.clone();
    let missing_undo = missing_copy.history.undo.len();
    assert!(missing_copy.execute("podcast.episode.applyStructure", payload.clone()).is_err());
    assert_eq!(missing_copy.project, missing_project, "a missing collected intro fails atomically");
    assert_eq!(missing_copy.history.undo.len(), missing_undo);
    std::fs::rename(&offline_copy, &collected_path).unwrap();

    let alternate = root.join("manual-intro.mov");
    movie(&alternate, Generator::ColorMatte { color: [0.0, 0.0, 1.0, 1.0] }, 5.0);
    reopened.execute("media.relink", json!({"item":item,"path":alternate,"force":true,"relinkOthers":false})).unwrap();
    reopened.execute("podcast.episode.applyStructure", payload.clone()).unwrap();
    let blue = rendered_color(&mut reopened);
    assert!(blue[0] < 10 && blue[1] < 10 && blue[2] > 240, "manual relink wins and renders blue: {blue:?}");
    if evidence.is_some() {
        std::fs::write(root.join("original-structure-payload.json"), serde_json::to_vec_pretty(&payload).unwrap()).unwrap();
        std::fs::write(
            root.join("fixture-context.json"),
            serde_json::to_vec_pretty(&json!({"project":saved,"originalSequence":original.0,"introSourcePath":intro})).unwrap(),
        )
        .unwrap();
        println!("Preserved Structure fixture: {}", saved.display());
    } else {
        std::fs::remove_dir_all(root).unwrap();
    }
}
