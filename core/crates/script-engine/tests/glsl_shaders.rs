//! glsl-shaders lane: GLSL `ShaderMaterial` / `RawShaderMaterial` render under WebGPURenderer
//! (vendor/appa/glsl.js + src/glsl.rs), matching WebGL's colors and orientation.

use std::path::PathBuf;
use std::time::Duration;

use appa_script_engine::{Engine, EngineConfig, Frame};

fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Load `body` as a scene script and render frames `0..=frame`; returns the last one.
fn run(name: &str, body: &str, frame: u32) -> Result<Frame, String> {
    let dir = std::env::temp_dir().join(format!("appa-glsl-test-{}-{name}", std::process::id()));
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
        frame_limit: Duration::from_secs(10),
        setup_limit: Duration::from_secs(30),
    })?;
    let res = eng.load(&script, "{}").and_then(|_| {
        for f in 0..frame {
            eng.render(f)?;
        }
        eng.render(frame)
    });
    let _ = std::fs::remove_dir_all(&dir);
    res
}

fn px(f: &Frame, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * f.width + x) * 4) as usize;
    [f.rgba[i], f.rgba[i + 1], f.rgba[i + 2], f.rgba[i + 3]]
}

fn near(got: [u8; 4], want: [u8; 3]) -> bool {
    got.iter().zip(want).all(|(g, w)| g.abs_diff(w) <= 3)
}

/// A full-screen GLSL material: `material` is the JS expression of the material.
fn fullscreen(material: &str, render_extra: &str) -> String {
    format!(
        r#"
import * as THREE from 'three';
let r, s, c, m;
export async function setup(api) {{
  r = new THREE.WebGPURenderer({{ canvas: api.canvas }});
  await r.init();
  s = new THREE.Scene();
  c = new THREE.OrthographicCamera(-1, 1, 1, -1, 0, 1);
  m = {material};
  s.add(new THREE.Mesh(new THREE.PlaneGeometry(2, 2), m));
}}
export function render(frame, api) {{ {render_extra} r.render(s, c); }}
"#
    )
}

#[test]
fn output_is_written_as_is_like_webgl() {
    // WebGL shows a ShaderMaterial's gl_FragColor unconverted; 0.5 must come out as 128, not 188.
    let m = "new THREE.ShaderMaterial({ fragmentShader: 'void main() { gl_FragColor = vec4(0.5, 0.25, 1.0, 1.0); }' })";
    let f = run("as-is", &fullscreen(m, ""), 0).expect("renders");
    assert!(near(px(&f, 32, 32), [128, 64, 255]), "{:?}", px(&f, 32, 32));
    // ... unless it includes colorspace_fragment, which means "my output is linear".
    let m = "new THREE.ShaderMaterial({ fragmentShader: 'void main() { gl_FragColor = vec4(0.5, 0.5, 0.5, 1.0);\\n#include <colorspace_fragment>\\n}' })";
    let f = run("linear", &fullscreen(m, ""), 0).expect("renders");
    assert!(near(px(&f, 32, 32), [188, 188, 188]), "{:?}", px(&f, 32, 32));
}

#[test]
fn uniforms_follow_material_values_every_frame() {
    let m = r#"new THREE.ShaderMaterial({
    defines: { SCALE: 0.5 },
    uniforms: { uT: { value: 0 }, uColor: { value: new THREE.Vector3(0, 1, 0) }, uOn: { value: false } },
    fragmentShader: `uniform float uT; uniform vec3 uColor; uniform bool uOn;
      void main() { gl_FragColor = vec4(uOn ? 1.0 : 0.0, uColor.g * uT * SCALE, 0.0, 1.0); }` })"#;
    let f = run("uniforms", &fullscreen(m, "m.uniforms.uT.value = frame / 10; m.uniforms.uOn.value = frame > 5;"), 20).expect("renders");
    // uT = 2, SCALE = 0.5 -> green 1.0; uOn true -> red 1.0.
    assert!(near(px(&f, 32, 32), [255, 255, 0]), "{:?}", px(&f, 32, 32));
}

