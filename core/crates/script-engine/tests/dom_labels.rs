//! DOM labels lane: CSS2DRenderer / CSS3DRenderer elements draw into the frame (js/dom.js,
//! src/dom.rs, vendor/appa/css-renderers.js), and CSS2D labels show up in the scene outline.

use std::path::PathBuf;
use std::time::Duration;

use appa_script_engine::{Engine, EngineConfig, Frame};

const W: u32 = 160;
const H: u32 = 90;

fn engine(name: &str, body: &str) -> Engine {
    let dir = std::env::temp_dir().join(format!("appa-dom-test-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("scene.js");
    std::fs::write(&script, body).unwrap();
    let crate_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut eng = Engine::new(EngineConfig {
        width: W,
        height: H,
        fps: 30,
        duration_frames: 100,
        seed: 1,
        assets_dir: crate_dir.join("vendor/assets"),
        vendor_dir: crate_dir.join("vendor"),
        frame_limit: Duration::from_secs(5),
        setup_limit: Duration::from_secs(30),
    })
    .unwrap();
    eng.load(&script, "{}").unwrap();
    eng
}

fn px(f: &Frame, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * f.width + x) * 4) as usize;
    [f.rgba[i], f.rgba[i + 1], f.rgba[i + 2], f.rgba[i + 3]]
}

/// A black WebGPU scene with one CSS2D label (white box and text, 40x20) on an object at the origin.
fn css2d(extra: &str) -> String {
    format!(
        r#"
import * as THREE from 'three';
import {{ CSS2DRenderer, CSS2DObject }} from 'three/addons/renderers/CSS2DRenderer.js';
let r, labels, scene, camera, label;
export async function setup(api) {{
  r = new THREE.WebGPURenderer({{ canvas: api.canvas }});
  r.setSize(api.width, api.height, false);
  await r.init();
  scene = new THREE.Scene();
  scene.background = new THREE.Color(0x000000);
  camera = new THREE.PerspectiveCamera(45, api.width / api.height, 0.1, 100);
  camera.position.z = 5;
  const anchor = new THREE.Group();
  anchor.name = 'Anchor';
  scene.add(anchor);
  const style = document.createElement('style');
  style.textContent = '.tag {{ background: #ffffff; color: #ffffff; width: 40px; height: 20px }}';
  document.head.appendChild(style);
  const div = document.createElement('div');
  div.className = 'tag';
  div.innerHTML = 'Earth<br><span>moon</span>';
  label = new CSS2DObject(div);
  label.name = 'Label';
  anchor.add(label);
  labels = new CSS2DRenderer();
  labels.setSize(api.width, api.height);
  document.body.appendChild(labels.domElement);
  {extra}
}}
export function render(frame) {{
  label.position.x = frame === 1 ? 1 : 0;
  r.render(scene, camera);
  labels.render(scene, camera);
}}
"#
    )
}

#[test]
fn css2d_label_draws_centred_on_its_object() {
    let mut eng = engine("css2d", &css2d(""));
    let f = eng.render(0).unwrap();
    // Centred on the projected origin: 40x20 white box over (80, 45); outside it the black scene.
    assert_eq!(px(&f, 80, 45)[..3], [255, 255, 255]);
    assert_eq!(px(&f, 62, 37)[..3], [255, 255, 255]);
    assert_eq!(px(&f, 55, 45)[..3], [0, 0, 0]);
    assert_eq!(px(&f, 80, 60)[..3], [0, 0, 0]);
    // It follows the object: at x = 1 the label moves right, off the centre.
    let moved = eng.render(1).unwrap();
    assert_eq!(px(&moved, 62, 37)[..3], [0, 0, 0]);
    // Frame 0 again is the same picture (no state kept between frames).
    assert_eq!(eng.render(0).unwrap().rgba, f.rgba);
}

#[test]
fn hidden_labels_do_not_draw() {
    for (name, extra) in [("invisible", "label.visible = false;"), ("visibility", "div.style.visibility = 'hidden';"), ("opacity", "div.style.opacity = 0;")] {
        let f = engine(name, &css2d(extra)).render(0).unwrap();
        assert_eq!(px(&f, 80, 45)[..3], [0, 0, 0], "{name}");
    }
}

