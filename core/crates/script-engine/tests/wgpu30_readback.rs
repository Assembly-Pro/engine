//! The engine renders through the deno_webgpu fork on wgpu 30 (the app's version) and the
//! readback no longer pays the upstream 10 ms `mapAsync` sleep. Needs a GPU adapter.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use appa_script_engine::{Engine, EngineConfig};

#[test]
#[cfg_attr(debug_assertions, ignore = "timing check: holds only in an optimized build, run with cargo test --release")]
fn scene3d_renders_on_wgpu30_without_the_10ms_map_floor() -> Result<(), String> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut eng = Engine::new(EngineConfig {
        width: 640,
        height: 360,
        fps: 30,
        duration_frames: 1000,
        seed: 1234,
        assets_dir: dir.join("vendor/assets"),
        vendor_dir: dir.join("vendor"),
        frame_limit: Duration::from_millis(2000),
        setup_limit: Duration::from_secs(30),
    })?;
    eng.load(&dir.join("scripts/scene3d.js"), "{}")?;
    eng.render(0)?; // shader compile warm-up

    let mut times = Vec::new();
    let mut last = None;
    for n in 1..=11 {
        let t = Instant::now();
        let f = eng.render(n)?;
        times.push(t.elapsed());
        last = Some(f);
    }
    let f = last.ok_or("no frame")?;
    assert!(f.rgba.chunks_exact(4).any(|p| p[3] > 0), "frame is empty");

    // The upstream poll loop slept 10 ms per readback, so no frame could finish faster.
    times.sort();
    let median = times[times.len() / 2];
    assert!(median < Duration::from_millis(10), "median frame {median:?} is at or above the old 10 ms sleep floor");
    Ok(())
}
