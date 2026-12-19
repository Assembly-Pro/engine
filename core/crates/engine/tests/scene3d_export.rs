//! A 3D scene clip exports with its sequence (PNG Sequence through `file.exportMedia`), and a
//! broken one exports its placeholder with a warning. Ignored by default: needs the
//! `appa-scene-helper` binary and a GPU (`docs/scene3d.md`).

use std::sync::Arc;

use assembly_engine::Session;
use assembly_project::{ItemId, ItemKind, Label, Project, Scene3d, SceneSource, SequenceSettings, TrackKind};
use assembly_time::{FrameRate, Tick, TimeRange};
use serde_json::json;

const RATE: FrameRate = FrameRate::FPS_30;

/// Left half red, right half transparent; throws from frame `fail_at` on.
fn session(fail_at: u32) -> (Session, ItemId) {
    let code = format!(
        "export function render(frame, api) {{ if (frame >= {fail_at}) notDefinedAnywhere(); const c = api.canvas.getContext('2d'); \
         c.clearRect(0, 0, api.width, api.height); c.fillStyle = '#ff0000'; c.fillRect(0, 0, api.width / 2, api.height); }}"
    );
    let mut p = Project::new("scene3d export");
    let seq = p.new_sequence("s", SequenceSettings { width: 32, height: 32, frame_rate: RATE, ..Default::default() }, 1, 0, None);
    let scene = Scene3d::new(SceneSource::Embedded { code }, String::new(), 32, 32, RATE, 3);
    let item = p.add_item("Red", Label::Violet, ItemKind::Scene3d(Box::new(scene)), None);
    let clip = p.make_track_item(item, TrackKind::Video, Tick::ZERO, TimeRange::new(Tick::ZERO, RATE.tick_of(3)), RATE).unwrap();
    p.sequence_mut(seq).unwrap().video_tracks[0].items.push(clip);
    let mut s = Session::default();
    s.project = Arc::new(p);
    s.state.active_sequence = Some(seq);
    (s, seq)
}

fn export(s: &mut Session, seq: ItemId, dir: &std::path::Path) -> Vec<Vec<u8>> {
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir).unwrap();
    let path = dir.join("Scene").to_string_lossy().to_string();
    s.execute("file.exportMedia", json!({"preset": "PNG Sequence", "sequence": seq.0, "path": path, "wait": true})).unwrap();
    let mut files: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()).collect();
    files.sort();
    let frames = files
        .iter()
        .map(|f| {
            let src = assembly_media::open_bytes("f.png", std::fs::read(f).unwrap().into(), &[]).unwrap();
            let v = src.video_frame(assembly_media::FrameRequest { time: Tick::ZERO, scale: 1.0 }).unwrap();
            v.to_rgba8()
        })
        .collect();
    let _ = std::fs::remove_dir_all(dir);
    frames
}

fn dir(name: &str) -> std::path::PathBuf {
    assembly_testkit::workspace_root().join("target/export-tests").join(format!("scene3d-{name}-{}", std::process::id()))
}

#[test]
#[ignore = "needs the appa-scene-helper binary and a GPU"]
fn scene_clip_is_in_the_exported_frames() {
    let (mut s, seq) = session(1000);
    let frames = export(&mut s, seq, &dir("ok"));
    assert_eq!(frames.len(), 3);
    for f in &frames {
        let px = |x: usize, y: usize| &f[(y * 32 + x) * 4..(y * 32 + x) * 4 + 4];
        assert!(px(4, 16)[0] > 240 && px(4, 16)[1] < 16, "red left half: {:?}", px(4, 16));
        assert!(px(28, 16)[0] < 16, "nothing on the right: {:?}", px(28, 16));
    }
    assert!(!s.drain_events().iter().any(|e| format!("{e:?}").contains("Export warning")));
}

#[test]
#[ignore = "needs the appa-scene-helper binary and a GPU"]
fn broken_scene_clip_exports_the_placeholder_and_warns() {
    let (mut s, seq) = session(1);
    // A preview frame records the failure, as playback would before an export.
    let _ = assembly_render::render_sequence(&s.project, seq, RATE.tick_of(2), Default::default(), &|_| None);
    let frames = export(&mut s, seq, &dir("broken"));
    assert_eq!(frames.len(), 3);
    assert!(frames[0][(16 * 32 + 4) * 4] > 240, "frame 0 renders");
    assert!(frames[2][(16 * 32 + 28) * 4] > 20, "frame 2 is the placeholder");
    let events = format!("{:?}", s.drain_events());
    assert!(events.contains("Export warning: 3D clip 'Red' failed at 0:00"), "{events}");
}
