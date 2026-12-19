//! "Use composition camera" (lane: camera): which camera a 3D Scene layer is drawn through, and
//! how comp space maps onto the Three.js scene so industry-standard 3D layers and the scene
//! line up.
//!
//! Conventions (the contract hosts and the attach lane rely on):
//! - Comp space: x right, y down, z into the screen, pixels; the default comp camera looks at the
//!   comp centre on the z = 0 plane.
//! - Scene space (Three.js): x right, y up, z towards the viewer, scene units.
//! - The scene origin sits at the comp centre on the z = 0 plane, and one scene unit is
//!   [`PIXELS_PER_UNIT`] comp pixels: `scene = ((x − w/2)/k, −(y − h/2)/k, −z/k)`. Fixed (like
//!   Cinema 4D's 1 unit = 1 px in the reference motion graphics app), so resizing the comp does not rescale the scene,
//!   exactly as it does not rescale 3D layers.
//! - The Three.js camera gets the comp camera's eye, orientation (roll included) and a vertical
//!   field of view `2·atan(h/2 / zoom)`; with the frame's aspect `w/h` (square pixels) this is
//!   the comp camera's projection exactly.

use assembly_motion_geom::{Vec3, vec3};
use assembly_motion_project::scene3d::Scene3dLayer;

use crate::EvalCtx;
use crate::three_d::camera::{CameraState, active_camera};

/// Comp pixels per scene unit. With the default 50 mm comp camera a 1080-pixel-high comp shows
/// about 5.4 units at the origin, the framing of a typical Three.js scene (camera ~5 units away).
pub const PIXELS_PER_UNIT: f64 = 200.0;

/// The comp's active camera when the layer uses it, else `None` (the scene's own shot camera).
pub fn comp_camera(ctx: &EvalCtx, scene: &Scene3dLayer) -> Option<CameraState> {
    scene.use_comp_camera.then(|| active_camera(ctx))
}

/// A comp-space point (pixels) in scene units.
pub fn comp_to_scene(p: Vec3, comp_w: f64, comp_h: f64) -> [f64; 3] {
    let k = PIXELS_PER_UNIT;
    [(p.x - comp_w * 0.5) / k, -(p.y - comp_h * 0.5) / k, -p.z / k]
}

/// A scene point (units) in comp space (pixels): where a 3D-style layer must sit to touch it.
pub fn scene_to_comp(p: [f64; 3], comp_w: f64, comp_h: f64) -> Vec3 {
    let k = PIXELS_PER_UNIT;
    vec3(p[0] * k + comp_w * 0.5, -p[1] * k + comp_h * 0.5, -p[2] * k)
}

/// A Three.js perspective camera pose in scene space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SceneCamera {
    /// World position (scene units).
    pub position: [f64; 3],
    /// Euler angles, radians, Three.js order `XYZ`.
    pub rotation: [f64; 3],
    /// Vertical field of view, degrees (`PerspectiveCamera.fov`).
    pub fov: f64,
}

