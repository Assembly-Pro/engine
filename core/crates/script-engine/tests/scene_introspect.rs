//! Scene outline + overrides on the spike scene (Avocado) and a small multi-object scene.
//! Needs a GPU (Metal on macOS), like the spike itself.

use std::path::PathBuf;
use std::time::Duration;

use appa_script_engine::{Engine, EngineConfig, ObjectKind, Overrides, SceneObject, SceneOutline};

const W: u32 = 192;
const H: u32 = 108;

fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn engine(script: &str) -> Engine {
    let dir = crate_dir();
    let mut eng = Engine::new(EngineConfig {
        width: W,
        height: H,
        fps: 30,
        duration_frames: 1000,
        seed: 1234,
        assets_dir: dir.join("vendor/assets"),
        vendor_dir: dir.join("vendor"),
        frame_limit: Duration::from_secs(10),
        setup_limit: Duration::from_secs(30),
    })
    .unwrap();
    eng.load(&dir.join("scripts").join(script), "{}").unwrap();
    eng
}

fn named<'a>(o: &'a SceneOutline, name: &str) -> &'a SceneObject {
    o.objects.iter().find(|x| x.name == name).unwrap_or_else(|| panic!("no {name} in outline"))
}

fn of_type<'a>(o: &'a SceneOutline, t: &str) -> &'a SceneObject {
    o.objects.iter().find(|x| x.three_type == t).unwrap_or_else(|| panic!("no {t} in outline"))
}

fn set(eng: &mut Engine, json: &str) {
    eng.set_overrides(Overrides::from_json(json).unwrap()).unwrap();
}

fn frame(eng: &mut Engine, n: u32) -> Vec<u8> {
    eng.render(n).unwrap().rgba
}

/// Bytes of the left or right half of each row.
fn half(rgba: &[u8], right: bool) -> Vec<u8> {
    let row = (W * 4) as usize;
    let (a, b) = if right { (row / 2, row) } else { (0, row / 2) };
    rgba.chunks(row).flat_map(|r| r[a..b].to_vec()).collect()
}

fn assert_tree_consistent(o: &SceneOutline) {
    for obj in &o.objects {
        for c in &obj.children {
            let child = o.objects.iter().find(|x| &x.id == c).expect("child listed");
            assert_eq!(child.parent.as_deref(), Some(obj.id.as_str()));
        }
    }
    let ids: std::collections::HashSet<_> = o.objects.iter().map(|x| &x.id).collect();
    assert_eq!(ids.len(), o.objects.len(), "ids are unique");
}

#[test]
fn avocado_outline_matches_the_scene() {
    let mut eng = engine("scene3d.js");
    let o = eng.scene_outline(0).unwrap();
    assert_tree_consistent(&o);
    assert_eq!(o.objects[0].kind, ObjectKind::Scene);

    let mesh = o.objects.iter().find(|x| x.kind == ObjectKind::Mesh).expect("a mesh");
    assert_eq!(mesh.materials.len(), 1);
    assert!(mesh.materials[0].has_map, "avocado is textured");

    let hemi = of_type(&o, "HemisphereLight").light.as_ref().unwrap();
    assert_eq!((hemi.color.as_str(), hemi.ground_color.as_deref()), ("#ffffff", Some("#445566")));
    assert!((hemi.intensity - 1.2).abs() < 1e-9);
    let sun = of_type(&o, "DirectionalLight").light.as_ref().unwrap();
    assert!((sun.intensity - 2.5).abs() < 1e-9);
    assert!(sun.target.is_some());

    // The camera is not in the scene graph; it is appended and named as the shot camera.
    let cam = o.objects.last().unwrap();
    assert_eq!((cam.kind, &cam.id, cam.parent.as_deref()), (ObjectKind::Camera, &o.shot_camera, None));
    let ci = cam.camera.as_ref().unwrap();
    assert_eq!((ci.projection.as_str(), ci.fov), ("perspective", Some(35.0)));

    // The orbiting camera moves with the frame.
    let later = eng.scene_outline(30).unwrap();
    assert_ne!(later.objects.last().unwrap().position, cam.position);
    // Same ids in a fresh engine (ids are scene paths). One live engine per
    // thread: deno_core runtimes on the same thread must not overlap.
    drop(eng);
    assert_eq!(engine("scene3d.js").scene_outline(0).unwrap(), o);
}