#[test]
fn css2d_labels_are_in_the_outline() {
    let mut eng = engine("outline", &css2d(""));
    let o = eng.scene_outline(0).unwrap();
    let l = o.objects.iter().find(|o| o.name == "Label").unwrap();
    assert_eq!(l.parent.as_deref(), Some("scene/Anchor"));
    let info = l.label.as_ref().unwrap();
    assert_eq!((info.renderer.as_str(), info.text.as_str(), info.class_name.as_str()), ("css2d", "Earth\nmoon", "tag"));
    assert!(o.objects.iter().filter(|o| o.name != "Label").all(|o| o.label.is_none()));
}

#[test]
fn css3d_only_page_draws_a_perspective_quad_on_transparent() {
    let body = r#"
import * as THREE from 'three';
import { CSS3DRenderer, CSS3DObject } from 'three/addons/renderers/CSS3DRenderer.js';
let r, scene, camera, obj;
export function setup(api) {
  scene = new THREE.Scene();
  camera = new THREE.PerspectiveCamera(45, api.width / api.height, 1, 5000);
  camera.position.z = 200;
  r = new CSS3DRenderer();
  r.setSize(api.width, api.height);
  const el = document.createElement('div');
  el.style.cssText = 'background-color: #ff0000; width: 60px; height: 60px';
  obj = new CSS3DObject(el);
  scene.add(obj);
}
export function render(frame) {
  obj.rotation.y = frame === 1 ? 1.2 : 0;
  r.render(scene, camera);
}
"#;
    let mut eng = engine("css3d", body);
    let f = eng.render(0).unwrap();
    assert_eq!(px(&f, 80, 45), [255, 0, 0, 255]);
    assert_eq!(px(&f, 2, 2)[3], 0, "no canvas: the rest of the frame is transparent");
    // Turned about y, the near edge is taller than the far edge (a real perspective quad).
    let t = eng.render(1).unwrap();
    let column = |x: u32| (0..H).filter(|&y| px(&t, x, y)[3] > 128).count();
    let xs: Vec<u32> = (0..W).filter(|&x| column(x) > 0).collect();
    let (left, right) = (column(xs[1]), column(xs[xs.len() - 2]));
    assert!(left > right + 2, "left edge {left} px, right edge {right} px");
}

#[test]
fn label_text_draws_in_its_color() {
    let mut eng = engine("text", &css2d("div.style.color = 'red';"));
    let f = eng.render(0).unwrap();
    let red = (60..100).flat_map(|x| (35..55).map(move |y| (x, y))).filter(|&(x, y)| matches!(px(&f, x, y), [r, g, _, _] if r > 200 && g < 80)).count();
    assert!(red > 20, "{red} red text pixels in the label box");
}

#[test]
fn css_color_forms_all_draw() {
    for (i, c) in ["hsl(0, 100%, 50%)", "hsla(0,100%,50%,1)", "rgb(255 0 0)", "rgb(255 0 0 / 100%)", "Red", "#f00f", "currentColor"].iter().enumerate() {
        let extra = format!("div.style.color = 'red'; div.style.background = '{c}';");
        let f = engine(&format!("color{i}"), &css2d(&extra)).render(0).unwrap();
        assert_eq!(px(&f, 62, 37)[..3], [255, 0, 0], "{c}");
    }
}

#[test]
fn a_style_applies_only_once_appended() {
    let extra = "const s = document.createElement('style'); s.textContent = '.tag { background: #ff0000 }';";
    let f = engine("unappended", &css2d(extra)).render(0).unwrap();
    assert_eq!(px(&f, 62, 37)[..3], [255, 255, 255]);
    let f = engine("appended", &css2d(&format!("{extra} document.body.appendChild(s);"))).render(0).unwrap();
    assert_eq!(px(&f, 62, 37)[..3], [255, 0, 0]);
}