#[test]
fn varyings_frag_coord_and_raw_glsl3() {
    // Left half from a varying (vUv.x < 0.5), bottom half from gl_FragCoord (GL: y from the bottom).
    let m = r#"new THREE.RawShaderMaterial({
    glslVersion: THREE.GLSL3,
    vertexShader: `#version 300 es
      uniform mat4 projectionMatrix; uniform mat4 modelViewMatrix;
      in vec3 position; in vec2 uv; out vec2 vUv;
      void main() { vUv = uv; gl_Position = projectionMatrix * modelViewMatrix * vec4(position, 1.0); }`,
    fragmentShader: `#version 300 es
      precision highp float; in vec2 vUv; out vec4 color;
      void main() { color = vec4(vUv.x < 0.5 ? 1.0 : 0.0, gl_FragCoord.y < 32.0 ? 1.0 : 0.0, 0.0, 1.0); }` })"#;
    let f = run("raw", &fullscreen(m, ""), 0).expect("renders");
    assert!(near(px(&f, 8, 8), [255, 0, 0]), "top-left {:?}", px(&f, 8, 8));
    assert!(near(px(&f, 56, 56), [0, 255, 0]), "bottom-right {:?}", px(&f, 56, 56));
}

#[test]
fn render_target_textures_keep_their_orientation() {
    // Draw red on top / blue at the bottom into a target, then sample it with GLSL vUv on three's
    // FullScreenQuad (the ShaderPass path): red must stay on top.
    let body = r#"
import * as THREE from 'three';
import { FullScreenQuad } from 'three/addons/postprocessing/Pass.js';
let r, s, c, rt, quad;
export async function setup(api) {
  r = new THREE.WebGPURenderer({ canvas: api.canvas });
  await r.init();
  s = new THREE.Scene();
  c = new THREE.OrthographicCamera(-1, 1, 1, -1, 0, 1);
  s.add(new THREE.Mesh(new THREE.PlaneGeometry(2, 2), new THREE.ShaderMaterial({
    vertexShader: 'varying vec2 vUv; void main() { vUv = uv; gl_Position = projectionMatrix * modelViewMatrix * vec4(position, 1.0); }',
    fragmentShader: 'varying vec2 vUv; void main() { gl_FragColor = vUv.y > 0.5 ? vec4(1.0, 0.0, 0.0, 1.0) : vec4(0.0, 0.0, 1.0, 1.0); }',
  })));
  rt = new THREE.RenderTarget(api.width, api.height);
  quad = new FullScreenQuad(new THREE.ShaderMaterial({
    uniforms: { tDiffuse: { value: null } },
    vertexShader: 'varying vec2 vUv; void main() { vUv = uv; gl_Position = projectionMatrix * modelViewMatrix * vec4(position, 1.0); }',
    fragmentShader: 'uniform sampler2D tDiffuse; varying vec2 vUv; void main() { gl_FragColor = texture2D(tDiffuse, vUv); }',
  }));
}
export function render() {
  r.setRenderTarget(rt);
  r.render(s, c);
  r.setRenderTarget(null);
  quad.material.uniforms.tDiffuse.value = rt.texture;
  quad.render(r);
}
"#;
    let f = run("rt", body, 0).expect("renders");
    assert!(near(px(&f, 32, 8), [255, 0, 0]), "top {:?}", px(&f, 32, 8));
    assert!(near(px(&f, 32, 56), [0, 0, 255]), "bottom {:?}", px(&f, 32, 56));
}

#[test]
fn instanced_custom_attributes_and_instance_matrix() {
    // Two instances (left/right), colored by a per-instance attribute through instanceMatrix.
    let body = r#"
import * as THREE from 'three';
let r, s, c;
export async function setup(api) {
  r = new THREE.WebGPURenderer({ canvas: api.canvas });
  await r.init();
  s = new THREE.Scene();
  c = new THREE.OrthographicCamera(-1, 1, 1, -1, 0, 1);
  const g = new THREE.PlaneGeometry(0.5, 0.5);
  g.setAttribute('aShade', new THREE.InstancedBufferAttribute(new Float32Array([1, 0.5]), 1));
  const mesh = new THREE.InstancedMesh(g, new THREE.ShaderMaterial({
    vertexShader: `attribute float aShade; varying float vShade;
      void main() { vShade = aShade; gl_Position = projectionMatrix * modelViewMatrix * instanceMatrix * vec4(position, 1.0); }`,
    fragmentShader: 'varying float vShade; void main() { gl_FragColor = vec4(vShade, 0.0, 0.0, 1.0); }',
  }), 2);
  mesh.setMatrixAt(0, new THREE.Matrix4().makeTranslation(-0.5, 0, 0));
  mesh.setMatrixAt(1, new THREE.Matrix4().makeTranslation(0.5, 0, 0));
  s.add(mesh);
}
export function render() { r.render(s, c); }
"#;
    let f = run("instanced", body, 0).expect("renders");
    assert!(near(px(&f, 16, 32), [255, 0, 0]), "left {:?}", px(&f, 16, 32));
    assert!(near(px(&f, 48, 32), [128, 0, 0]), "right {:?}", px(&f, 48, 32));
    assert_eq!(px(&f, 32, 4)[3], 0, "between/above the instances stays empty");
}

