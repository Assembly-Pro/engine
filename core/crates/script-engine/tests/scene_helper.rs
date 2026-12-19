//! Out-of-process helper: rendering, crash/hang recovery, script errors, transport cost.
//! Run the transport benchmark with:
//! `cargo test --release --test scene_helper -- --ignored --nocapture`

use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use appa_script_engine::scene_helper::{HelperConfig, SceneError, SceneHelper, SceneLoad};

fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn helper(frame_timeout_ms: u64) -> SceneHelper {
    let cfg = HelperConfig {
        exe: PathBuf::from(env!("CARGO_BIN_EXE_appa-scene-helper")),
        frame_timeout: Duration::from_millis(frame_timeout_ms),
        load_timeout: Duration::from_secs(30),
    };
    SceneHelper::start(cfg).expect("helper starts")
}

fn scene(script: PathBuf, controls: &str) -> SceneLoad {
    SceneLoad {
        script,
        assets_dir: crate_dir().join("vendor/assets"),
        vendor_dir: crate_dir().join("vendor"),
        controls_json: controls.into(),
        fps: 30,
        duration_frames: 1000,
        seed: 1234,
        width: 64,
        height: 64,
        // generous: a loaded test machine (other builds, other test binaries) must not fail a frame on time; the
        // watchdog test below sets its own 500 ms
        frame_limit_ms: 5000,
        setup_limit_ms: 30_000,
        overrides: None,
        videos: Vec::new(),
        page: None,
    }
}

fn script(name: &str) -> PathBuf {
    crate_dir().join("scripts").join(name)
}

const PARTICLES: &str = r##"{"count":300,"color":"#A3E5B5","speed":1.0}"##;

fn signal(sig: &str, pid: u32) {
    let ok = Command::new("kill").arg(sig).arg(pid.to_string()).status().expect("kill runs");
    assert!(ok.success());
}

fn assert_helper_err<T>(r: Result<T, SceneError>, frame: u32, needle: &str) {
    match r.err() {
        Some(SceneError::Helper(m)) => {
            assert!(m.starts_with(&format!("failed at frame {frame}: ")), "{m}");
            assert!(m.contains(needle), "{m}");
        }
        other => panic!("expected helper error, got {other:?}"),
    }
}

#[test]
fn renders_frames_and_survives_restart_deterministically() {
    let mut h = helper(5000);
    h.load(scene(script("particles2d.js"), PARTICLES)).expect("load");
    let a = h.frame(10, 64, 64).expect("frame 10");
    assert_eq!((a.width, a.height, a.rgba.len()), (64, 64, 64 * 64 * 4));
    assert!(a.rgba.chunks_exact(4).any(|p| p[3] > 0), "frame is not blank");

    // New size reloads the scene at that size.
    let b = h.frame(10, 32, 16).expect("resized");
    assert_eq!(b.rgba.len(), 32 * 16 * 4);

    // Same frame after a full helper restart is byte-identical.
    h.stop();
    assert_eq!(h.pid(), None);
    let c = h.frame(10, 64, 64).expect("frame after restart");
    assert_eq!(a.rgba, c.rgba);
}

#[test]
fn killed_mid_render_reports_failed_frame_then_recovers() {
    // runaway.js spins forever at frame 3; raise the engine watchdog so the kill lands first.
    let mut h = helper(10_000);
    let mut s = scene(script("runaway.js"), "{}");
    s.frame_limit_ms = 5000;
    h.load(s).expect("load");
    let pid = h.pid().expect("running");
    let killer = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        signal("-KILL", pid);
    });
    assert_helper_err(h.frame(3, 64, 64), 3, "crashed");
    killer.join().expect("killer");
    assert_eq!(h.pid(), None);
    h.frame(4, 64, 64).expect("next frame works after restart");
    assert_ne!(h.pid(), Some(pid));
}

