//! The host bridge: a 3D Scene layer draws what the host returns, at comp size and layer time,
//! with the comp camera only when asked.

use std::sync::{Arc, Mutex};

use assembly_motion_color::Label;
use assembly_motion_project::build;
use assembly_motion_project::scene3d::Scene3dLayer;
use assembly_motion_project::{Comp, Footage, ItemId, ItemKind, LayerSource, Project};
use assembly_motion_time::{FrameRate, Tick};

use super::SceneRequest;
use crate::{FootageSource, Image, RenderOpts, Renderer};

/// A host that paints every scene frame green and records the requests.
#[derive(Default)]
struct Host(Mutex<Vec<(u32, u32, Tick, bool)>>);

impl FootageSource for Host {
    fn frame(&self, _: ItemId, _: &Footage, _: Tick) -> Option<Arc<Image>> {
        None
    }
    fn scene3d_frame(&self, req: &SceneRequest) -> Option<Arc<Image>> {
        self.0.lock().unwrap().push((req.width, req.height, req.time, req.camera.is_some()));
        Some(Arc::new(Image::filled(req.width, req.height, [0.0, 1.0, 0.0, 1.0])))
    }
}

fn project(use_comp_camera: bool) -> (Project, ItemId) {
    let mut p = Project::default();
    p.settings.bit_depth = assembly_motion_project::BitDepth::Bpc32;
    let comp = Comp::new(200, 100, FrameRate::FPS_30, Tick::from_seconds_f64(2.0));
    let cid = p.add_item("Comp", Label::Sandstone, None, ItemKind::Comp(comp.clone().into()));
    let mut sc = Scene3dLayer::new(serde_json::json!({}));
    sc.use_comp_camera = use_comp_camera;
    let mut l = build::layer(&mut p, &comp, "Scene", LayerSource::Scene3d(Box::new(sc)), (200, 100), None);
    l.start_time = Tick::from_seconds_f64(0.5);
    p.comp_mut(cid).unwrap().layers.push(l);
    (p, cid)
}

#[test]
fn scene_layer_draws_the_host_frame_at_comp_size_and_layer_time() {
    let (p, cid) = project(false);
    let host = Host::default();
    let img = Renderer::new(&p, &host, RenderOpts { scale: 0.5, ..Default::default() }).comp_frame(cid, Tick::from_seconds_f64(1.0));
    assert_eq!(img.get(50, 25), [0.0, 1.0, 0.0, 1.0]);
    let calls = host.0.lock().unwrap();
    assert_eq!(calls.first(), Some(&(100, 50, Tick::from_seconds_f64(0.5), false)));
}

#[test]
fn use_comp_camera_passes_the_comp_camera() {
    let (p, cid) = project(true);
    let host = Host::default();
    Renderer::new(&p, &host, RenderOpts::default()).comp_frame(cid, Tick::from_seconds_f64(1.0));
    assert!(host.0.lock().unwrap().first().is_some_and(|c| c.3));
}

#[test]
fn without_a_3d_host_the_layer_is_empty() {
    let (p, cid) = project(false);
    let img = crate::render_frame(&p, cid, Tick::from_seconds_f64(1.0), 1.0);
    assert_eq!(img.get(100, 50)[3], 0.0);
}

/// A host answering at a smaller size (a capped failure card) still covers the whole comp.
struct SmallHost;
impl FootageSource for SmallHost {
    fn frame(&self, _: ItemId, _: &Footage, _: Tick) -> Option<Arc<Image>> {
        None
    }
    fn scene3d_frame(&self, _: &SceneRequest) -> Option<Arc<Image>> {
        Some(Arc::new(Image::filled(20, 10, [1.0, 0.0, 0.0, 1.0])))
    }
}

#[test]
fn a_smaller_host_frame_is_stretched_over_the_comp() {
    let (p, cid) = project(false);
    let img = Renderer::new(&p, &SmallHost, RenderOpts::default()).comp_frame(cid, Tick::from_seconds_f64(1.0));
    for (x, y) in [(12, 12), (100, 50), (187, 87)] {
        assert!(img.get(x, y)[0] > 0.99 && img.get(x, y)[3] > 0.99, "({x},{y}) {:?}", img.get(x, y));
    }
}

