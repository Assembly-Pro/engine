//! Compat lane: browser shims (js/compat.js) and the WebGL-only stubs (vendor/appa/three-compat.js).
//! DOM elements and CSS labels: tests/dom_labels.rs.

use std::path::PathBuf;
use std::time::Duration;

use appa_script_engine::{Engine, EngineConfig, Frame};

fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Load `body` as a scene script and render frame 0; returns the error text, if any.
fn run(name: &str, body: &str) -> Result<(), String> {
    frames(name, body, &[0]).map(|_| ())
}

/// Load `body` as a scene script and render `which` frames in order.
fn frames(name: &str, body: &str, which: &[u32]) -> Result<Vec<Frame>, String> {
    let dir = std::env::temp_dir().join(format!("appa-compat-test-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let script = dir.join("scene.js");
    std::fs::write(&script, body).map_err(|e| e.to_string())?;
    let mut eng = Engine::new(EngineConfig {
        width: 64,
        height: 64,
        fps: 30,
        duration_frames: 1000,
        seed: 1,
        assets_dir: crate_dir().join("vendor/assets"),
        vendor_dir: crate_dir().join("vendor"),
        frame_limit: Duration::from_secs(5),
        setup_limit: Duration::from_secs(30),
    })?;
    let res = eng.load(&script, "{}").and_then(|_| which.iter().map(|&f| eng.render(f)).collect());
    let _ = std::fs::remove_dir_all(&dir);
    res
}

fn expect_err(name: &str, body: &str, needle: &str) {
    match run(name, body) {
        Ok(()) => panic!("{name}: expected an error containing {needle:?}, got success"),
        Err(e) => assert!(e.contains(needle), "{name}: error {e:?} does not contain {needle:?}"),
    }
}

#[test]
fn renderer_without_canvas_gets_the_output_canvas() {
    let body = r#"
import * as THREE from 'three';
let r, s, c;
export async function setup() {
  r = new THREE.WebGPURenderer();
  r.setPixelRatio(window.devicePixelRatio);
  r.setSize(window.innerWidth, window.innerHeight);
  document.body.appendChild(r.domElement);
  window.addEventListener('resize', () => {});
  await r.init();
  s = new THREE.Scene();
  s.background = new THREE.Color(0xff0000);
  c = new THREE.PerspectiveCamera();
}
export function render() { r.render(s, c); }
"#;
    run("no-canvas", body).expect("browser boilerplate should render");
}

#[test]
fn orbit_controls_construct_headless() {
    let body = r#"
import * as THREE from 'three';
import { OrbitControls } from 'three/addons/controls/OrbitControls.js';
let r, s, c, o;
export async function setup(api) {
  r = new THREE.WebGPURenderer({ canvas: api.canvas });
  await r.init();
  s = new THREE.Scene();
  s.background = new THREE.Color(0x00ff00);
  c = new THREE.PerspectiveCamera();
  o = new OrbitControls(c, r.domElement);
  o.enableDamping = true;
}
export function render() { o.update(); r.render(s, c); }
"#;
    run("orbit", body).expect("OrbitControls should not crash headless");
}

#[test]
fn second_canvas_is_a_2d_canvas() {
    let body = r#"
export function setup(api) { api.canvas; const c = document.createElement('canvas'); c.getContext('2d').fillRect(0, 0, 1, 1); }
export function render(f, api) { api.canvas.getContext('2d'); }
"#;
    run("second-canvas", body).expect("extra canvases are 2D canvases (canvas2d lane)");
}

#[test]
fn webgl_only_names_fail_clearly() {
    let utils = r#"
import { UniformsUtils } from 'three';
export function setup() { UniformsUtils.clone({}); }
export function render() {}
"#;
    expect_err("uniforms", utils, "THREE.UniformsUtils.clone is WebGL-only");
}

// ---------------------------------------------------------------- webgl-compat lane

/// RGBA at (x, y).
fn px(f: &Frame, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * f.width + x) * 4) as usize;
    let p = f.rgba.get(i..i + 4).unwrap_or(&[0; 4]);
    [p[0], p[1], p[2], p[3]]
}

#[test]
fn webgl_renderer_runs_unmodified_and_is_opaque() {
    // No init(), no canvas, no background: WebGL clears to opaque black, and so must we.
    let body = r#"
import * as THREE from 'three';
let r, s, c;
export function setup() {
  r = new THREE.WebGLRenderer({ antialias: true, preserveDrawingBuffer: true });
  r.setPixelRatio(2);
  r.setSize(window.innerWidth, window.innerHeight);
  r.shadowMap.enabled = true;
  r.toneMapping = THREE.ACESFilmicToneMapping;
  if (r.capabilities.getMaxAnisotropy() < 1 || r.extensions.get('x') !== null) throw new Error('stubs');
  s = new THREE.Scene();
  c = new THREE.PerspectiveCamera(50, 1, 0.1, 10);
  c.position.z = 3;
  s.add(new THREE.Mesh(new THREE.PlaneGeometry(0.5, 0.5), new THREE.MeshBasicMaterial({ color: 0xffffff })));
}
export function render() { r.render(s, c); }
"#;
    let f = frames("webgl-renderer", body, &[0]).expect("WebGLRenderer code should render");
    assert_eq!(px(&f[0], 0, 0), [0, 0, 0, 255], "corner: opaque black clear");
    assert!(px(&f[0], 32, 32)[0] > 200, "center: the white plane");
}

