//! Validate a 3D clip script against the clip contract (CLIP-CONTRACT.md) without rendering.
//! `clip-check <script.js>` prints the normalized controls schema (JSON) and exits 0, or prints
//! the rejection / error and exits 1.

use std::path::{Path, PathBuf};
use std::time::Duration;

use appa_script_engine::{Engine, EngineConfig};

fn main() {
    let Some(script) = std::env::args().nth(1) else {
        eprintln!("usage: clip-check <script.js>");
        std::process::exit(2);
    };
    match check(Path::new(&script)) {
        Ok(schema) => println!("{schema}"),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    }
}

fn check(script: &Path) -> Result<String, String> {
    let crate_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut engine = Engine::new(EngineConfig {
        width: 64,
        height: 36,
        fps: 30,
        duration_frames: 1,
        seed: 0,
        assets_dir: script.parent().map(Path::to_path_buf).unwrap_or_default(),
        vendor_dir: crate_dir.join("vendor"),
        frame_limit: Duration::from_secs(5),
        setup_limit: Duration::from_secs(30),
    })?;
    engine.check(script)
}