// ---------------------------------------------------------------- finishing: depth of field, motion blur

use assembly_motion_geom::vec3;
use assembly_motion_keyframe::{Keyframe, Value};
use assembly_motion_project::{Layer, Solid};

/// A host whose scene is one white `w`x`h` card facing the camera at comp point `at` (z = 0
/// plane), moving `speed` comp pixels per second to the right; it answers depth like the helper
/// (camera depth where the card is, 0 elsewhere) and records `(time, subframe, depth asked)`.
struct Card {
    size: [f64; 2],
    at: [f64; 2],
    speed: f64,
    calls: Mutex<Vec<(Tick, bool, bool)>>,
}

impl Card {
    fn new(size: [f64; 2], at: [f64; 2], speed: f64) -> Self {
        Self { size, at, speed, calls: Mutex::default() }
    }
    fn covers(&self, req: &SceneRequest, x: u32, y: u32) -> bool {
        let k = req.width as f64 / req.comp_size.0 as f64;
        let cx = self.at[0] + self.speed * req.time.seconds();
        let (px, py) = ((x as f64 + 0.5) / k, (y as f64 + 0.5) / k);
        (px - cx).abs() < self.size[0] / 2.0 && (py - self.at[1]).abs() < self.size[1] / 2.0
    }
}

impl FootageSource for Card {
    fn frame(&self, _: ItemId, _: &Footage, _: Tick) -> Option<Arc<Image>> {
        None
    }
    fn scene3d_frame(&self, req: &SceneRequest) -> Option<Arc<Image>> {
        self.calls.lock().unwrap().push((req.time, req.subframe, false));
        let mut img = Image::new(req.width, req.height);
        for y in 0..req.height {
            for x in 0..req.width {
                if self.covers(req, x, y) {
                    img.data[(y * req.width + x) as usize] = [1.0; 4];
                }
            }
        }
        Some(Arc::new(img))
    }
    fn scene3d_depth(&self, req: &SceneRequest) -> Option<Arc<Vec<f32>>> {
        self.calls.lock().unwrap().push((req.time, req.subframe, true));
        let cam = req.camera?;
        let z = cam.depth(vec3(self.at[0], self.at[1], 0.0)) as f32;
        let d = (0..req.height).flat_map(|y| (0..req.width).map(move |x| (x, y))).map(|(x, y)| if self.covers(req, x, y) { z } else { 0.0 }).collect();
        Some(Arc::new(d))
    }
}

const ZOOM: f64 = 200.0 * 50.0 / 36.0;

fn set(l: &mut Layer, path: &str, v: Value) {
    l.props.prop_mut(path).unwrap_or_else(|| panic!("no {path}")).value = v;
}

/// A 200x100 comp seen through a camera with depth of field (focus `focus` px, aperture 120 px)
/// holding either a 3D solid card (`scene` false) or a 3D Scene layer using the comp camera.
fn dof_comp(scene: bool, focus: f64) -> (Project, ItemId) {
    let mut p = Project::default();
    p.settings.bit_depth = assembly_motion_project::BitDepth::Bpc32;
    let comp = Comp::new(200, 100, FrameRate::FPS_30, Tick::from_seconds_f64(2.0));
    let cid = p.add_item("Comp", Label::Sandstone, None, ItemKind::Comp(comp.clone().into()));
    let mut cam = build::layer(&mut p, &comp, "Camera", LayerSource::Camera, (200, 100), None);
    set(&mut cam, "cameraOptions/dof", Value::Bool(true));
    set(&mut cam, "cameraOptions/aperture", Value::Scalar(120.0));
    set(&mut cam, "cameraOptions/focusDistance", Value::Scalar(focus));
    let layer = if scene {
        let mut sc = Scene3dLayer::new(serde_json::json!({}));
        sc.use_comp_camera = true;
        build::layer(&mut p, &comp, "Scene", LayerSource::Scene3d(Box::new(sc)), (200, 100), None)
    } else {
        let sid = p.add_item("Solid", Label::Red, None, ItemKind::Solid(Solid { color: [1.0; 3], width: 60, height: 40, pixel_aspect: 1.0 }));
        let mut l = build::layer(&mut p, &comp, "Card", LayerSource::Solid { item: sid }, (60, 40), None);
        l.switches.three_d = true;
        set(&mut l, "transform/position", Value::Vec3([100.0, 50.0, 0.0]));
        l
    };
    p.comp_mut(cid).unwrap().layers.extend([cam, layer]);
    (p, cid)
}

