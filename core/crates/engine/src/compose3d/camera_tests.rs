//! "Use composition camera" end to end through the real scene helper (lane: camera): a comp with
//! an industry-standard camera layer, a 3D Scene layer drawn through it and 3D-style cards
//! placed at two scene parts' positions (`scene_to_comp`). The parts and the cards land on the same
//! pixels. Ignored by default (needs `appa-scene-helper` and a GPU):
//! `cargo test -p assembly-engine compose3d::camera_tests -- --ignored`. Set
//! `APPA_CAMERA_STILLS=<dir>` to keep the composited stills (PNG).

use std::sync::{Arc, Mutex};

use assembly_motion_engine as ec;
use assembly_scene::{HelperConfig, Overrides, SceneHelper, SceneLoad, embedded_script, vendor_dir};
use ec::color::Label;
use ec::keyframe::{Keyframe, Value};
use ec::project::scene3d::Scene3dLayer;
use ec::project::{Comp, Footage, ItemId, ItemKind, LayerSource, Project, Solid, build};
use ec::render::scene3d::SceneRequest;
use ec::render::scene3d::camera::scene_to_comp;
use ec::render::three_d::camera::CameraState;
use ec::render::{FootageSource, RenderOpts, Renderer};
use ec::time::{FrameRate, Tick};

const W: u32 = 960;
const H: u32 = 540;
/// Scene parts (scene units): a red and a blue cube.
const RED: [f64; 3] = [1.0, 0.4, -0.3];
const BLUE: [f64; 3] = [-1.4, -0.6, 0.8];

const SCRIPT: &str = r#"
import * as THREE from 'three';
let renderer, scene, camera;
export async function setup(ctx) {
  renderer = new THREE.WebGPURenderer({ canvas: ctx.canvas, antialias: false });
  await renderer.init();
  scene = new THREE.Scene();
  scene.background = new THREE.Color(0x202020);
  camera = new THREE.PerspectiveCamera(35, ctx.aspect, 0.1, 1000);
  camera.position.set(0, 0, 6);
  scene.add(camera);
  const cube = (c, p) => { const m = new THREE.Mesh(new THREE.BoxGeometry(0.16, 0.16, 0.16), new THREE.MeshBasicMaterial({ color: c })); m.position.set(...p); scene.add(m); };
  cube(0xff0000, [RED]);
  cube(0x0000ff, [BLUE]);
  const grid = new THREE.GridHelper(6, 12, 0x888888, 0x555555); scene.add(grid);
}
export function render(frame, ctx) { renderer.render(scene, camera); }
"#;

/// Records the comp camera of each scene request (the frame itself is drawn below).
#[derive(Default)]
struct Host(Mutex<Vec<Option<CameraState>>>);

impl FootageSource for Host {
    fn frame(&self, _: ItemId, _: &Footage, _: Tick) -> Option<Arc<ec::raster::Image>> {
        None
    }
    fn scene3d_frame(&self, req: &SceneRequest) -> Option<Arc<ec::raster::Image>> {
        self.0.lock().unwrap().push(req.camera);
        None
    }
}

fn solid3(p: &mut Project, comp: &Comp, color: [f32; 3], pos: ec::geom::Vec3) -> ec::project::Layer {
    let sid = p.add_item("Card", Label::Red, None, ItemKind::Solid(Solid { color, width: 12, height: 12, pixel_aspect: 1.0 }));
    let mut l = build::layer(p, comp, "Card", LayerSource::Solid { item: sid }, (12, 12), None);
    l.switches.three_d = true;
    l.props.prop_mut("transform/position").unwrap().value = Value::Vec3([pos.x, pos.y, pos.z]);
    l
}

