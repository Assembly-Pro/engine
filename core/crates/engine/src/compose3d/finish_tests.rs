//! Finishing on 3D Scene layers through the real scene helper: the comp camera's depth of field
//! and the comp's motion blur reach the scene's parts (docs/compose-3d.md, "finishing"). Ignored
//! by default (needs `appa-scene-helper` and a GPU):
//! `cargo test -p assembly-engine compose3d::finish_tests -- --ignored --test-threads=1`.
//! `APPA_STILLS_DIR=<dir>` keeps the stills (PNG).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use assembly_motion_engine as ec;
use assembly_project::{Scene3d, SceneSource};
use ec::color::Label;
use ec::keyframe::Value;
use ec::project::scene3d::Scene3dLayer;
use ec::project::{Comp, Footage, ItemId, ItemKind, LayerSource, Project, Solid, build};
use ec::render::scene3d::SceneRequest;
use ec::render::scene3d::camera::scene_to_comp;
use ec::render::{FootageSource, RenderOpts, Renderer};
use ec::time::{FrameRate, Tick};

const W: u32 = 640;
const H: u32 = 360;

/// The host Assembly Pro Engine gives every motion graphic, reduced to the 3D bridge.
struct Host;
impl FootageSource for Host {
    fn frame(&self, _: ItemId, _: &Footage, _: Tick) -> Option<Arc<ec::raster::Image>> {
        None
    }
    fn scene3d_frame(&self, req: &SceneRequest) -> Option<Arc<ec::raster::Image>> {
        super::render_bridge::scene_frame(req)
    }
    fn scene3d_depth(&self, req: &SceneRequest) -> Option<Arc<Vec<f32>>> {
        super::render_bridge::scene_depth(req)
    }
}

/// A white 0.6 x 0.4 unit card facing the camera at `x` (+ `speed` units per frame, from `frame`,
/// which is fractional between frames), nothing else (see-through).
fn script(name: &str, x: f64, speed: f64) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("appa-finish-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let js = dir.join("card.js");
    std::fs::write(
        &js,
        format!(
            r#"import * as THREE from 'three';
let renderer, scene, camera, card;
export async function setup(ctx) {{
  renderer = new THREE.WebGPURenderer({{ canvas: ctx.canvas, antialias: false }});
  renderer.setClearColor(0x000000, 0);
  await renderer.init();
  scene = new THREE.Scene();
  camera = new THREE.PerspectiveCamera(35, ctx.aspect, 0.1, 1000);
  camera.position.set(0, 0, 6);
  scene.add(camera);
  card = new THREE.Mesh(new THREE.PlaneGeometry(0.6, 0.4), new THREE.MeshBasicMaterial({{ color: 0xffffff }}));
  scene.add(card);
}}
export function render(frame, ctx) {{
  card.position.x = {x} + {speed} * frame;
  renderer.render(scene, camera);
}}
"#
        ),
    )
    .unwrap();
    js
}

fn scene_layer(p: &mut Project, c: &Comp, js: &Path, use_comp_camera: bool) -> ec::project::Layer {
    let sc = Scene3d::new(
        SceneSource::File { path: js.to_string_lossy().into() },
        js.parent().unwrap().to_string_lossy().into(),
        W,
        H,
        assembly_time::FrameRate::FPS_30,
        60,
    );
    let mut l = Scene3dLayer::new(serde_json::to_value(&sc).unwrap());
    l.use_comp_camera = use_comp_camera;
    build::layer(p, c, "Scene", LayerSource::Scene3d(Box::new(l)), (W, H), None)
}

fn comp(p: &mut Project, mb: bool) -> (ItemId, Comp) {
    p.settings.bit_depth = ec::project::BitDepth::Bpc32;
    let mut c = Comp::new(W, H, FrameRate::FPS_30, Tick::from_seconds_f64(2.0));
    c.enable_motion_blur = mb;
    let cid = p.add_item("Comp", Label::Sandstone, None, ItemKind::Comp(c.clone().into()));
    (cid, c)
}

fn render(p: &Project, cid: ItemId, t: f64) -> ec::raster::Image {
    Renderer::new(p, &Host, RenderOpts::default()).comp_frame(cid, Tick::from_seconds_f64(t))
}

fn keep(name: &str, img: &ec::raster::Image) {
    if let Some(out) = std::env::var_os("APPA_STILLS_DIR") {
        let png = assembly_export::encode_png(img.to_rgba8(), img.width, img.height).unwrap();
        std::fs::write(Path::new(&out).join(format!("finish-{name}.png")), png).unwrap();
    }
}

