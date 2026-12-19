//! End to end through the real `appa-scene-helper` (built from `crates/script-engine`, see
//! `docs/scene3d.md`). Ignored by default: it needs the helper binary and a GPU. Run with
//! `cargo test -p assembly-scene -- --ignored`.

use std::path::{Path, PathBuf};

use assembly_scene::{HelperConfig, Overrides, SceneError, SceneHelper, SceneLoad, vendor_dir};

fn engine_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../script-engine")
}

fn scene(cfg: &HelperConfig, script: &str, controls: &str) -> SceneLoad {
    SceneLoad {
        script: engine_dir().join("scripts").join(script),
        assets_dir: engine_dir().join("vendor/assets"),
        vendor_dir: vendor_dir(&cfg.exe),
        controls_json: controls.into(),
        fps: 30,
        duration_frames: 120,
        seed: 7,
        width: 64,
        height: 64,
        frame_limit_ms: 5000,
        setup_limit_ms: 30_000,
        overrides: None,
        videos: Vec::new(),
        page: None,
    }
}

fn start() -> (SceneHelper, HelperConfig) {
    let cfg = HelperConfig::locate().expect("helper binary found (build it or set APPA_SCENE_HELPER)");
    let again = HelperConfig::locate().expect("same");
    (SceneHelper::start(cfg).expect("helper starts"), again)
}

#[test]
#[ignore = "needs the appa-scene-helper binary and a GPU"]
fn client_starts_helper_and_gets_frames_controls_outline_and_overrides() {
    let (mut h, cfg) = start();

    // 2D: frame, controls schema, per-frame controls.
    h.load(scene(&cfg, "particles2d.js", "{}")).expect("load 2D");
    let schema: serde_json::Value = serde_json::from_str(h.controls_schema().expect("schema")).expect("schema json");
    assert!(schema.get("color").is_some(), "{schema}");
    let a = h.frame(10, 64, 64).expect("frame 10");
    assert_eq!(a.rgba.len(), 64 * 64 * 4);
    assert!(a.rgba.chunks_exact(4).any(|p| p[3] > 0), "frame is blank");
    let red = h.frame_with_controls(10, 64, 64, r##"{"color":"#ff0000"}"##).expect("frame with controls");
    assert_ne!(a.rgba, red.rgba, "controls had no effect");

    // 3D: outline, then an override changes the picture.
    h.load(scene(&cfg, "scene3d.js", "{}")).expect("load 3D");
    let plain = h.frame(0, 64, 64).expect("3D frame");
    let outline = h.outline(0).expect("outline");
    let mesh = outline.objects.iter().find(|o| o.kind == assembly_scene::ObjectKind::Mesh).expect("a mesh");
    let o = Overrides::from_json(&format!(r#"{{"overrides":[{{"id":"{}","property":"visible","value":false}}]}}"#, mesh.id)).expect("overrides");
    h.set_overrides(o).expect("set overrides");
    let hidden = h.frame(0, 64, 64).expect("3D frame with override");
    assert_ne!(plain.rgba, hidden.rgba, "override had no effect");

    // Overrides survive a helper restart.
    h.stop();
    assert_eq!(h.frame(0, 64, 64).expect("after restart").rgba, hidden.rgba);
}

#[test]
fn bad_requests_are_errors_without_a_helper() {
    let cfg = HelperConfig { exe: PathBuf::from("/nonexistent/appa-scene-helper"), frame_timeout: Default::default(), load_timeout: Default::default() };
    assert!(matches!(SceneHelper::start(cfg), Err(SceneError::Helper(_))));
    assert!(matches!(assembly_scene::helper::check_size(0, 64), Err(SceneError::Invalid(_))));
    assert!(matches!(assembly_scene::helper::check_size(64, 9000), Err(SceneError::Invalid(_))));
}

/// A fake helper (shell script) answering the handshake with `reply`.
#[cfg(unix)]
fn fake_helper(name: &str, reply: &str) -> HelperConfig {
    fake_helper_then(name, reply, "cat >/dev/null")
}

/// [`fake_helper`] that runs the shell code `then` after the handshake.
#[cfg(unix)]
fn fake_helper_then(name: &str, reply: &str, then: &str) -> HelperConfig {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("appa-fake-helper-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    let exe = dir.join("appa-scene-helper");
    std::fs::write(&exe, format!("#!/bin/sh\nread line\necho '{reply}'\n{then}\n")).expect("write");
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    HelperConfig { exe, frame_timeout: std::time::Duration::from_secs(5), load_timeout: std::time::Duration::from_secs(5) }
}

#[cfg(unix)]
#[test]
fn handshake_accepts_matching_and_refuses_mismatched_helpers() {
    let ok = fake_helper("ok", &format!(r#"{{"error":null,"width":0,"height":0,"engine_ms":0,"protocol":{},"version":"9.9.9"}}"#, assembly_scene::PROTOCOL));
    let h = SceneHelper::start(ok).expect("matching helper starts");
    assert_eq!(h.helper_version(), Some("9.9.9"));

    let newer = fake_helper("newer", r#"{"error":null,"width":0,"height":0,"engine_ms":0,"protocol":999,"version":"9.9.9"}"#);
    let Err(SceneError::Helper(e)) = SceneHelper::start(newer) else { panic!("mismatched helper accepted") };
    assert!(e.contains("protocol 999") && e.contains("does not match"), "{e}");

    // Step 1 helpers predate the handshake and reject `hello` as a bad request.
    let old = fake_helper("old", r#"{"error":"bad request: unknown variant `hello`","width":0,"height":0,"engine_ms":0}"#);
    let Err(SceneError::Helper(e)) = SceneHelper::start(old) else { panic!("old helper accepted") };
    assert!(e.contains("no handshake"), "{e}");
}

/// Security review: progress lines restart the per-request timeout, but a replay whose every
/// frame runs just under the frame limit must still end (restart) after a total cap.
#[cfg(unix)]
#[test]
fn endless_progress_lines_still_time_out() {
    let hello = format!(r#"{{"error":null,"width":0,"height":0,"engine_ms":0,"protocol":{},"version":"9.9.9"}}"#, assembly_scene::PROTOCOL);
    let mut cfg = fake_helper_then("progress", &hello, "read line\nwhile :; do echo '{\"progress\":1}'; sleep 0.02; done");
    // The handshake shares this timeout, and macOS's first exec of a new script can take 150+ ms.
    let timeout = std::time::Duration::from_millis(500);
    cfg.load_timeout = timeout;
    let load = scene(&cfg, "scene3d.js", "{}");
    let mut h = SceneHelper::start(cfg).expect("fake helper starts");
    let t = std::time::Instant::now();
    let Err(SceneError::Helper(e)) = h.load(load) else { panic!("a request that only ever sends progress was answered") };
    let cap = timeout * assembly_scene::helper::MAX_PROGRESS_WAITS;
    assert!(e.contains("did not answer"), "{e}");
    assert!(t.elapsed() >= cap && t.elapsed() < cap * 3, "{:?}", t.elapsed());
}

#[test]
#[ignore = "needs the appa-scene-helper binary and a GPU"]
fn self_test_finds_helper_vendor_and_gpu() {
    let t = assembly_scene::self_test();
    eprintln!("{t:?}");
    assert!(t.ok, "{t:?}");
    assert_eq!(t.version.as_deref(), Some(assembly_scene::VERSION));
}