/// Alpha along row 50.
fn row(img: &Image) -> Vec<f32> {
    (0..200).map(|x| img.get(x, 50)[3]).collect()
}

#[test]
fn the_comp_camera_blurs_scene_parts_by_depth_like_3d_layers() {
    let host = Card::new([60.0, 40.0], [100.0, 50.0], 0.0);
    let render = |p: &Project, cid| Renderer::new(p, &host, RenderOpts::default()).comp_frame(cid, Tick::ZERO);
    // Out of focus (the card is `ZOOM` px away, focus at half that): the 3D layer and the 3D
    // Scene layer's card get the same blur from the same camera.
    let (layer, scene) = (render(&dof_comp(false, ZOOM * 0.5).0, dof_comp(false, ZOOM * 0.5).1), {
        let (p, cid) = dof_comp(true, ZOOM * 0.5);
        render(&p, cid)
    });
    let (a, b) = (row(&layer), row(&scene));
    let soft = |r: &[f32]| r.iter().filter(|v| (0.05..0.95).contains(*v)).count();
    assert!(soft(&a) >= 6, "the 3D layer is blurred: {a:?}");
    assert!((soft(&a) as i64 - soft(&b) as i64).abs() <= 2, "same soft width: layer {} scene {}\n{a:?}\n{b:?}", soft(&a), soft(&b));
    let worst = a.iter().zip(&b).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max);
    assert!(worst < 0.12, "scene card blurs like the 3D layer (worst {worst})\n{a:?}\n{b:?}");
    // The blur spreads past the card's edge into the transparent area, as the layer's does.
    assert!(b[68] > 0.02 && b[68] < 0.6, "soft outside the edge: {}", b[68]);
    assert!(host.calls.lock().unwrap().iter().any(|c| c.2), "depth was asked for");
    // In focus: sharp, no halo.
    let (p, cid) = dof_comp(true, ZOOM);
    let sharp = row(&render(&p, cid));
    assert_eq!(soft(&sharp), 0, "in focus: hard edges {sharp:?}");
}

#[test]
fn without_depth_of_field_no_depth_is_asked() {
    let (mut p, cid) = dof_comp(true, ZOOM * 0.5);
    set(&mut p.comp_mut(cid).unwrap().layers[0], "cameraOptions/dof", Value::Bool(false));
    let host = Card::new([60.0, 40.0], [100.0, 50.0], 0.0);
    Renderer::new(&p, &host, RenderOpts::default()).comp_frame(cid, Tick::ZERO);
    assert!(host.calls.lock().unwrap().iter().all(|c| !c.2));
}

/// A comp with a 3D Scene layer (its own camera) whose card moves 300 px/s; motion blur on or off.
fn moving(mb: bool) -> (Project, ItemId) {
    let mut p = Project::default();
    p.settings.bit_depth = assembly_motion_project::BitDepth::Bpc32;
    let mut comp = Comp::new(200, 100, FrameRate::FPS_30, Tick::from_seconds_f64(2.0));
    comp.enable_motion_blur = mb;
    let cid = p.add_item("Comp", Label::Sandstone, None, ItemKind::Comp(comp.clone().into()));
    let mut l = build::layer(&mut p, &comp, "Scene", LayerSource::Scene3d(Box::new(Scene3dLayer::new(serde_json::json!({})))), (200, 100), None);
    l.switches.motion_blur = true;
    p.comp_mut(cid).unwrap().layers.push(l);
    (p, cid)
}