/// Comp: a moving, rolled two-node camera, green/yellow cards at the parts, the 3D Scene layer.
fn project() -> (Project, ItemId) {
    let mut p = Project::default();
    p.settings.bit_depth = ec::project::BitDepth::Bpc32;
    let comp = Comp::new(W, H, FrameRate::FPS_30, Tick::from_seconds_f64(2.0));
    let cid = p.add_item("Comp", Label::Sandstone, None, ItemKind::Comp(comp.clone().into()));
    let mut cam = build::layer(&mut p, &comp, "Camera", LayerSource::Camera, (W, H), None);
    cam.props.prop_mut("transform/position").unwrap().keys = vec![
        Keyframe::new(Tick::ZERO, Value::Vec3([200.0, -250.0, -1500.0])),
        Keyframe::new(Tick::from_seconds_f64(1.0), Value::Vec3([1100.0, 600.0, -900.0])),
    ];
    cam.props.prop_mut("transform/poi").unwrap().value = Value::Vec3([500.0, 280.0, 50.0]);
    cam.props.prop_mut("transform/rotation").unwrap().value = Value::Scalar(12.0);
    cam.props.prop_mut("cameraOptions/zoom").unwrap().value = Value::Scalar(1100.0);
    let (w, h) = (f64::from(W), f64::from(H));
    let red = solid3(&mut p, &comp, [0.0, 1.0, 0.0], scene_to_comp(RED, w, h));
    let blue = solid3(&mut p, &comp, [1.0, 1.0, 0.0], scene_to_comp(BLUE, w, h));
    let mut sc = Scene3dLayer::new(serde_json::json!({}));
    sc.use_comp_camera = true;
    let scene = build::layer(&mut p, &comp, "Scene", LayerSource::Scene3d(Box::new(sc)), (W, H), None);
    let c = p.comp_mut(cid).unwrap();
    c.layers.extend([cam, red, blue, scene]);
    (p, cid)
}

/// Centroid of the pixels `pick` accepts.
fn centroid(rgba: &[u8], pick: impl Fn(&[u8]) -> bool) -> Option<[f64; 2]> {
    let (mut sx, mut sy, mut n) = (0.0, 0.0, 0.0);
    for (i, px) in rgba.chunks_exact(4).enumerate() {
        if pick(px) {
            sx += (i % W as usize) as f64 + 0.5;
            sy += (i / W as usize) as f64 + 0.5;
            n += 1.0;
        }
    }
    (n > 0.0).then(|| [sx / n, sy / n])
}

fn near(a: [f64; 2], b: [f64; 2], tol: f64) -> bool {
    (a[0] - b[0]).hypot(a[1] - b[1]) <= tol
}