#[test]
fn margins_and_right_bottom_offsets() {
    // margin-top: -10px lifts the 40x20 box (y 35..55) to y 25..45.
    let f = engine("margin", &css2d("div.style.marginTop = '-10px';")).render(0).unwrap();
    assert_eq!(px(&f, 62, 28)[..3], [255, 255, 255]);
    assert_eq!(px(&f, 62, 50)[..3], [0, 0, 0]);
    // An absolute child at right: 0 / bottom: 0 sits in the box's bottom-right corner (x 60..100, y 35..55).
    let corner = "const n = document.createElement('div'); n.style.cssText = 'position: absolute; right: 0; bottom: 0; width: 10px; height: 10px; background: #ff0000'; div.appendChild(n);";
    let f = engine("corner", &css2d(corner)).render(0).unwrap();
    assert_eq!(px(&f, 97, 52)[..3], [255, 0, 0]);
    assert_eq!(px(&f, 63, 52)[..3], [255, 255, 255]);
    // left: 0; right: 0 stretches it across, edge to edge.
    let wide = "const n = document.createElement('div'); n.style.cssText = 'position: absolute; left: 0; right: 0; top: 0; height: 4px; background: #ff0000'; div.appendChild(n);";
    let f = engine("stretch", &css2d(wide)).render(0).unwrap();
    assert_eq!(px(&f, 61, 36)[..3], [255, 0, 0]);
    assert_eq!(px(&f, 98, 36)[..3], [255, 0, 0]);
}

#[test]
fn other_spellings_of_the_renderer_import_draw() {
    for (i, path) in ["three/examples/jsm/renderers/CSS2DRenderer.js", "three/addons/renderers/CSS2DRenderer"].iter().enumerate() {
        let body = css2d("").replace("three/addons/renderers/CSS2DRenderer.js", path);
        let f = engine(&format!("path{i}"), &body).render(0).unwrap();
        assert_eq!(px(&f, 62, 37)[..3], [255, 255, 255], "{path}");
    }
}

/// Review (merge seam): a pasted browser loop draws its labels from the rAF callback, which runs
/// before the frame's overlay list used to be reset; the labels were thrown away.
#[test]
fn browser_loop_labels_drawn_from_raf_survive() {
    let css2d = r#"
import * as THREE from 'three';
import { CSS2DRenderer, CSS2DObject } from 'three/addons/renderers/CSS2DRenderer.js';
const scene = new THREE.Scene();
scene.background = new THREE.Color(0x000000);
const camera = new THREE.PerspectiveCamera(45, window.innerWidth / window.innerHeight, 0.1, 100);
camera.position.z = 5;
const renderer = new THREE.WebGPURenderer();
renderer.setSize(window.innerWidth, window.innerHeight);
document.body.appendChild(renderer.domElement);
const labels = new CSS2DRenderer();
labels.setSize(window.innerWidth, window.innerHeight);
document.body.appendChild(labels.domElement);
const div = document.createElement('div');
div.style.cssText = 'background: #ffffff; width: 40px; height: 20px';
scene.add(new CSS2DObject(div));
function animate() {
  requestAnimationFrame(animate);
  renderer.render(scene, camera);
  labels.render(scene, camera);
}
animate();
"#;
    let mut eng = engine("raf-css2d", css2d);
    assert!(eng.is_sequential());
    for n in [0, 1, 5] {
        let f = eng.render(n).unwrap_or_else(|e| panic!("frame {n}: {e}"));
        assert_eq!(px(&f, 80, 45)[..3], [255, 255, 255], "frame {n}: label missing");
    }
    let css3d = r#"
import * as THREE from 'three';
import { CSS3DRenderer, CSS3DObject } from 'three/addons/renderers/CSS3DRenderer.js';
const scene = new THREE.Scene();
const camera = new THREE.PerspectiveCamera(45, window.innerWidth / window.innerHeight, 1, 5000);
camera.position.z = 200;
const r = new CSS3DRenderer();
r.setSize(window.innerWidth, window.innerHeight);
document.body.appendChild(r.domElement);
const el = document.createElement('div');
el.style.cssText = 'background-color: #ff0000; width: 60px; height: 60px';
scene.add(new CSS3DObject(el));
function animate() {
  requestAnimationFrame(animate);
  r.render(scene, camera);
}
animate();
"#;
    let mut eng = engine("raf-css3d", css3d);
    for n in [0, 1] {
        let f = eng.render(n).unwrap_or_else(|e| panic!("frame {n}: {e}"));
        assert_eq!(px(&f, 80, 45), [255, 0, 0, 255], "frame {n}");
    }
}