#[test]
fn avocado_overrides_change_the_frame_and_clear_cleanly() {
    let mut eng = engine("scene3d.js");
    let o = eng.scene_outline(0).unwrap();
    let mesh = &o.objects.iter().find(|x| x.kind == ObjectKind::Mesh).unwrap().id;
    let base = frame(&mut eng, 0);
    assert!(base.chunks(4).any(|p| p[3] > 0));

    set(&mut eng, &format!(r#"{{"overrides":[{{"id":"{mesh}","property":"visible","value":false}}]}}"#));
    assert!(frame(&mut eng, 0).chunks(4).all(|p| p[3] == 0), "hidden mesh leaves a clear frame");

    set(&mut eng, &format!(r##"{{"overrides":[{{"id":"{mesh}","property":"material.color","value":"#ff0000"}}]}}"##));
    let red = frame(&mut eng, 0);
    assert_ne!(red, base);
    // Red tint: no green/blue left in the textured surface's (multiplied) color.
    let opaque: Vec<_> = red.chunks(4).filter(|p| p[3] == 255).collect();
    assert!(opaque.iter().all(|p| p[1] <= p[0] && p[2] <= p[0]));

    let cam = &o.shot_camera;
    set(&mut eng, &format!(r#"{{"overrides":[{{"id":"{cam}","property":"camera.fov","value":20}}]}}"#));
    let zoomed = frame(&mut eng, 0);
    let count = |f: &[u8]| f.chunks(4).filter(|p| p[3] > 0).count();
    assert!(count(&zoomed) > count(&base), "narrower fov makes the avocado bigger");

    // Clearing overrides gives back the exact original frame: nothing stuck in the scene.
    set(&mut eng, r#"{"overrides":[]}"#);
    assert_eq!(frame(&mut eng, 0), base);
    // The outline reports the script's values, not the overridden ones.
    assert_eq!(eng.scene_outline(0).unwrap(), o);
}

#[test]
fn multi_scene_outline_matches() {
    let mut eng = engine("multi3d.js");
    let o = eng.scene_outline(0).unwrap();
    assert_tree_consistent(&o);
    let (rig, cbox, ball) = (named(&o, "Rig"), named(&o, "Box"), named(&o, "Ball"));
    assert_eq!(rig.kind, ObjectKind::Group);
    assert_eq!(rig.children, vec![cbox.id.clone(), ball.id.clone()]);
    assert_eq!((cbox.kind, cbox.position), (ObjectKind::Mesh, [-1.5, 0.0, 0.0]));
    let m = &cbox.materials[0];
    assert_eq!((m.color.as_deref(), m.roughness, m.metalness, m.opacity, m.has_map), (Some("#3366ff"), Some(0.5), Some(0.1), 1.0, false));
    assert_eq!(ball.materials, cbox.materials);

    let key = named(&o, "Key").light.as_ref().unwrap();
    assert_eq!((key.color.as_str(), key.intensity, key.distance, key.decay), ("#ffeedd", 40.0, Some(20.0), Some(2.0)));
    let rim = named(&o, "Rim").light.as_ref().unwrap();
    assert_eq!((rim.angle, rim.penumbra), (Some(std::f64::consts::PI / 6.0), Some(0.3)));
    assert_eq!(named(&o, "Fill").kind, ObjectKind::Light);

    let cam = named(&o, "ShotCam");
    assert_eq!(o.shot_camera, cam.id);
    let ci = cam.camera.as_ref().unwrap();
    assert_eq!((ci.fov, ci.near, ci.far, ci.world_position), (Some(40.0), 0.1, 100.0, [0.0, 0.0, 7.0]));
    assert!((ci.direction[2] + 1.0).abs() < 1e-9, "looks down -z");
    assert_eq!(o.objects.iter().filter(|x| x.kind == ObjectKind::Camera).count(), 1, "not listed twice");
}

#[test]
fn multi_scene_override_stays_on_its_object() {
    let mut eng = engine("multi3d.js");
    let o = eng.scene_outline(0).unwrap();
    let (cbox, ball) = (named(&o, "Box").id.clone(), named(&o, "Ball").id.clone());
    let base = frame(&mut eng, 0);

    // Box and Ball share one material: recoloring Box must leave Ball's pixels alone.
    set(&mut eng, &format!(r##"{{"overrides":[{{"id":"{cbox}","property":"material.color","value":"#ff2200"}}]}}"##));
    let f = frame(&mut eng, 0);
    assert_ne!(half(&f, false), half(&base, false));
    assert_eq!(half(&f, true), half(&base, true));

    // Moving / hiding / light changes all show up.
    for json in [
        format!(r#"{{"id":"{ball}","property":"position","value":[1.5,1,0]}}"#),
        format!(r#"{{"id":"{ball}","property":"visible","value":false}}"#),
        format!(r#"{{"id":"{}","property":"light.intensity","value":5}}"#, named(&o, "Key").id),
        format!(r#"{{"id":"{}","property":"camera.target","value":[2,0,0]}}"#, o.shot_camera),
    ] {
        set(&mut eng, &format!(r#"{{"overrides":[{json}]}}"#));
        assert_ne!(frame(&mut eng, 0), base, "{json}");
    }

    // Unknown ids fail the frame with a clear error; the engine keeps working.
    set(&mut eng, r#"{"overrides":[{"id":"nope","property":"visible","value":false}]}"#);
    let Err(err) = eng.render(0) else { panic!("unknown id rendered") };
    assert!(err.contains("override target not found: nope"), "{err}");
    set(&mut eng, r#"{"overrides":[]}"#);
    assert_eq!(frame(&mut eng, 0), base);
}

#[test]
fn keyframed_overrides_are_deterministic() {
    let mut eng = engine("multi3d.js");
    let o = eng.scene_outline(0).unwrap();
    let (ball, cam) = (named(&o, "Ball").id.clone(), o.shot_camera.clone());
    let json = format!(
        r##"{{"overrides":[
              {{"id":"{ball}","property":"position","keys":[[0,[1.5,-1,0]],[30,[1.5,1,0]]],"ease":"ease_in_out"}},
              {{"id":"{ball}","property":"material.color","keys":[[0,"#ff0000"],[30,"#00ff00"]]}},
              {{"id":"{cam}","property":"camera.fov","keys":[[0,40],[30,25]]}}]}}"##
    );
    set(&mut eng, &json);
    let f15 = frame(&mut eng, 15);
    let (f0, f30) = (frame(&mut eng, 0), frame(&mut eng, 30));
    assert_ne!(f15, f0);
    assert_ne!(f15, f30);
    // Out of order, repeated, and in a fresh engine: same bytes.
    assert_eq!(frame(&mut eng, 15), f15);
    assert_eq!(frame(&mut eng, 15), f15);
    // Past the last key the last value holds.
    assert_eq!(frame(&mut eng, 90), f30);
    // A fresh engine (same seed, so same ids) renders the same bytes.
    drop(eng);
    let mut fresh = engine("multi3d.js");
    set(&mut fresh, &json);
    assert_eq!(frame(&mut fresh, 15), f15);
}

// Regression: scenes drawn through RenderPipeline + TSL pass() (kb.js in the keyboard short) had
// no outline ("did not call renderer.render") because capture mode skipped the post quad, so the
// pass never rendered the scene.
#[test]
fn post_processed_scene_outline_matches_the_plain_one() {
    let post = engine("post3d.js").scene_outline(0).unwrap();
    assert_eq!(post, engine("multi3d.js").scene_outline(0).unwrap());
    assert_eq!(post.shot_camera, named(&post, "ShotCam").id);
}

#[test]
fn post_processed_scene_overrides_change_the_frame() {
    let mut eng = engine("post3d.js");
    let o = eng.scene_outline(0).unwrap();
    let base = frame(&mut eng, 0);
    assert!(base.chunks(4).any(|p| p[3] > 0), "the post scene draws something");
    for json in [
        format!(r##"{{"id":"{}","property":"material.color","value":"#ff2200"}}"##, named(&o, "Box").id),
        format!(r#"{{"id":"{}","property":"position","value":[1.5,1,0]}}"#, named(&o, "Ball").id),
        format!(r#"{{"id":"{}","property":"visible","value":false}}"#, named(&o, "Ball").id),
        format!(r#"{{"id":"{}","property":"light.intensity","value":5}}"#, named(&o, "Key").id),
        format!(r#"{{"id":"{}","property":"camera.target","value":[2,0,0]}}"#, o.shot_camera),
    ] {
        set(&mut eng, &format!(r#"{{"overrides":[{json}]}}"#));
        assert_ne!(frame(&mut eng, 0), base, "{json}");
    }
    set(&mut eng, r#"{"overrides":[]}"#);
    assert_eq!(frame(&mut eng, 0), base);
    // The outline still shows the script's values, and a frame after it is unchanged.
    assert_eq!(eng.scene_outline(0).unwrap(), o);
    assert_eq!(frame(&mut eng, 0), base);
}

/// "Use composition camera" on a code scene: overrides on a camera outside the scene (id `camera`)
/// must reach the shot camera, not the light's shadow camera three draws the scene through.
#[test]
fn shot_camera_overrides_skip_shadow_passes() {
    let mut eng = engine("shadow3d.js");
    let base = frame(&mut eng, 0);
    assert_eq!(eng.scene_outline(0).unwrap().shot_camera, "camera");
    set(&mut eng, r#"{"overrides":[{"id":"camera","property":"camera.fov","value":20}]}"#);
    let zoomed = eng.render(0).expect("a shadow pass must not take the camera overrides");
    assert_ne!(zoomed.rgba, base);
    assert_eq!(eng.scene_outline(0).unwrap().shot_camera, "camera");
    set(&mut eng, r#"{"overrides":[]}"#);
    assert_eq!(frame(&mut eng, 0), base);
}

/// Labels on code scenes follow "Use composition camera": the outline's view matrices are the
/// camera as drawn (camera overrides applied), while the objects keep the script's values.
#[test]
fn code_scene_outline_view_is_the_drawn_camera() {
    let mut eng = engine("shadow3d.js");
    let plain = eng.scene_outline(0).unwrap();
    set(&mut eng, r#"{"overrides":[{"id":"camera","property":"position","value":[4,1,4]},{"id":"camera","property":"camera.fov","value":25}]}"#);
    let moved = eng.scene_outline(0).unwrap();
    assert_ne!(moved.view, plain.view, "view follows the overridden camera");
    assert_eq!(moved.objects, plain.objects, "objects keep the script's values");
    let v = moved.view.expect("view matrices");
    // Inverse view translation: the camera sits at the overridden position.
    let m = &v.view;
    let eye = [-(m[0] * m[12] + m[1] * m[13] + m[2] * m[14]), -(m[4] * m[12] + m[5] * m[13] + m[6] * m[14]), -(m[8] * m[12] + m[9] * m[13] + m[10] * m[14])];
    for (a, b) in eye.iter().zip([4.0, 1.0, 4.0]) {
        assert!((a - b).abs() < 1e-4, "eye {eye:?}");
    }
    set(&mut eng, r#"{"overrides":[]}"#);
    assert_eq!(eng.scene_outline(0).unwrap(), plain);
}