#[test]
fn webgl_pmrem_from_scene_is_filled_before_frame_0() {
    // fromScene right after construction (before any init could finish) still lights the sphere.
    let body = r#"
import * as THREE from 'three';
import { RoomEnvironment } from 'three/addons/environments/RoomEnvironment.js';
let r, s, c;
export function setup() {
  r = new THREE.WebGLRenderer();
  const pmrem = new THREE.PMREMGenerator(r);
  s = new THREE.Scene();
  s.environment = pmrem.fromScene(new RoomEnvironment(), 0.04).texture;
  pmrem.dispose();
  c = new THREE.PerspectiveCamera(50, 1, 0.1, 10);
  c.position.z = 3;
  s.add(new THREE.Mesh(new THREE.SphereGeometry(1, 32, 16), new THREE.MeshStandardMaterial({ roughness: 0.5 })));
}
export function render() { r.render(s, c); }
"#;
    let f = frames("webgl-pmrem", body, &[0]).expect("PMREM fromScene should work without init()");
    assert!(px(&f[0], 32, 32)[0] > 60, "sphere lit by the room environment: {:?}", px(&f[0], 32, 32));
}

const COMPOSER_SCENE: &str = r#"
import * as THREE from 'three';
import { EffectComposer } from 'three/addons/postprocessing/EffectComposer.js';
import { RenderPass } from 'three/examples/jsm/postprocessing/RenderPass.js';
import { ShaderPass } from 'three/addons/postprocessing/ShaderPass.js';
import { UnrealBloomPass } from 'three/addons/postprocessing/UnrealBloomPass.js';
import { OutputPass } from 'three/addons/postprocessing/OutputPass.js';
import { AfterimagePass } from 'three/addons/postprocessing/AfterimagePass.js';
import { FilmPass } from 'three/addons/postprocessing/FilmPass.js';
import { FXAAPass } from 'three/addons/postprocessing/FXAAPass.js';
import { LuminosityShader } from 'three/addons/shaders/LuminosityShader.js';
import { VignetteShader } from 'three/addons/shaders/VignetteShader.js';
let r, s, c, composer, PASS;
export function setup(api) {
  r = new THREE.WebGLRenderer({ canvas: api.canvas });
  s = new THREE.Scene();
  s.background = new THREE.Color(BG);
  c = new THREE.PerspectiveCamera(50, 1, 0.1, 10);
  c.position.z = 3;
  s.add(new THREE.Mesh(new THREE.PlaneGeometry(0.3, 0.3), new THREE.MeshBasicMaterial({ color: 0xff2200 })));
  composer = new EffectComposer(r);
  composer.addPass(new RenderPass(s, c));
  PASSES
  composer.addPass(new OutputPass());
}
export function render(frame) { PER_FRAME; composer.render(); }
"#;

fn composer(name: &str, bg: &str, passes: &str, per_frame: &str, which: &[u32]) -> Result<Vec<Frame>, String> {
    let body = COMPOSER_SCENE.replace("BG", bg).replace("PASSES", passes).replace("PER_FRAME", per_frame);
    frames(name, &body, which)
}

#[test]
fn effect_composer_bloom_glows_and_strength_is_live() {
    // Frame 0: strength 0 (no glow); frame 1: strength 3. The pixel next to the red square lights up.
    let bloom = "PASS = new UnrealBloomPass(new THREE.Vector2(64, 64), 0, 0.5, 0); composer.addPass(PASS);";
    let f = composer("bloom", "0x000000", bloom, "PASS.strength = frame * 3", &[0, 1]).expect("bloom composer renders");
    let (off, on) = (px(&f[0], 32, 22), px(&f[1], 32, 22));
    assert!(off[0] < 10, "no glow at strength 0: {off:?}");
    assert!(on[0] > off[0] + 20, "glow at strength 3: {on:?} vs {off:?}");
}

