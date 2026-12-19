//! A GPU abort must fail the frame, not return a stale one (js/host.js readback token).
//!
//! Its own test binary: macOS can cut short other GPU work in flight when it aborts one command
//! buffer, so this must not run next to the other render tests (cargo runs test binaries one by
//! one).

use std::path::PathBuf;
use std::time::Duration;

use appa_script_engine::{Engine, EngineConfig};

#[test]
fn a_gpu_abort_fails_the_frame_instead_of_returning_a_stale_one() {
    // macOS aborts GPU work that runs too long (here ~8e9 loop iterations in frame 2) and wgpu
    // does not report it; the frame used to come back Ok holding frame 1's pixels. Where the GPU
    // does finish it, the frame is correct. Either way the next frame renders normally.
    let m = r#"new THREE.ShaderMaterial({ uniforms: { uN: { value: 1 }, uB: { value: 0 } },
    fragmentShader: `uniform int uN; uniform float uB;
      void main() { float a = 0.0; for (int i = 0; i < uN; i++) { a = fract(a * 1.0001 + 0.37); } gl_FragColor = vec4(a, 0.0, uB, 1.0); }` })"#;
    let body = format!(
        r#"
import * as THREE from 'three';
let r, s, c, m;
export async function setup(api) {{
  r = new THREE.WebGPURenderer({{ canvas: api.canvas }});
  await r.init();
  s = new THREE.Scene();
  c = new THREE.OrthographicCamera(-1, 1, 1, -1, 0, 1);
  m = {m};
  s.add(new THREE.Mesh(new THREE.PlaneGeometry(2, 2), m));
}}
export function render(frame) {{ m.uniforms.uB.value = frame / 10; m.uniforms.uN.value = frame === 2 ? 30000000 : 1; r.render(s, c); }}
"#
    );
    let dir = std::env::temp_dir().join(format!("appa-glsl-test-{}-abort", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("scene.js"), body).unwrap();
    let mut eng = Engine::new(EngineConfig {
        width: 16,
        height: 16,
        fps: 30,
        duration_frames: 100,
        seed: 1,
        assets_dir: PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor/assets"),
        vendor_dir: PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("vendor"),
        frame_limit: Duration::from_secs(30),
        setup_limit: Duration::from_secs(30),
    })
    .unwrap();
    eng.load(&dir.join("scene.js"), "{}").unwrap();
    let blue = |f: &appa_script_engine::Frame| f.rgba[(8 * 16 + 8) * 4 + 2];
    assert_eq!(blue(&eng.render(1).unwrap()), 25);
    match eng.render(2) {
        Ok(f) => assert_eq!(blue(&f), 51, "frame 2 came back stale"),
        Err(e) => assert!(e.contains("failed at frame 2") && e.contains("the GPU stopped this frame"), "{e}"),
    }
    assert_eq!(blue(&eng.render(3).unwrap()), 76);
    let _ = std::fs::remove_dir_all(&dir);
}