/// The comp camera as a Three.js camera for a comp `comp_w` × `comp_h`. `None` for orthographic
/// cameras (only the viewer's 3D views; never a comp's active camera) or a degenerate zoom.
pub fn scene_camera(cam: &CameraState, comp_w: f64, comp_h: f64) -> Option<SceneCamera> {
    if cam.ortho || !cam.zoom.is_finite() || cam.zoom <= 0.0 {
        return None;
    }
    // Three.js camera axes in scene space: x = right, y = up (−down), z = back (−forward), each
    // mapped by the comp→scene flip diag(1, −1, −1).
    let (r, d, f) = (cam.right(), cam.down(), cam.forward());
    let x = [r.x, -r.y, -r.z];
    let y = [-d.x, d.y, d.z];
    let z = [-f.x, f.y, f.z];
    // Rotation matrix columns x, y, z → Euler XYZ (Three.js `Euler.setFromRotationMatrix`).
    let (m11, m12, m13) = (x[0], y[0], z[0]);
    let (m22, m23) = (y[1], z[1]);
    let (m32, m33) = (y[2], z[2]);
    let ry = m13.clamp(-1.0, 1.0).asin();
    let (rx, rz) = if m13.abs() < 0.999_999_9 { ((-m23).atan2(m33), (-m12).atan2(m11)) } else { (m32.atan2(m22), 0.0) };
    let fov = 2.0 * (comp_h * 0.5 / cam.zoom).atan().to_degrees();
    let out = SceneCamera { position: comp_to_scene(cam.eye, comp_w, comp_h), rotation: [rx, ry, rz], fov };
    let finite = out.position.iter().chain(&out.rotation).all(|v| v.is_finite()) && fov.is_finite();
    finite.then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::three_d::camera::{basis_view, default_camera};
    use assembly_motion_geom::{Mat4, vec3};

    /// Three.js's own projection of a scene point through a `SceneCamera` (rotation matrix from
    /// Euler XYZ = Rx·Ry·Rz, camera looks down −z, NDC → pixels with y up).
    fn three_project(c: &SceneCamera, p: [f64; 3], w: f64, h: f64) -> Option<[f64; 2]> {
        let [a, b, g] = c.rotation;
        let r = Mat4::rotate_x(a.to_degrees()) * Mat4::rotate_y(b.to_degrees()) * Mat4::rotate_z(g.to_degrees());
        let rel = vec3(p[0] - c.position[0], p[1] - c.position[1], p[2] - c.position[2]);
        let l = r.transpose().apply_vec(rel);
        if l.z >= 0.0 {
            return None;
        }
        let t = (c.fov.to_radians() * 0.5).tan();
        let (nx, ny) = (l.x / -l.z / (t * w / h), l.y / -l.z / t);
        Some([(nx + 1.0) * 0.5 * w, (1.0 - ny) * 0.5 * h])
    }

    fn cameras(w: f64, h: f64) -> Vec<CameraState> {
        let mut v = vec![default_camera(w, h)];
        for (eye, poi, roll) in [
            (vec3(300.0, -200.0, -1500.0), vec3(w / 2.0, h / 2.0, 0.0), 0.0),
            (vec3(-900.0, 800.0, 400.0), vec3(200.0, 300.0, 100.0), 25.0),
            (vec3(w / 2.0, -2000.0, 10.0), vec3(w / 2.0, h / 2.0, 0.0), -60.0),
        ] {
            let view = Mat4::rotate_z(-roll) * basis_view(eye, poi - eye, vec3(0.0, 1.0, 0.0));
            v.push(CameraState { view, eye, zoom: 1800.0, ortho: false, dof: None });
        }
        v
    }

    #[test]
    fn a_point_lands_on_the_same_pixel_through_both_cameras() {
        let (w, h) = (1920.0, 1080.0);
        let pts = [vec3(960.0, 540.0, 0.0), vec3(100.0, 900.0, 250.0), vec3(1500.0, 200.0, -300.0), vec3(700.0, 600.0, 800.0)];
        for cam in cameras(w, h) {
            let sc = scene_camera(&cam, w, h).expect("perspective camera");
            for p in pts {
                let ae = cam.project(w, h, p);
                let three = three_project(&sc, comp_to_scene(p, w, h), w, h);
                match (ae, three) {
                    (Some(a), Some(t)) => assert!((a.x - t[0]).abs() < 1e-6 && (a.y - t[1]).abs() < 1e-6, "{cam:?} {p:?}: {a:?} vs {t:?}"),
                    (None, None) => {}
                    other => panic!("visibility differs for {p:?}: {other:?}"),
                }
            }
        }
    }

    #[test]
    fn default_camera_maps_to_the_scene_axis() {
        let sc = scene_camera(&default_camera(1920.0, 1080.0), 1920.0, 1080.0).expect("camera");
        let d = crate::three_d::camera::default_camera(1920.0, 1080.0).zoom / PIXELS_PER_UNIT;
        assert!(sc.position[0].abs() < 1e-9 && sc.position[1].abs() < 1e-9 && (sc.position[2] - d).abs() < 1e-9);
        assert!(sc.rotation.iter().all(|a| a.abs() < 1e-9), "{sc:?}");
        assert!((sc.fov - 2.0 * (540.0f64 / (1920.0 * 50.0 / 36.0)).atan().to_degrees()).abs() < 1e-9);
    }

    #[test]
    fn scene_and_comp_points_round_trip() {
        let p = vec3(12.5, -40.0, 333.0);
        let q = scene_to_comp(comp_to_scene(p, 640.0, 360.0), 640.0, 360.0);
        assert!((p - q).length() < 1e-9);
        assert_eq!(comp_to_scene(vec3(320.0, 180.0, 0.0), 640.0, 360.0), [0.0, 0.0, 0.0]);
    }

    #[test]
    fn hostile_cameras_are_refused() {
        let mut c = default_camera(100.0, 100.0);
        c.ortho = true;
        assert!(scene_camera(&c, 100.0, 100.0).is_none());
        for z in [0.0, -5.0, f64::NAN, f64::INFINITY] {
            c = default_camera(100.0, 100.0);
            c.zoom = z;
            assert!(scene_camera(&c, 100.0, 100.0).is_none(), "zoom {z}");
        }
        c = default_camera(100.0, 100.0);
        c.eye = vec3(f64::NAN, 0.0, 0.0);
        assert!(scene_camera(&c, 100.0, 100.0).is_none());
    }

    /// A host that records the camera of every scene request.
    #[derive(Default)]
    struct Host(std::sync::Mutex<Vec<Option<CameraState>>>);

    impl crate::FootageSource for Host {
        fn frame(
            &self,
            _: assembly_motion_project::ItemId,
            _: &assembly_motion_project::Footage,
            _: assembly_motion_time::Tick,
        ) -> Option<std::sync::Arc<crate::Image>> {
            None
        }
        fn scene3d_frame(&self, req: &super::super::SceneRequest) -> Option<std::sync::Arc<crate::Image>> {
            self.0.lock().unwrap().push(req.camera);
            None
        }
    }

    #[test]
    fn the_comp_cameras_keyframes_and_zoom_drive_the_scene_at_comp_time() {
        use assembly_motion_color::Label;
        use assembly_motion_keyframe::{Keyframe, Value};
        use assembly_motion_project::{Comp, ItemKind, LayerSource, Project, build};
        use assembly_motion_time::{FrameRate, Tick};
        let (w, h) = (200.0, 100.0);
        let mut p = Project::default();
        let comp = Comp::new(200, 100, FrameRate::FPS_30, Tick::from_seconds_f64(2.0));
        let cid = p.add_item("Comp", Label::Sandstone, None, ItemKind::Comp(comp.clone().into()));
        let mut cam = build::layer(&mut p, &comp, "Camera", LayerSource::Camera, (200, 100), None);
        let pos = cam.props.prop_mut("transform/position").unwrap();
        pos.keys =
            vec![Keyframe::new(Tick::ZERO, Value::Vec3([100.0, 50.0, -300.0])), Keyframe::new(Tick::from_seconds_f64(1.0), Value::Vec3([300.0, 50.0, -300.0]))];
        cam.props.prop_mut("transform/poi").unwrap().value = Value::Vec3([100.0, 50.0, 0.0]);
        cam.props.prop_mut("cameraOptions/zoom").unwrap().value = Value::Scalar(400.0);
        let mut sc = Scene3dLayer::new(serde_json::json!({}));
        sc.use_comp_camera = true;
        // The layer starts at 0.5 s: the camera still follows comp time.
        let mut l = build::layer(&mut p, &comp, "Scene", LayerSource::Scene3d(Box::new(sc)), (200, 100), None);
        l.start_time = Tick::from_seconds_f64(0.5);
        let c = p.comp_mut(cid).unwrap();
        c.layers.push(cam);
        c.layers.push(l);
        let host = Host::default();
        let r = crate::Renderer::new(&p, &host, crate::RenderOpts::default());
        r.comp_frame(cid, Tick::ZERO);
        r.comp_frame(cid, Tick::from_seconds_f64(1.0));
        let calls = host.0.lock().unwrap();
        let eyes: Vec<f64> = calls.iter().map(|c| c.expect("comp camera").eye.x).collect();
        assert_eq!(eyes, [100.0, 300.0]);
        let sc = scene_camera(&calls[1].unwrap(), w, h).unwrap();
        assert!((sc.fov - 2.0 * (50.0f64 / 400.0).atan().to_degrees()).abs() < 1e-9);
        assert!((sc.position[0] - 1.0).abs() < 1e-9 && (sc.position[2] - 1.5).abs() < 1e-9, "{sc:?}");
    }
}