#[test]
fn motion_blur_draws_scene_layers_across_the_shutter() {
    let t = Tick::from_seconds_f64(0.5);
    // At 0.5 s the card is centred (x 100): both edges in the frame.
    let host = Card::new([40.0, 40.0], [-50.0, 50.0], 300.0);
    let (p, cid) = moving(false);
    let still = row(&Renderer::new(&p, &host, RenderOpts::default()).comp_frame(cid, t));
    assert_eq!(host.calls.lock().unwrap().as_slice(), &[(t, false, false)], "one whole frame without motion blur");
    let soft = |r: &[f32]| r.iter().filter(|v| (0.05..0.95).contains(*v)).count();
    assert_eq!(soft(&still), 0);
    host.calls.lock().unwrap().clear();
    let (p, cid) = moving(true);
    let blurred = row(&Renderer::new(&p, &host, RenderOpts::default()).comp_frame(cid, t));
    let calls = host.calls.lock().unwrap().clone();
    // Samples Per Frame instants across a 180-degree shutter (5 px of travel at 300 px/s), each
    // drawn as it is (between scene frames).
    let comp = p.comp(cid).unwrap();
    assert_eq!(calls.len(), comp.motion_blur_samples as usize, "{calls:?}");
    assert!(calls.iter().all(|c| c.1 && !c.2), "{calls:?}");
    let span = calls.iter().map(|c| c.0.seconds()).fold(f64::MIN, f64::max) - calls.iter().map(|c| c.0.seconds()).fold(f64::MAX, f64::min);
    assert!(span > 0.6 / 60.0 && span <= 1.0 / 60.0 + 1e-9, "the samples span the open shutter: {span}");
    // The card's leading and trailing edges are smeared over its travel (about 5 px each).
    let n = soft(&blurred);
    assert!((6..=14).contains(&n), "smeared edges: {n} soft px {blurred:?}");
}

#[test]
fn moving_comp_camera_blurs_a_still_scene_too() {
    // The scene holds still but the comp camera trucks: each shutter instant is asked with that
    // instant's camera, so the 3D part smears like the 3D layers around it.
    let (mut p, cid) = moving(true);
    let comp = p.comp(cid).unwrap().clone();
    let mut cam = build::layer(&mut p, &comp, "Camera", LayerSource::Camera, (200, 100), None);
    let pos = cam.props.prop_mut("transform/position").unwrap();
    let z = -ZOOM;
    pos.keys = vec![Keyframe::new(Tick::ZERO, Value::Vec3([100.0, 50.0, z])), Keyframe::new(Tick::from_seconds_f64(1.0), Value::Vec3([400.0, 50.0, z]))];
    let poi = cam.props.prop_mut("transform/poi").unwrap();
    poi.keys = vec![Keyframe::new(Tick::ZERO, Value::Vec3([100.0, 50.0, 0.0])), Keyframe::new(Tick::from_seconds_f64(1.0), Value::Vec3([400.0, 50.0, 0.0]))];
    let c = p.comp_mut(cid).unwrap();
    c.layers.insert(0, cam);
    if let LayerSource::Scene3d(s) = &mut c.layers[1].source {
        s.use_comp_camera = true;
    }
    #[derive(Default)]
    struct Cams(Mutex<Vec<f64>>);
    impl FootageSource for Cams {
        fn frame(&self, _: ItemId, _: &Footage, _: Tick) -> Option<Arc<Image>> {
            None
        }
        fn scene3d_frame(&self, req: &SceneRequest) -> Option<Arc<Image>> {
            self.0.lock().unwrap().push(req.camera.map_or(f64::NAN, |c| c.eye.x));
            Some(Arc::new(Image::new(req.width, req.height)))
        }
    }
    let host = Cams::default();
    Renderer::new(&p, &host, RenderOpts::default()).comp_frame(cid, Tick::from_seconds_f64(0.5));
    let xs = host.0.lock().unwrap().clone();
    let spread = xs.iter().cloned().fold(f64::MIN, f64::max) - xs.iter().cloned().fold(f64::MAX, f64::min);
    assert!(xs.len() > 1 && spread > 2.0, "each instant has its own camera: {xs:?}");
}
