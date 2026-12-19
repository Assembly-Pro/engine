//! No banding: a gentle 3D gradient comes out dithered (higher-precision output, then an ordered
//! dither to 8 bits), so a column average follows the true ramp instead of stair-stepping.
//! Needs a GPU adapter.

use std::path::PathBuf;
use std::time::Duration;

use appa_script_engine::{Engine, EngineConfig};

fn render(w: u32, h: u32, eight_bit: bool) -> Result<Vec<u8>, String> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut eng = Engine::new(EngineConfig {
        width: w,
        height: h,
        fps: 30,
        duration_frames: 10,
        seed: 1,
        assets_dir: dir.join("vendor/assets"),
        vendor_dir: dir.join("vendor"),
        frame_limit: Duration::from_millis(5000),
        setup_limit: Duration::from_secs(30),
    })?;
    eng.load(&dir.join("scripts/gradient3d.js"), &format!("{{\"eightBit\": {eight_bit}}}"))?;
    let rgba = eng.render(0)?.rgba;
    // APPA_BANDING_DUMP=<dir>: raw RGBA for before/after pictures.
    if let Ok(d) = std::env::var("APPA_BANDING_DUMP") {
        let _ = std::fs::write(format!("{d}/gradient-{w}x{h}-{}.rgba", if eight_bit { "8bit" } else { "dithered" }), &rgba);
    }
    Ok(rgba)
}

#[test]
fn smooth_gradients_are_dithered_not_banded() -> Result<(), String> {
    let (w, h) = (320_usize, 64_usize);
    // Mean red of each column, and the largest jump between two neighbouring columns: banded
    // output jumps a whole 8-bit step at each band edge.
    let worst_jump = |rgba: &[u8]| {
        let col: Vec<f64> = (0..w).map(|x| (0..h).map(|y| f64::from(rgba[(y * w + x) * 4])).sum::<f64>() / h as f64).collect();
        assert!(col[w - 1] - col[0] > 6.0, "the ramp spans several 8-bit steps: {col:?}");
        col.windows(2).map(|p| (p[1] - p[0]).abs()).fold(0.0, f64::max)
    };
    let banded = render(w as u32, h as u32, true)?;
    assert!(worst_jump(&banded) >= 1.0, "the 8-bit comparison bands");
    let rgba = render(w as u32, h as u32, false)?;
    let worst = worst_jump(&rgba);
    assert!(worst < 0.6, "a column-to-column jump of {worst:.2} levels is a band edge");
    // Deterministic: the dither is a fixed pattern, so the same frame renders byte-identical.
    assert_eq!(rgba, render(w as u32, h as u32, false)?);
    Ok(())
}