#[test]
#[ignore = "needs the appa-scene-helper binary and a GPU"]
fn scene_parts_and_cards_line_up_through_the_comp_camera() {
    let cfg = HelperConfig::locate().expect("helper binary (build it or set APPA_SCENE_HELPER)");
    let vendor = vendor_dir(&cfg.exe);
    let mut helper = SceneHelper::start(cfg).expect("helper starts");
    let code = SCRIPT.replace("[RED]", &format!("{RED:?}")).replace("[BLUE]", &format!("{BLUE:?}"));
    helper
        .load(SceneLoad {
            script: embedded_script(&code).expect("script file"),
            assets_dir: Default::default(),
            vendor_dir: vendor,
            controls_json: "{}".into(),
            fps: 30,
            duration_frames: 60,
            seed: 1,
            width: W,
            height: H,
            frame_limit_ms: 10_000,
            setup_limit_ms: 60_000,
            overrides: None,
            videos: Vec::new(),
            page: None,
        })
        .expect("scene loads");
    let shot = helper.outline(0).expect("outline").shot_camera;

    let (p, cid) = project();
    let (w, h) = (f64::from(W), f64::from(H));
    let out_dir = std::env::var_os("APPA_CAMERA_STILLS").map(std::path::PathBuf::from);
    for (i, secs) in [0.0, 0.5, 1.0].into_iter().enumerate() {
        let t = Tick::from_seconds_f64(secs);
        let host = Host::default();
        let cards = Renderer::new(&p, &host, RenderOpts::default()).comp_frame(cid, t);
        let cam = host.0.lock().unwrap()[0].expect("comp camera in the request");
        let comp = p.comp(cid).unwrap();
        let req = SceneRequest {
            comp: cid,
            layer: comp.layers[3].id,
            scene: match &comp.layers[3].source {
                LayerSource::Scene3d(s) => s,
                _ => unreachable!(),
            },
            time: t,
            comp_size: (W, H),
            width: W,
            height: H,
            camera: Some(cam),
            subframe: false,
        };
        let ov = super::render_bridge::comp_camera_overrides(&Overrides::default(), &shot, &req).expect("overrides");
        helper.set_overrides(ov).expect("overrides valid");
        let mut frame = helper.frame(0, W, H).expect("frame").rgba;

        let red_px = centroid(&frame, |p| p[0] > 200 && p[1] < 60 && p[2] < 60).expect("red part on screen");
        let blue_px = centroid(&frame, |p| p[2] > 200 && p[0] < 60 && p[1] < 60).expect("blue part on screen");
        let red_ae = cam.project(w, h, scene_to_comp(RED, w, h)).expect("in front");
        let blue_ae = cam.project(w, h, scene_to_comp(BLUE, w, h)).expect("in front");
        // Cards drawn by the compositor (green at red, yellow at blue).
        let card_rgba: Vec<u8> = cards.data.iter().flat_map(|px| px.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)).collect();
        let green = centroid(&card_rgba, |p| p[3] > 128 && p[1] > 200 && p[0] < 60).expect("green card");
        let yellow = centroid(&card_rgba, |p| p[3] > 128 && p[0] > 200 && p[1] > 200).expect("yellow card");
        assert!(near(red_px, [red_ae.x, red_ae.y], 1.5), "t={secs}: red part {red_px:?} vs comp camera {red_ae:?}");
        assert!(near(blue_px, [blue_ae.x, blue_ae.y], 1.5), "t={secs}: blue part {blue_px:?} vs comp camera {blue_ae:?}");
        assert!(near(green, red_px, 1.5), "t={secs}: card {green:?} vs part {red_px:?}");
        assert!(near(yellow, blue_px, 1.5), "t={secs}: card {yellow:?} vs part {blue_px:?}");

        if let Some(dir) = &out_dir {
            // Cards at 60% over the scene frame (layer order: cards above the scene).
            for (dst, src) in frame.chunks_exact_mut(4).zip(card_rgba.chunks_exact(4)) {
                if src[3] > 128 {
                    for k in 0..3 {
                        dst[k] = ((f64::from(dst[k]) * 0.4) + f64::from(src[k]) * 0.6) as u8;
                    }
                }
            }
            std::fs::create_dir_all(dir).expect("still dir");
            image::RgbaImage::from_raw(W, H, frame).expect("rgba").save(dir.join(format!("comp-camera-{i}.png"))).expect("png");
        }
    }
}

#[test]
fn comp_camera_replaces_only_the_shot_cameras_pose() {
    use assembly_scene::{Ease, Override, Property, Value as SV};
    let keep = |id: &str, property| Override { id: id.into(), property, value: Some(SV::Number(1.0)), keys: None, ease: Ease::Linear };
    let scene = Overrides {
        overrides: vec![keep("cam", Property::CameraTarget), keep("cam", Property::Position), keep("cube", Property::Position), keep("cam", Property::Visible)],
    };
    let (p, cid) = project();
    let comp = p.comp(cid).unwrap();
    let LayerSource::Scene3d(s) = &comp.layers[3].source else { unreachable!() };
    let mut req =
        SceneRequest { comp: cid, layer: comp.layers[3].id, scene: s, time: Tick::ZERO, comp_size: (W, H), width: W, height: H, camera: None, subframe: false };
    assert!(super::render_bridge::comp_camera_overrides(&scene, "cam", &req).is_none(), "no comp camera: scene camera");
    req.camera = Some(ec::render::three_d::camera::default_camera(f64::from(W), f64::from(H)));
    let out = super::render_bridge::comp_camera_overrides(&scene, "cam", &req).expect("overrides");
    let props: Vec<(&str, Property)> = out.overrides.iter().map(|o| (o.id.as_str(), o.property)).collect();
    assert_eq!(
        props,
        [("cube", Property::Position), ("cam", Property::Visible), ("cam", Property::Position), ("cam", Property::Rotation), ("cam", Property::CameraFov)]
    );
    let Some(SV::Vec3(eye)) = &out.overrides[2].value else { panic!("eye") };
    assert!(eye[0].abs() < 1e-9 && eye[1].abs() < 1e-9 && eye[2] > 0.0, "default camera on the scene's +z axis: {eye:?}");
}