/// Pixels of row `y` in `xs` whose alpha is strictly between 0.05 and 0.95.
fn soft(img: &ec::raster::Image, y: i64, xs: std::ops::Range<i64>) -> usize {
    xs.filter(|&x| (0.05..0.95).contains(&img.get(x, y)[3])).count()
}

/// One comp camera with depth of field blurs a 3D-style card and the scene's own card (same size,
/// same depth, mirrored left/right) alike; with focus on them both are sharp.
#[test]
#[ignore = "needs the appa-scene-helper binary and a GPU"]
fn the_comp_cameras_depth_of_field_blurs_scene_parts_like_3d_layers() {
    assembly_render::scene3d::stop_all();
    let js = script("dof", -0.8, 0.0);
    let build_comp = |focus_on_cards: bool| {
        let mut p = Project::default();
        let (cid, c) = comp(&mut p, false);
        let mut cam = build::layer(&mut p, &c, "Camera", LayerSource::Camera, (W, H), None);
        let zoom = cam.props.prop("cameraOptions/zoom").unwrap().value.as_f64();
        let set = |cam: &mut ec::project::Layer, k: &str, v: Value| cam.props.prop_mut(&format!("cameraOptions/{k}")).unwrap().value = v;
        set(&mut cam, "dof", Value::Bool(true));
        set(&mut cam, "aperture", Value::Scalar(200.0));
        set(&mut cam, "focusDistance", Value::Scalar(if focus_on_cards { zoom } else { zoom * 0.6 }));
        // The scene's card is 120 x 80 comp px at scene x -0.8; the 3D layer's at +0.8.
        let sid = p.add_item("Card", Label::Red, None, ItemKind::Solid(Solid { color: [1.0; 3], width: 120, height: 80, pixel_aspect: 1.0 }));
        let mut card = build::layer(&mut p, &c, "Card", LayerSource::Solid { item: sid }, (120, 80), None);
        card.switches.three_d = true;
        let at = scene_to_comp([0.8, 0.0, 0.0], f64::from(W), f64::from(H));
        card.props.prop_mut("transform/position").unwrap().value = Value::Vec3([at.x, at.y, at.z]);
        let scene = scene_layer(&mut p, &c, &js, true);
        p.comp_mut(cid).unwrap().layers.extend([cam, card, scene]);
        (p, cid)
    };
    let (p, cid) = build_comp(false);
    let blurred = render(&p, cid, 0.0);
    keep("dof-blurred", &blurred);
    let (p, cid) = build_comp(true);
    let sharp = render(&p, cid, 0.0);
    keep("dof-sharp", &sharp);
    assembly_render::scene3d::stop_all();
    let _ = std::fs::remove_dir_all(js.parent().unwrap());
    let y = i64::from(H / 2);
    let (scene_soft, layer_soft) = (soft(&blurred, y, 0..i64::from(W / 2)), soft(&blurred, y, i64::from(W / 2)..i64::from(W)));
    assert!(layer_soft >= 10, "the 3D layer is out of focus: {layer_soft} soft px");
    assert!(scene_soft.abs_diff(layer_soft) <= 3, "the scene's card blurs like the 3D layer: scene {scene_soft}, layer {layer_soft}");
    let (s, l) = (soft(&sharp, y, 0..i64::from(W / 2)), soft(&sharp, y, i64::from(W / 2)..i64::from(W)));
    assert!(s <= 2 && l <= 2, "in focus: sharp (scene {s}, layer {l})");
}

/// A scene part moving 0.1 units per frame (about 9.5 px through the script's own camera) smears
/// over the open shutter when the layer and comp have motion blur on (180 degrees: about 4.7 px
/// per edge), and has hard edges otherwise.
#[test]
#[ignore = "needs the appa-scene-helper binary and a GPU"]
fn motion_blur_smears_moving_scene_parts() {
    assembly_render::scene3d::stop_all();
    let js = script("mb", -1.0, 0.1);
    let frame = |mb: bool| {
        let mut p = Project::default();
        let (cid, c) = comp(&mut p, mb);
        let mut scene = scene_layer(&mut p, &c, &js, false);
        scene.switches.motion_blur = true;
        p.comp_mut(cid).unwrap().layers.push(scene);
        render(&p, cid, 0.5)
    };
    let (still, smeared) = (frame(false), frame(true));
    keep("mb-off", &still);
    keep("mb-on", &smeared);
    assembly_render::scene3d::stop_all();
    let _ = std::fs::remove_dir_all(js.parent().unwrap());
    let y = i64::from(H / 2);
    let (a, b) = (soft(&still, y, 0..i64::from(W)), soft(&smeared, y, 0..i64::from(W)));
    assert!(a <= 2, "no motion blur: hard edges ({a} soft px)");
    assert!((6..=14).contains(&b), "motion blur: both edges smeared about 4.7 px ({b} soft px)");
}
