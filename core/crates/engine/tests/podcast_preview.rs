use assembly_engine::{Services, Session, podcast_decisions::preview_one, previews::PreviewStore};
use assembly_media::{Generator, generators::GeneratorSource};
use assembly_project::ClipId;
use assembly_time::{FrameRate, Tick};
use serde_json::json;
use std::sync::Arc;
struct Files;
impl Services for Files {
    fn read_file(&self, path: &str) -> std::io::Result<Vec<u8>> {
        match path {
            "/episode/edits.json" => Ok(serde_json::to_vec(
                &json!({"version":2,"episode":{"id":"preview","title":"Preview regression","durationSeconds":6,"sources":[{"id":"main","role":"video","file":"source.camera"}]},"edits":[
                    {"id":"trim","kind":"cut","start":5,"end":5.5,"status":"approved"},
                {"id":"mute","kind":"censor","start":2,"end":3,"treatment":"mute"},
                    {"id":"beep","kind":"censor","start":2,"end":3,"treatment":"beep"},
                    {"id":"cut","kind":"censor","start":2,"end":3,"treatment":"cut"},
                    {"id":"punch","kind":"punch_in","start":2,"end":3,"scale":150}
                ]}),
            )
            .unwrap()),
            "/episode/source.camera" => Ok(vec![1]),
            _ => Err(std::io::ErrorKind::NotFound.into()),
        }
    }
    fn write_file(&self, _: &str, _: &[u8]) -> std::io::Result<()> {
        panic!("A preview may not write source files")
    }
}
fn fixture() -> Session {
    let mut s = Session::new(Arc::new(Files));
    s.media.register_opener(|name, _| {
        name.ends_with(".camera").then(|| {
            Ok(Arc::new(GeneratorSource::new(Generator::BarsAndTone, 640, 360, FrameRate::FPS_25, Tick::from_seconds_f64(6.0))) as assembly_media::SharedSource)
        })
    });
    s.execute("podcast.episode.import", json!({"path":"/episode"})).unwrap();
    s
}
#[test]
fn temporary_treatments_render_audio_and_preserve_project_history_and_serialization() {
    let mut s = fixture();
    s.set_playhead(Tick::from_seconds_f64(4.0));
    let original = s.project.clone();
    let history = s.history.undo.len();
    let revision = s.revision;
    let state = s.state.clone();
    let sequence = s.state.active_sequence.unwrap();
    let saved = assembly_format::encode(&s.project, true).unwrap();
    let sample = |project: &Arc<assembly_project::Project>| {
        let provider = s.media.provider(project.clone(), s.services.clone());
        PreviewStore::temp().mix(project, sequence, 120000, 1000, &provider).channels[0].clone()
    };
    let original_audio = sample(&original);
    assert!(original_audio.iter().any(|n| n.abs() > 0.01));
    for id in ["mute", "beep", "cut", "punch"] {
        let (project, before, after, _) = preview_one(&s, id, 1.0).unwrap();
        assert_eq!(before[0].start, Tick::from_seconds_f64(1.0));
        assert_eq!(before[0].end(), Tick::from_seconds_f64(4.0));
        match id {
            "mute" => assert!(sample(&project).iter().all(|n| n.abs() < 0.00001)),
            "beep" => {
                let audio = sample(&project);
                assert!(audio.iter().any(|n| n.abs() > 0.01));
                assert_ne!(audio, original_audio);
            }
            "cut" => {
                assert_eq!(project, original);
                assert_eq!(after.len(), 2);
                assert_eq!(after[0].end(), Tick::from_seconds_f64(2.0));
                assert_eq!(after[1].start, Tick::from_seconds_f64(3.0));
            }
            "punch" => {
                let q = project.sequence(sequence).unwrap();
                assert!(q.video_tracks.iter().flat_map(|t| &t.items).any(|c| c.effects.iter().any(|e| e.effect == "motion")));
                assert_eq!(sample(&project), original_audio);
            }
            _ => unreachable!(),
        }
        assert_eq!(s.project, original);
        assert_eq!(s.history.undo.len(), history);
        assert_eq!(s.revision, revision);
        assert_eq!(serde_json::to_value(&s.state).unwrap(), serde_json::to_value(&state).unwrap());
        assert_eq!(assembly_format::encode(&s.project, true).unwrap(), saved);
    }
}
#[test]
fn temporary_preview_rejects_interior_gaps_repeats_retiming_and_reordered_ranges() {
    for mode in ["gap", "repeat", "retime", "reorder"] {
        let mut s = fixture();
        s.edit_sequence("Change recording", |q, ctx, _| {
            for t in q.all_tracks_mut().filter(|t| !t.items.is_empty()) {
                let original = t.items[0].clone();
                let head = &mut t.items[0];
                head.duration = Tick::from_seconds_f64(2.0);
                let mut middle = original.clone();
                middle.id = ClipId(ctx.alloc());
                middle.start = Tick::from_seconds_f64(2.0);
                middle.source_in = middle.start;
                middle.duration = Tick::from_seconds_f64(1.0);
                if mode == "retime" {
                    middle.speed = 0.5;
                }
                if mode == "reorder" {
                    middle.source_in = Tick::from_seconds_f64(4.0);
                }
                if mode != "gap" {
                    t.items.push(middle);
                }
                let mut tail = original.clone();
                tail.id = ClipId(ctx.alloc());
                tail.start = Tick::from_seconds_f64(3.0);
                tail.source_in = tail.start;
                tail.duration = Tick::from_seconds_f64(3.0);
                t.items.push(tail);
                if mode == "repeat" {
                    let mut repeat = original;
                    repeat.id = ClipId(ctx.alloc());
                    repeat.start = Tick::from_seconds_f64(6.0);
                    repeat.source_in = Tick::from_seconds_f64(2.0);
                    repeat.duration = Tick::from_seconds_f64(1.0);
                    t.items.push(repeat);
                }
            }
            Ok(())
        })
        .unwrap();
        let original = s.project.clone();
        let history = s.history.undo.len();
        assert!(preview_one(&s, "mute", 1.0).is_err(), "{mode}");
        assert_eq!(s.project, original);
        assert_eq!(s.history.undo.len(), history);
    }
}
#[test]
fn temporary_preview_rejects_bad_context_unknown_decision_and_edited_version() {
    let mut s = fixture();
    for context in [0.0, -1.0, 31.0, f64::NAN, f64::INFINITY] {
        assert!(preview_one(&s, "mute", context).is_err());
    }
    assert!(preview_one(&s, "unknown", 1.0).is_err());
    s.execute("podcast.episode.applyCuts", json!({})).unwrap();
    assert!(preview_one(&s, "mute", 1.0).is_err());
}
