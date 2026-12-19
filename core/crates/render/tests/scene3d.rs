//! 3D scene clips in the compositor, through the real `appa-scene-helper` (see `docs/scene3d.md`
//! to build it). Ignored by default: they need the helper binary and a GPU. Run with
//! `cargo test -p assembly-render --test scene3d -- --ignored`.

use std::path::{Path, PathBuf};

use assembly_project::{ItemId, ItemKind, Label, Project, Scene3d, SceneSource, SequenceSettings, TrackKind};
use assembly_render::{RenderOptions, render_sequence, scene3d};
use assembly_scene::{HelperConfig, SceneHelper, SceneLoad, vendor_dir};
use assembly_time::{FrameRate, Tick, TimeRange};

const RATE: FrameRate = FrameRate::FPS_30;
const SIDE: u32 = 64;

/// Canonical, as projects store it (`Scene3d::check` refuses `..` in a script path).
fn script(name: &str) -> PathBuf {
    std::fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../script-engine/scripts").join(name)).unwrap()
}

/// A 64x64 sequence holding one 3D clip of `source` (30 frames) on V1.
fn project(source: SceneSource) -> (Project, ItemId, ItemId) {
    let mut p = Project::new("scene3d");
    let seq = p.new_sequence("s", SequenceSettings { width: SIDE, height: SIDE, frame_rate: RATE, ..Default::default() }, 1, 0, None);
    let scene = Scene3d::new(source, String::new(), SIDE, SIDE, RATE, 30);
    let item = p.add_item("Scene", Label::Violet, ItemKind::Scene3d(Box::new(scene)), None);
    let clip = p.make_track_item(item, TrackKind::Video, Tick::ZERO, TimeRange::new(Tick::ZERO, RATE.tick_of(30)), RATE).unwrap();
    p.sequence_mut(seq).unwrap().video_tracks[0].items.push(clip);
    (p, seq, item)
}

fn preview(p: &Project, seq: ItemId, frame: i64) -> Vec<u8> {
    render_sequence(p, seq, RATE.tick_of(frame), RenderOptions::default(), &|_| None).to_rgba8()
}

/// The helper's own frame `n` of `script` (no app in between).
fn direct(script: &Path, n: u32) -> Vec<u8> {
    let cfg = HelperConfig::locate().unwrap();
    let vendor = vendor_dir(&cfg.exe);
    let mut h = SceneHelper::start(cfg).unwrap();
    h.load(SceneLoad {
        script: script.to_path_buf(),
        assets_dir: PathBuf::new(),
        vendor_dir: vendor,
        controls_json: "{}".into(),
        fps: 30,
        duration_frames: 30,
        seed: 0,
        width: SIDE,
        height: SIDE,
        frame_limit_ms: 5000,
        setup_limit_ms: 30_000,
        overrides: None,
        videos: Vec::new(),
        page: None,
    })
    .unwrap();
    h.frame_with_controls(n, SIDE, SIDE, "{}").unwrap().rgba
}

/// Same picture up to 8-bit round trips through linear premultiplied light.
fn assert_close(got: &[u8], want: &[u8]) {
    assert_eq!(got.len(), want.len());
    assert!(want.chunks_exact(4).any(|p| p[3] > 0), "the helper frame is blank");
    for (i, (g, w)) in got.chunks_exact(4).zip(want.chunks_exact(4)).enumerate() {
        let ok = g[3].abs_diff(w[3]) <= 2 && (w[3] < 32 || (0..3).all(|c| g[c].abs_diff(w[c]) <= 6));
        assert!(ok, "pixel {i}: preview {g:?} vs helper {w:?}");
    }
}

#[test]
#[ignore = "needs the appa-scene-helper binary and a GPU"]
fn preview_matches_the_helper_frame_and_recovers_from_a_killed_helper() {
    let path = script("particles2d.js");
    let (p, seq, item) = project(SceneSource::File { path: path.to_string_lossy().into() });
    assert_close(&preview(&p, seq, 10), &direct(&path, 10));

    // Kill the helper mid-playback: the next frame restarts it and still matches.
    let pid = scene3d::helper_pid(item).expect("a helper serves the clip");
    assert!(std::process::Command::new("kill").args(["-9", &pid.to_string()]).status().unwrap().success());
    assert_close(&preview(&p, seq, 11), &direct(&path, 11));
    assert_ne!(scene3d::helper_pid(item), Some(pid), "a new helper took over");
    assert!(scene3d::export_warnings(&p, seq).is_empty(), "{:?}", scene3d::export_warnings(&p, seq));
}

#[test]
#[ignore = "needs the appa-scene-helper binary and a GPU"]
fn failed_script_shows_the_placeholder_and_warns() {
    // broken.js draws a 10x10 square and throws at frame 5.
    let (p, seq, _) = project(SceneSource::File { path: script("broken.js").to_string_lossy().into() });
    let ok = preview(&p, seq, 4);
    assert_eq!(ok[3], 255, "the square");
    assert_eq!(ok[(SIDE as usize * 32 + 32) * 4 + 3], 0, "transparent elsewhere");
    let failed = preview(&p, seq, 5);
    assert!(failed.chunks_exact(4).all(|px| px[3] == 255), "the placeholder covers the frame");
    assert!(failed.chunks_exact(4).any(|px| px[0] > px[1] + 20), "dark red field");
    let warnings = scene3d::export_warnings(&p, seq);
    assert!(warnings.len() == 1 && warnings[0].starts_with("3D clip 'Scene' failed at 0:00: ") && warnings[0].contains("notDefinedAnywhere"), "{warnings:?}");
}

/// Finding 5: render reports the schema it learns, so the engine can fill a scene loaded before
/// its schema was known.
#[test]
#[ignore = "needs the appa-scene-helper binary and a GPU"]
fn render_reports_the_controls_schema() {
    let (p, seq, item) = project(SceneSource::Embedded { code: std::fs::read_to_string(script("particles2d.js")).unwrap() + "\n// schema report" });
    let Some(ItemKind::Scene3d(sc)) = p.item(item).map(|i| &i.kind) else { panic!("scene") };
    assert!(sc.controls_schema.is_null());
    preview(&p, seq, 0);
    let schema: serde_json::Value = serde_json::from_str(&assembly_scene::status::schema(sc.schema_key()).expect("reported")).unwrap();
    assert!(schema.get("count").is_some(), "{schema}");
}

#[test]
fn missing_script_warns_without_a_helper() {
    let (p, seq, _) = project(SceneSource::File { path: "/nonexistent/scenes/clip.js".into() });
    let warnings = scene3d::export_warnings(&p, seq);
    assert_eq!(warnings, vec!["3D clip 'Scene' is missing its script /nonexistent/scenes/clip.js".to_string()]);
}