#[test]
fn shader_errors_fail_the_frame_naming_the_glsl_line() {
    let m = "new THREE.ShaderMaterial({ fragmentShader: `uniform float uTime;\nvoid main() {\n  gl_FragColor = vec4(nope, 0.0, 0.0, 1.0);\n}` })";
    let e = run("bad", &fullscreen(m, ""), 0).expect_err("bad GLSL must fail the frame");
    assert!(e.contains("failed at frame 0") && e.contains("GLSL fragment shader line 3") && e.contains("nope"), "{e}");
    assert!(e.contains("3 | gl_FragColor = vec4(nope"), "{e}");
    let m = "new THREE.ShaderMaterial({ fragmentShader: `#include <lights_pars_begin>\nvoid main() { gl_FragColor = vec4(1.0); }` })";
    let e = run("include", &fullscreen(m, ""), 0).expect_err("unknown chunk must fail");
    assert!(e.contains("GLSL fragment shader line 1: #include <lights_pars_begin> is not supported"), "{e}");
}

#[test]
fn data_textures_sample_like_webgl_in_both_stages() {
    // 2x2 DataTexture: row 0 (v = 0, the bottom in GL) red|green, row 1 blue|white. Nearest
    // (unfilterable, bound without a sampler) and linear filtering, sampled in a branch, plus a
    // vertex-stage read that pushes the plane right by `.r` of the bottom-left texel.
    let m = |filter: &str| {
        format!(
            r#"(() => {{
    const t = new THREE.DataTexture(new Uint8Array([255,0,0,255, 0,255,0,255, 0,0,255,255, 255,255,255,255]), 2, 2);
    t.magFilter = t.minFilter = THREE.{filter}; t.needsUpdate = true;
    return new THREE.ShaderMaterial({{ uniforms: {{ map: {{ value: t }} }},
      vertexShader: `uniform sampler2D map; varying vec2 vUv;
        void main() {{ vUv = uv; vec3 p = position + vec3(texture2D(map, vec2(0.1)).r * 0.0, 0.0, 0.0);
          gl_Position = projectionMatrix * modelViewMatrix * vec4(p, 1.0); }}`,
      fragmentShader: `uniform sampler2D map; varying vec2 vUv;
        void main() {{ vec4 c = vec4(0.0); if (vUv.x >= 0.0) {{ c = texture2D(map, vUv); }} gl_FragColor = c; }}` }});
  }})()"#
        )
    };
    for filter in ["NearestFilter", "LinearFilter"] {
        let f = run(filter, &fullscreen(&m(filter), ""), 0).expect("renders");
        assert!(near(px(&f, 2, 61), [255, 0, 0]), "{filter} bottom-left {:?}", px(&f, 2, 61));
        assert!(near(px(&f, 61, 61), [0, 255, 0]), "{filter} bottom-right {:?}", px(&f, 61, 61));
        assert!(near(px(&f, 2, 2), [0, 0, 255]), "{filter} top-left {:?}", px(&f, 2, 2));
    }
}

#[test]
fn webgl_prefix_helpers_uniform_arrays_and_const_in() {
    // What three's own GLSL passes (UnrealBloomPass) rely on: `luminance()` without an include,
    // uniform arrays sized by a define, and `const in` parameters.
    let m = r#"new THREE.ShaderMaterial({
    defines: { N: 3 },
    uniforms: { w: { value: [0.25, 0.5, 1.0] }, tint: { value: [new THREE.Vector3(1, 0, 0), new THREE.Vector3(0, 1, 0), new THREE.Vector3(0, 0, 1)] } },
    fragmentShader: `uniform float w[N]; uniform vec3 tint[N];
      float pick(const in int i) { return w[i]; }
      void main() { gl_FragColor = vec4(tint[2] * pick(1) + vec3(luminance(vec3(0.0, 0.0, 0.0))), 1.0); }` })"#;
    let f = run("prefix", &fullscreen(m, "m.uniforms.w.value[1] = frame / 40;"), 20).expect("renders");
    assert!(near(px(&f, 32, 32), [0, 0, 128]), "{:?}", px(&f, 32, 32));
}