#[test]
fn hung_helper_times_out_then_recovers() {
    let mut h = helper(1500);
    h.load(scene(script("particles2d.js"), PARTICLES)).expect("load");
    h.frame(0, 64, 64).expect("frame 0");
    let pid = h.pid().expect("running");
    signal("-STOP", pid); // frozen process: no reply, no exit
    let t = Instant::now();
    assert_helper_err(h.frame(1, 64, 64), 1, "did not answer within 1500 ms");
    assert!(t.elapsed() < Duration::from_secs(5));
    h.frame(1, 64, 64).expect("next frame works after restart");
    assert_ne!(h.pid(), Some(pid));
}

#[test]
fn long_sequential_replay_is_not_taken_for_a_hang() {
    // busy.js steps ~20 ms per frame: reaching frame 300 replays ~6 s, beyond the 2 s timeout,
    // but the helper reports progress while it works.
    let mut h = helper(2000);
    let mut sc = scene(crate_dir().join("tests/clips/busy.js"), "{}");
    sc.frame_limit_ms = 900;
    h.load(sc).expect("load");
    h.frame(0, 64, 64).expect("frame 0");
    let pid = h.pid();
    let t = Instant::now();
    h.frame(300, 64, 64).expect("frame 300");
    assert!(t.elapsed() > Duration::from_secs(2), "the replay was expected to outlast the timeout");
    assert_eq!(h.pid(), pid, "the helper was restarted");
}

#[test]
fn script_errors_fail_the_frame_but_keep_the_helper() {
    let mut h = helper(5000);
    h.load(scene(script("broken.js"), "{}")).expect("load");
    let pid = h.pid();
    match h.frame(5, 64, 64).err() {
        Some(SceneError::Script(m)) => {
            assert!(m.starts_with("failed at frame 5: ReferenceError"), "{m}")
        }
        other => panic!("expected script error, got {other:?}"),
    }
    h.frame(6, 64, 64).expect("frame 6");

    let mut runaway = scene(script("runaway.js"), "{}");
    runaway.frame_limit_ms = 500;
    h.load(runaway).expect("load runaway");
    match h.frame(3, 64, 64).err() {
        Some(SceneError::Script(m)) => assert!(m.contains("500 ms time limit"), "{m}"),
        other => panic!("expected watchdog error, got {other:?}"),
    }
    h.frame(4, 64, 64).expect("frame 4 after watchdog");

    h.load(scene(script("blank.js"), "{}")).expect("load blank");
    assert!(matches!(h.frame(0, 64, 64), Err(SceneError::Script(_))));
    assert_eq!(h.pid(), pid, "no restart for script errors");
}

