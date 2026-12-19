use std::sync::Arc;

use assembly_engine::Session;
use assembly_media::{Generator, MediaSource, generators::GeneratorSource};
use assembly_project::{ItemKind, Label, MediaClip, MediaRef, Project, SequenceSettings, TrackKind};
use assembly_time::{FrameRate, Tick, TimeRange};
use serde_json::json;

const RATE: FrameRate = FrameRate::FPS_24;

fn frame(value: i64) -> Tick {
    RATE.tick_of(value)
}

#[test]
fn ripple_delete_caption_union_is_one_history_and_survives_reopen() {
    check_ripple(false);
}

#[test]
fn ripple_delete_markers_follow_overlapping_union_and_history() {
    check_ripple(true);
}

fn check_ripple(markers: bool) {
    let source = GeneratorSource::new(Generator::BarsAndTone, 32, 18, RATE, frame(240));
    let mut project = Project::new("Ripple acceptance");
    let media = project.add_item(
        "Native source",
        Label::Blue,
        ItemKind::Media(MediaClip {
            media: MediaRef::Generator(Generator::BarsAndTone),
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
    let seq = project.new_sequence("Timeline", SequenceSettings { frame_rate: RATE, width: 32, height: 18, ..Default::default() }, 2, 2, None);
    let mut selected = Vec::new();
    for (index, start, duration) in [(0, 24, 48), (1, 48, 48)] {
        let link = project.alloc_id();
        for kind in [TrackKind::Video, TrackKind::Audio] {
            let mut deleted = project.make_track_item(media, kind, frame(start), TimeRange::new(frame(start), frame(duration)), RATE).unwrap();
            deleted.link = Some(link);
            if kind == TrackKind::Video {
                selected.push(deleted.id.0);
            }
            let mut later = project.make_track_item(media, kind, frame(144), TimeRange::new(frame(144), frame(24)), RATE).unwrap();
            for clip in [&mut deleted, &mut later] {
                for effect in &mut clip.effects {
                    assembly_project::resolve_auto_points(effect, (32, 18), (32, 18));
                }
            }
            let q = project.sequence_mut(seq).unwrap();
            let track = match kind {
                TrackKind::Video => &mut q.video_tracks[index],
                _ => &mut q.audio_tracks[index],
            };
            track.items.extend([deleted, later]);
        }
    }
    for start in [12, 144] {
        let id = project.alloc_id();
        project.sequence_mut(seq).unwrap().markers.push(assembly_project::Marker {
            id: assembly_project::MarkerId(id),
            start: frame(start),
            duration: Tick::ZERO,
            name: "Chapter".into(),
            comment: String::new(),
            kind: assembly_project::MarkerKind::Chapter,
            color: Label::Blue,
        });
    }
    let mut session = Session::default();
    session.state.ripple_sequence_markers = markers;
    session.project = Arc::new(project);
    session.state.active_sequence = Some(seq);
    session.state.open_sequences = vec![seq];
    session.execute("captions.add", json!({"seconds":6,"durationSeconds":1,"text":"Keep this caption synced"})).unwrap();
    let before = session.project.clone();
    let history = session.history.undo.len();
    session.execute("edit.rippleDelete", json!({"clips":selected})).unwrap();
    let after = session.project.clone();
    assert_eq!(session.history.undo.len(), history + 1, "one native ripple action creates one Undo entry");
    let q = session.active_sequence().unwrap();
    for track in q.all_tracks() {
        assert_eq!(track.items.len(), 1, "linked audio partners are removed with selected video");
        assert_eq!(track.items[0].start, frame(72), "overlapping selected intervals remove their union once");
    }
    assert_eq!(q.caption_tracks[0].captions[0].start, frame(72));
    assert_eq!(q.markers[0].start, frame(12), "markers before deleted time stay put");
    assert_eq!(q.markers[1].start, frame(if markers { 72 } else { 144 }), "enabled sequence markers follow the same union; disabled markers stay put");
    session.undo().unwrap();
    assert_eq!(session.project, before, "Undo restores the exact project");
    session.redo().unwrap();
    assert_eq!(session.project, after, "Redo restores the exact ripple result");
    let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let variant = if markers { "markers" } else { "captions" };
    let folder = std::env::temp_dir().join(format!("assembly-ripple-{variant}-{}-{unique}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let path = folder.join("ripple.assembly");
    session.execute("file.saveAs", json!({"path":path})).unwrap();
    assert_eq!(session.active_sequence().unwrap().markers[1].start, frame(if markers { 72 } else { 144 }), "save preserves marker timing in memory");
    let saved = assembly_format::decode(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(saved.project.sequence(seq).unwrap().markers[1].start, frame(if markers { 72 } else { 144 }), "save writes marker timing");
    let mut reopened = Session::default();
    let result = reopened.execute("file.open", json!({"path":path})).unwrap();
    assert_eq!(result["missingMedia"], 0);
    assert_eq!(reopened.active_sequence().unwrap(), session.active_sequence().unwrap(), "native timing survives save/reopen");
    std::fs::remove_dir_all(folder).unwrap();
}