#[test]
fn a_null_texture_uniform_unbinds_the_texture() {
    // Like WebGL, setting a sampler2D uniform back to null must not keep the last texture bound.
    let body = r#"
import * as THREE from 'three';
import { FullScreenQuad } from 'three/addons/postprocessing/Pass.js';
let r, quad, red;
export async function setup(api) {
  r = new THREE.WebGPURenderer({ canvas: api.canvas });
  await r.init();
  red = new THREE.DataTexture(new Uint8Array([255, 0, 0, 255]), 1, 1);
  red.needsUpdate = true;
  quad = new FullScreenQuad(new THREE.ShaderMaterial({
    uniforms: { tDiffuse: { value: null } },
    vertexShader: 'varying vec2 vUv; void main() { vUv = uv; gl_Position = projectionMatrix * modelViewMatrix * vec4(position, 1.0); }',
    fragmentShader: 'uniform sampler2D tDiffuse; varying vec2 vUv; void main() { gl_FragColor = vec4(texture2D(tDiffuse, vUv).rgb, 1.0); }',
  }));
}
export function render(frame) {
  // Frame 0 samples red, frame 1 sets the uniform back to null.
  quad.material.uniforms.tDiffuse.value = frame === 0 ? red : null;
  quad.render(r);
}
"#;
    let f = run("null-tex", body, 1).expect("renders");
    assert!(px(&f, 32, 32)[0] < 50, "still sampling the red texture: {:?}", px(&f, 32, 32));
}

#[test]
fn cloned_materials_get_their_own_uniforms() {
    // WebGL's ShaderMaterial.copy deep-clones uniforms; one clone per mesh with its own color.
    let body = r#"
import * as THREE from 'three';
let r, s, c;
export async function setup(api) {
  r = new THREE.WebGPURenderer({ canvas: api.canvas });
  await r.init();
  s = new THREE.Scene();
  c = new THREE.OrthographicCamera(-1, 1, 1, -1, 0, 1);
  const base = new THREE.ShaderMaterial({ uniforms: { uC: { value: new THREE.Color(1, 0, 0) } }, fragmentShader: 'uniform vec3 uC; void main() { gl_FragColor = vec4(uC, 1.0); }' });
  const a = new THREE.Mesh(new THREE.PlaneGeometry(1, 2), base);
  a.position.x = -0.5;
  const m2 = base.clone();
  m2.uniforms.uC.value = new THREE.Color(0, 1, 0);
  const b = new THREE.Mesh(new THREE.PlaneGeometry(1, 2), m2);
  b.position.x = 0.5;
  s.add(a, b);
}
export function render() { r.render(s, c); }
"#;
    let f = run("clone", body, 0).expect("renders");
    assert!(near(px(&f, 16, 32), [255, 0, 0]), "left (original) {:?}", px(&f, 16, 32));
    assert!(near(px(&f, 48, 32), [0, 255, 0]), "right (clone) {:?}", px(&f, 48, 32));
}

#[test]
fn shader_material_from_three_webgpu_renders() {
    let m = "new THREE.ShaderMaterial({ fragmentShader: 'void main() { gl_FragColor = vec4(0.0, 1.0, 0.0, 1.0); }' })";
    let body = fullscreen(m, "").replace("from 'three';", "from 'three/webgpu';");
    let f = run("webgpu-import", &body, 0).expect("renders");
    assert!(near(px(&f, 32, 32), [0, 255, 0]), "{:?}", px(&f, 32, 32));
}

#[test]
fn vertex_colors_declare_the_color_attribute() {
    // vertexColors: true gives the shader `attribute vec3 color` and USE_COLOR, like WebGL's prefix.
    let body = r#"
import * as THREE from 'three';
let r, s, c;
export async function setup(api) {
  r = new THREE.WebGPURenderer({ canvas: api.canvas });
  await r.init();
  s = new THREE.Scene();
  c = new THREE.OrthographicCamera(-1, 1, 1, -1, 0, 1);
  const g = new THREE.PlaneGeometry(2, 2);
  g.setAttribute('color', new THREE.Float32BufferAttribute(new Array(4).fill([0, 0, 1]).flat(), 3));
  s.add(new THREE.Mesh(g, new THREE.ShaderMaterial({ vertexColors: true,
    vertexShader: 'varying vec3 vColor; void main() { vColor = color; gl_Position = projectionMatrix * modelViewMatrix * vec4(position, 1.0); }',
    fragmentShader: 'varying vec3 vColor; void main() {\n#ifdef USE_COLOR\n  gl_FragColor = vec4(vColor, 1.0);\n#endif\n}' })));
}
export function render() { r.render(s, c); }
"#;
    let f = run("vertex-colors", body, 0).expect("renders");
    assert!(near(px(&f, 32, 32), [0, 0, 255]), "{:?}", px(&f, 32, 32));
}