#[test]
fn bad_scripts_and_requests_are_errors() {
    let dir = std::env::temp_dir().join(format!("appa-helper-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let bad = dir.join("syntax.js");
    std::fs::write(&bad, "export function render( {").expect("write");

    let mut h = helper(5000);
    for s in [bad.clone(), dir.join("missing.js")] {
        match h.load(scene(s, "{}")) {
            Err(SceneError::Script(m)) => assert!(m.starts_with("failed during setup: "), "{m}"),
            other => panic!("expected setup error, got {other:?}"),
        }
    }
    assert!(matches!(h.frame(0, 64, 64), Err(SceneError::Script(_))));
    h.stop();
    assert!(matches!(h.frame(0, 64, 64), Err(SceneError::Invalid(_))), "no scene to replay");
    for (w, hgt) in [(0, 64), (64, 0), (9000, 64)] {
        assert!(matches!(h.frame(0, w, hgt), Err(SceneError::Invalid(_))));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn missing_executable_is_an_error() {
    let cfg =
        HelperConfig { exe: PathBuf::from("/nonexistent/appa-scene-helper"), frame_timeout: Duration::from_secs(1), load_timeout: Duration::from_secs(1) };
    assert!(matches!(SceneHelper::start(cfg), Err(SceneError::Helper(_))));
}

/// A helper copied to another Mac has no deno crate sources or checkout on disk. Run the real
/// helper with those directories unreadable (sandbox-exec) and render a 3D frame: before the
/// extension JS was embedded this failed with "engine start failed: No such file or directory".
#[cfg(target_os = "macos")]
#[test]
fn renders_3d_without_build_machine_sources() {
    #[allow(deprecated, reason = "reading the build-machine path deno_core recorded")]
    let deno_core::ExtensionFileSourceCode::LoadedFromFsDuringSnapshot(web_js) =
        deno_web::deno_web::init(std::sync::Arc::new(deno_web::BlobStore::default()), None, false, Default::default()).lazy_loaded_js_files[0].code.clone()
    else {
        panic!("deno_web JS is no longer recorded as a path; this test needs a new way to find it");
    };
    // registry/src/<index>/ holds every crate source (deno_web, deno_webidl, deno_core, ...)
    let registry = PathBuf::from(web_js).ancestors().nth(2).expect("registry dir").to_path_buf();
    let denied: Vec<PathBuf> = vec![registry, crate_dir().join("js"), crate_dir().join("forks"), crate_dir().join("vendor/deno")];
    let profile = format!(
        "(version 1)(allow default)(deny file-read* {})",
        denied.iter().map(|d| format!("(subpath {:?})", d.display().to_string())).collect::<Vec<_>>().join(" ")
    );
    let dir = std::env::temp_dir().join(format!("appa-helper-sandbox-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let wrapper = dir.join("appa-scene-helper");
    let exe = env!("CARGO_BIN_EXE_appa-scene-helper");
    std::fs::write(&wrapper, format!("#!/bin/sh\nexec /usr/bin/sandbox-exec -p '{profile}' '{exe}' \"$@\"\n")).expect("wrapper");
    let ok = Command::new("chmod").arg("+x").arg(&wrapper).status().expect("chmod runs");
    assert!(ok.success());

    let cfg = HelperConfig { exe: wrapper, frame_timeout: Duration::from_secs(10), load_timeout: Duration::from_secs(30) };
    let mut h = SceneHelper::start(cfg).expect("helper starts");
    h.load(scene(script("scene3d.js"), "{}")).expect("3D scene loads with no source files on disk");
    let f = h.frame(10, 64, 64).expect("3D frame");
    assert!(f.rgba.chunks_exact(4).any(|p| p[3] > 0), "frame is not blank");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Transport overhead per frame = client wall time - engine time measured inside the helper
/// (it covers JSON request/reply, frame-file write + read, buffer allocation and wake-ups).
/// Compared against moving the same bytes through a pipe (`cat`, round trip halved).
#[test]
#[ignore = "benchmark; needs a GPU"]
fn bench_transport() {
    for (w, hgt) in [(1920u32, 1080u32), (3840, 2160)] {
        let mut h = helper(10_000);
        let mut s = scene(script("scene3d.js"), "{}");
        (s.width, s.height, s.frame_limit_ms) = (w, hgt, 5000);
        h.load(s).expect("load");
        h.frame(0, w, hgt).expect("warm-up");
        let (mut wall, mut engine) = (Duration::ZERO, 0.0);
        let n = 30;
        for f in 1..=n {
            let t = Instant::now();
            h.frame(f, w, hgt).expect("frame");
            wall += t.elapsed();
            engine += h.last_engine_ms();
        }
        let wall_ms = wall.as_secs_f64() * 1000.0 / n as f64;
        let engine_ms = engine / n as f64;
        println!("{w}x{hgt}: wall {wall_ms:.2} ms/frame, engine {engine_ms:.2}, file transport overhead {:.2} ms", wall_ms - engine_ms);
        println!("{w}x{hgt}: pipe for the same bytes {:.2} ms (avg of 10)", pipe_ms(w as usize * hgt as usize * 4));
    }
}

fn pipe_ms(bytes: usize) -> f64 {
    use std::io::{Read, Write};
    let data = vec![7u8; bytes];
    let mut total = 0.0;
    for _ in 0..10 {
        let mut cat = Command::new("cat").stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).spawn().expect("cat");
        let mut stdin = cat.stdin.take().expect("stdin");
        let mut stdout = cat.stdout.take().expect("stdout");
        let d = data.clone();
        let t = Instant::now();
        let writer = std::thread::spawn(move || stdin.write_all(&d).expect("write"));
        let mut back = vec![0u8; bytes];
        stdout.read_exact(&mut back).expect("read");
        let el = t.elapsed().as_secs_f64() * 1000.0 / 2.0;
        writer.join().expect("writer");
        let _ = cat.wait();
        total += el;
    }
    total / 10.0
}