#[test]
fn effect_composer_shader_pass_maps_three_shaders() {
    // LuminosityShader turns the red square gray; VignetteShader's darkness uniform is live.
    let f = composer("luminosity", "0x000000", "composer.addPass(new ShaderPass(LuminosityShader));", "", &[0]).expect("renders");
    let [r, g, b, _] = px(&f[0], 32, 32);
    assert!(r > 20 && r == g && g == b, "gray: {:?}", [r, g, b]);
    let vignette = "PASS = new ShaderPass(VignetteShader); composer.addPass(PASS);";
    let f = composer("vignette", "0xffffff", vignette, "PASS.uniforms.darkness.value = frame", &[0, 1]).expect("renders");
    assert!(px(&f[1], 0, 0)[0] + 30 < px(&f[0], 0, 0)[0], "corner darker with darkness 1");
}

#[test]
fn effect_composer_other_passes_render() {
    let passes = "composer.addPass(new FXAAPass()); composer.addPass(new FilmPass(0.4, true)); composer.addPass(new AfterimagePass(0.9));";
    let f = composer("film", "0x3366ff", passes, "", &[0, 1]).expect("FXAA + film + afterimage render");
    let [r, g, b, _] = px(&f[1], 2, 2);
    assert!(r.abs_diff(g) < 8 && g.abs_diff(b) < 8, "FilmPass grayscale: {:?}", [r, g, b]);
}

#[test]
fn effect_composer_shader_pass_runs_custom_glsl() {
    // A GLSL ShaderPass (glsl-shaders translator): the top half (GL v > 0.5) shows the scene mixed
    // toward green by a live uniform, the bottom half is blue. Proves input binding, orientation
    // and live uniforms.
    let custom = r#"PASS = new ShaderPass({
      name: 'MyWarp',
      uniforms: { tDiffuse: { value: null }, amount: { value: 0 } },
      vertexShader: 'varying vec2 vUv; void main() { vUv = uv; gl_Position = projectionMatrix * modelViewMatrix * vec4(position, 1.0); }',
      fragmentShader: 'uniform sampler2D tDiffuse; uniform float amount; varying vec2 vUv; void main() { vec4 t = texture2D(tDiffuse, vUv); gl_FragColor = vUv.y > 0.5 ? mix(t, vec4(0.0, 1.0, 0.0, 1.0), amount) : vec4(0.0, 0.0, 1.0, 1.0); }',
    }); composer.addPass(PASS);"#;
    let f = composer("custom-glsl", "0x000000", custom, "PASS.uniforms.amount.value = frame", &[0, 1]).expect("custom GLSL pass renders");
    let (red, green, blue) = (px(&f[0], 32, 30), px(&f[1], 32, 30), px(&f[0], 32, 60));
    assert!(red[0] > 200 && red[1] < 60 && red[2] < 30, "frame 0: the scene's red square on top: {red:?}");
    assert!(green[1] > 200 && green[0] < 30, "frame 1: amount = 1 is green: {green:?}");
    assert!(blue[2] > 200 && blue[0] < 30 && blue[1] < 30, "bottom half blue: {blue:?}");
}

#[test]
fn effect_composer_unsupported_passes_fail_clearly() {
    let body = COMPOSER_SCENE
        .replace("BG", "0")
        .replace("PASSES", "class Mine { constructor() { this.enabled = true; } render() {} } composer.addPass(new Mine());")
        .replace("PER_FRAME", "");
    expect_err("custom-pass", &body, "Mine draws with WebGL");
    let glitch = r#"
import { GlitchPass } from 'three/addons/postprocessing/GlitchPass.js';
export function setup() { new GlitchPass(); }
export function render() {}
"#;
    expect_err("glitch", glitch, "GlitchPass is not available in the 3D engine's EffectComposer yet");
}

#[test]
fn effect_composer_render_pass_camera_cut_is_live() {
    // `renderPass.camera = other` on frame 1 (a cut): c2 looks past the red plane, so it goes black.
    let passes = "PASS = composer.passes[0]; PASS.cam0 = c; PASS.cam1 = new THREE.PerspectiveCamera(50, 1, 0.1, 10); PASS.cam1.position.set(5, 0, 3);";
    let f = composer("cut", "0x000000", passes, "PASS.camera = frame ? PASS.cam1 : PASS.cam0", &[0, 1, 0]).expect("renders");
    assert!(px(&f[0], 32, 32)[0] > 200, "frame 0 sees the plane: {:?}", px(&f[0], 32, 32));
    assert!(px(&f[1], 32, 32)[0] < 10, "frame 1 cut to the other camera: {:?}", px(&f[1], 32, 32));
    assert_eq!(f[0].rgba, f[2].rgba, "cutting back restores frame 0");
}