#[test]
fn unsupported_input_fails_the_frame_naming_the_line() {
    let cases = [
        // three.js only logs these uniform types and the mesh draws black.
        (
            "mat2",
            "uniforms: { R: { value: [1, 0, 0, 1] } }, fragmentShader: `uniform mat2 R;\nvoid main() { gl_FragColor = vec4(R[0], 0.0, 1.0); }`",
            "line 1: mat2 uniforms are not supported",
        ),
        (
            "struct",
            "fragmentShader: `struct Li { vec3 c; };\nuniform Li L;\nvoid main() { gl_FragColor = vec4(L.c, 1.0); }`",
            "line 2: Li uniforms are not supported",
        ),
        // naga's validator: the reason and the statement's line, not the function header.
        ("type", "fragmentShader: `void main() {\n  vec3 a = vec3(1.0);\n  float b = a;\n  gl_FragColor = vec4(b);\n}`", "line 3: The type of"),
        // naga's parser would overflow the helper's stack.
        (
            "nesting",
            &format!("fragmentShader: `void main() {{\n  gl_FragColor = vec4({}1.0{});\n}}`", "(".repeat(5000), ")".repeat(5000)),
            "line 2: expressions nest deeper than 256 levels",
        ),
    ];
    for (name, params, want) in cases {
        let e = run(name, &fullscreen(&format!("new THREE.ShaderMaterial({{ {params} }})"), ""), 0).expect_err(name);
        assert!(e.contains(&format!("GLSL fragment shader {want}")), "{name}: {e}");
    }
}

#[test]
fn materials_sharing_shaders_keep_their_own_values_and_defines() {
    // three.js reuses one built program for materials with the same shader text; each draw must
    // still read its own material's uniforms (and textures), and different defines must not share.
    let body = r#"
import * as THREE from 'three';
let r, s, c;
const tex = (rgb) => { const t = new THREE.DataTexture(new Uint8Array([...rgb, 255]), 1, 1); t.needsUpdate = true; return t; };
const mat = (u, t, defines) => new THREE.ShaderMaterial({ defines, uniforms: { uC: { value: new THREE.Vector3(...u) }, map: { value: tex(t) } },
  vertexShader: 'varying vec2 vUv; void main() { vUv = uv; gl_Position = projectionMatrix * modelViewMatrix * vec4(position, 1.0); }',
  fragmentShader: 'uniform vec3 uC; uniform sampler2D map; varying vec2 vUv; void main() { gl_FragColor = vec4(uC + texture2D(map, vUv).rgb * K, 1.0); }' });
export async function setup(api) {
  r = new THREE.WebGPURenderer({ canvas: api.canvas });
  await r.init();
  s = new THREE.Scene();
  c = new THREE.OrthographicCamera(-1, 1, 1, -1, 0, 1);
  [[-0.75, mat([1, 0, 0], [0, 0, 0], { K: 0.0 })], [-0.25, mat([0, 0, 0], [0, 255, 0], { K: 1.0 })], [0.25, mat([0, 0, 0], [0, 0, 255], { K: 1.0 })], [0.75, mat([0, 0, 0], [0, 0, 255], { K: 0.0 })]]
    .forEach(([x, m]) => { const q = new THREE.Mesh(new THREE.PlaneGeometry(0.5, 2), m); q.position.x = x; s.add(q); });
}
export function render() { r.render(s, c); }
"#;
    let f = run("shared-program", body, 0).expect("renders");
    for (x, want) in [(8, [255, 0, 0]), (24, [0, 255, 0]), (40, [0, 0, 255]), (56, [0, 0, 0])] {
        assert!(near(px(&f, x, 32), want), "x={x}: {:?} want {want:?}", px(&f, x, 32));
    }
}
