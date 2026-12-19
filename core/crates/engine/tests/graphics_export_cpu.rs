//! Motion graphics in exports follow Export ▸ GPU rendering: with the default (Off) an export
//! renders its graphics on the CPU reference, never on appa-motion's GPU compositor, so its bytes
//! do not depend on the machine, on whether the graphics device has started, or on what played
//! before (`assembly_media::cancel::cpu_rendering`). With `"gpu": "auto"` graphics may use the
//! GPU. Its own test binary: the GPU frame counter is process-wide.

use assembly_engine::Session;
use assembly_media::FrameRequest;
use assembly_project::ItemId;
use assembly_time::Tick;
use serde_json::json;

fn session() -> (Session, ItemId) {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width": 320, "height": 180, "fps": 30})).unwrap();
    let spec = json!({"root": "R", "comps": {"R": {"size": [320, 180], "fps": 30, "duration": 1, "layers": [
        {"name": "T", "text": {"text": "Exact", "size": 30, "fill": "#ffffff"}, "position": {"keys": [[0, [60, 60]], [1, [200, 120], "ease"]]},
         "opacity": {"keys": [[0, 20], [1, 100]]}},
        {"name": "S", "shape": [{"ellipse": {"size": [90, 60]}}, {"fill": {"color": "#e04020"}}, {"stroke": {"color": "#ffffff", "width": 3}}],
         "position": [160, 90], "rotation": {"keys": [[0, 0], [1, 90]]}, "effects": [{"Gaussian Blur": {"blurriness": 6}}, {"Glow": {}}]},
        {"name": "Bg", "solid": {"color": "#202030", "size": [320, 180]}, "opacity": 60}
    ]}}});
    let item = ItemId(s.execute("podcast.graphic.fromSpec", json!({"spec": spec, "time": 0})).unwrap()["item"].as_u64().unwrap());
    (s, item)
}

fn export(s: &mut Session, path: &std::path::Path, gpu: &str) -> Vec<u8> {
    s.execute(
        "file.exportMedia",
        json!({"path": path.to_string_lossy(), "format": "prores", "settings": {"hardwareEncoding": false, "gpu": gpu}, "wait": true}),
    )
    .unwrap();
    if let Some(e) = s.jobs.last().and_then(|j| j.progress.error.lock().ok().and_then(|g| g.clone())) {
        panic!("export failed: {e}");
    }
    std::fs::read(path).unwrap()
}

#[test]
fn default_exports_render_graphics_on_the_cpu_whatever_played_before() {
    if !assembly_engine::podcast_graphics::gpu_available() {
        eprintln!("SKIPPED: no graphics GPU");
        return;
    }
    let dir = std::env::temp_dir().join(format!("fc-graphics-export-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();

    // a fresh session, nothing played: the CPU reference
    let (mut fresh, _) = session();
    let n0 = assembly_engine::podcast_graphics::gpu_frames();
    let reference = export(&mut fresh, &dir.join("fresh.mov"), "off");
    assert_eq!(assembly_engine::podcast_graphics::gpu_frames(), n0, "a default export composited graphics on the GPU");

    // a session whose graphic played on the GPU first (its pool's layer cache is warm)
    let (mut played, item) = session();
    let src = played.media.source_for(&played.project, item, &*played.services).expect("graphic source");
    for f in 0..30 {
        src.video_frame(FrameRequest::full(Tick::from_seconds_f64(f64::from(f) / 30.0))).unwrap();
    }
    let n1 = assembly_engine::podcast_graphics::gpu_frames();
    assert!(n1 > n0, "playback composites graphics on the GPU");
    let after_play = export(&mut played, &dir.join("played.mov"), "off");
    assert_eq!(assembly_engine::podcast_graphics::gpu_frames(), n1, "a default export composited graphics on the GPU");
    assert!(after_play == reference, "default export bytes depend on what played before");

    // opting in lets graphics use the GPU
    let (mut auto, _) = session();
    let _ = export(&mut auto, &dir.join("auto.mov"), "auto");
    assert!(assembly_engine::podcast_graphics::gpu_frames() > n1, "gpu: auto renders graphics on the GPU");
    let _ = std::fs::remove_dir_all(&dir);
}