#[test]
fn depth_of_field_first_frame_matches_a_rerender() {
    // DepthOfFieldNode sized itself from the 1x1 pass target (or, after bloom, the 1x1
    // convertToTexture RTT) on the first frame: a wrong blur until the next frame.
    let passes =
        "composer.addPass(new UnrealBloomPass(null, 1, 0.4, 0.5)); composer.addPass(new BokehPass(s, c, { focus: 4, aperture: 0.01, maxblur: 0.01 }));";
    let body = COMPOSER_SCENE
        .replace("BG", "0x202020")
        .replace("PASSES", passes)
        .replace("PER_FRAME", "")
        .replace("import { OutputPass }", "import { BokehPass } from 'three/addons/postprocessing/BokehPass.js';\nimport { OutputPass }");
    let f = frames("dof-first", &body, &[20, 20]).expect("bokeh renders");
    assert!(f[0].rgba == f[1].rgba, "first DOF frame differs from the same frame rendered again");
}

#[test]
fn oversized_render_target_fails_the_frame() {
    let body = r#"
import * as THREE from 'three';
let r, s, c, rt;
export function setup() { r = new THREE.WebGLRenderer(); rt = new THREE.WebGLRenderTarget(60000, 60000); s = new THREE.Scene(); c = new THREE.PerspectiveCamera(); }
export function render() { r.setRenderTarget(rt); r.render(s, c); r.setRenderTarget(null); r.render(s, c); }
"#;
    expect_err("huge-rt", body, "the GPU rejected a draw");
    // Review (merge seam): a pasted rAF loop draws from the callbacks the frame runs first; its
    // draws (and a device it creates at its first render) must be inside the frame's error scope.
    let pasted = r#"
import * as THREE from 'three';
const r = new THREE.WebGLRenderer();
r.setSize(window.innerWidth, window.innerHeight);
document.body.appendChild(r.domElement);
const rt = new THREE.WebGLRenderTarget(60000, 60000);
const s = new THREE.Scene();
const c = new THREE.PerspectiveCamera();
function animate() { requestAnimationFrame(animate); r.setRenderTarget(rt); r.render(s, c); r.setRenderTarget(null); r.render(s, c); }
animate();
"#;
    expect_err("huge-rt-raf", pasted, "the GPU rejected a draw");
}

#[test]
fn webgl_pmrem_from_equirectangular_and_setup_draws_need_no_init() {
    // Synchronous setup: fromEquirectangular, a bake into a render target, a draw to the clip.
    let body = r#"
import * as THREE from 'three';
let r, s, c;
export function setup() {
  r = new THREE.WebGLRenderer();
  const tex = new THREE.DataTexture(new Uint8Array(64 * 32 * 4).fill(255), 64, 32);
  tex.mapping = THREE.EquirectangularReflectionMapping;
  tex.needsUpdate = true;
  s = new THREE.Scene();
  s.environment = new THREE.PMREMGenerator(r).fromEquirectangular(tex).texture;
  c = new THREE.PerspectiveCamera(50, 1, 0.1, 10);
  c.position.z = 3;
  const bake = new THREE.Scene();
  bake.background = new THREE.Color(0x00ff00);
  const rt = new THREE.WebGLRenderTarget(4, 4);
  r.setRenderTarget(rt);
  r.render(bake, c);
  r.setRenderTarget(null);
  s.add(new THREE.Mesh(new THREE.SphereGeometry(1, 32, 16), new THREE.MeshStandardMaterial({ roughness: 0.5 })));
  s.add(new THREE.Mesh(new THREE.PlaneGeometry(0.4, 0.4), new THREE.MeshBasicMaterial({ map: rt.texture })).translateZ(1.5));
  r.render(s, c);
}
export function render() { r.render(s, c); }
"#;
    let f = frames("webgl-equirect", body, &[0]).expect("sync WebGL setup should work");
    assert!(px(&f[0], 20, 32)[0] > 60, "sphere lit by the equirect environment: {:?}", px(&f[0], 20, 32));
    let [r, g, b, _] = px(&f[0], 32, 32);
    assert!(g > 200 && r < 60 && b < 60, "the setup bake reached the texture: {:?}", [r, g, b]);
}

#[test]
fn webgl_only_renderer_apis_fail_clearly() {
    let read = r#"
import * as THREE from 'three';
let r, s, c;
export function setup() { r = new THREE.WebGLRenderer(); s = new THREE.Scene(); c = new THREE.PerspectiveCamera(); }
export function render() { r.render(s, c); r.readRenderTargetPixels(null, 0, 0, 1, 1, new Uint8Array(4)); }
"#;
    expect_err("read-pixels", read, "readRenderTargetPixelsAsync");
    let two = r#"
import * as THREE from 'three';
export function setup() { new THREE.WebGLRenderer(); new THREE.WebGLRenderer(); }
export function render() {}
"#;
    expect_err("two-renderers", two, "Only one WebGLRenderer");
    let body = COMPOSER_SCENE.replace("BG", "0").replace("PASSES", "composer.renderTarget2.texture;").replace("PER_FRAME", "");
    expect_err("composer-targets", &body, "EffectComposer's render targets");
}
