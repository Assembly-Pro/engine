//! The host side of the motion engine's 3D Scene layer bridge (lane: render-bridge): The motion engine's
//! compositor asks [`crate::podcast_composition::Footage`] (its `FootageSource`) for a scene
//! frame; those calls land here. Render with the same scene helper path
//! timeline 3D clips use (`assembly_render::scene3d`).

use std::sync::Arc;

use assembly_motion_engine as ec;
use assembly_render::scene3d;
use assembly_time::Tick;
use ec::render::scene3d::SceneRequest;
use serde::Deserialize;

/// The layer's scene at layer time `req.time`, loaded at the comp's size and drawn at
/// `req.width`x`req.height` (draft while scrubbing, full for export: the same path), premultiplied,
/// transparent where the scene draws nothing. Frames are cached and helpers shared per layer in
/// `assembly_render::scene3d`; a failed frame is the "3D layer failed at frame N" card (also
/// what a scene from the removed 3D editor shows). The comp camera (`req.camera`) reaches the
/// helper as the shot camera's overrides ([`request_scene`]). A motion-blurred layer
/// (`req.subframe`) is drawn at `req.time` exactly, between scene frames.
pub(crate) fn scene_frame(req: &SceneRequest) -> Option<Arc<ec::raster::Image>> {
    let (scene, _) = request_scene(req)?;
    let key = scene3d::layer_key(req.comp.0, req.layer.0);
    let f = scene3d::layer_frame_at(key, &scene, Tick(req.time.0), req.subframe, (req.width, req.height));
    Some(Arc::new(ec::raster::Image::from_rgba8(f.width, f.height, &f.to_rgba8())))
}

/// The camera depth of [`scene_frame`]'s picture for the comp camera's depth of field: comp pixels
/// in front of the comp camera (the helper's scene units x `PIXELS_PER_UNIT`), 0 where the scene
/// drew nothing. Only with "Use composition camera" (the scene's own camera has no comp depth).
pub(crate) fn scene_depth(req: &SceneRequest) -> Option<Arc<Vec<f32>>> {
    req.camera?;
    let (scene, _) = request_scene(req)?;
    let key = scene3d::layer_key(req.comp.0, req.layer.0);
    let k = ec::render::scene3d::camera::PIXELS_PER_UNIT as f32;
    match scene3d::layer_depth(key, &scene, Tick(req.time.0), req.subframe, (req.width, req.height)) {
        Ok(d) => Some(Arc::new(d.iter().map(|z| z * k).collect())),
        Err(e) => {
            log::warn!("3D Scene layer {}: no depth for depth of field: {e}", req.layer.0);
            None
        }
    }
}

/// The layer's scene as the helper draws it for `req`, and the scene frame of `req.time`: comp-sized
/// and, with "Use composition camera", the shot camera moved onto the comp camera.
pub(crate) fn request_scene(req: &SceneRequest) -> Option<(assembly_project::Scene3d, u32)> {
    let mut scene = match assembly_project::Scene3d::deserialize(&*req.scene.scene) {
        Ok(s) => s,
        Err(e) => {
            log::warn!("3D Scene layer {}: unreadable scene: {e}", req.layer.0);
            return None;
        }
    };
    (scene.width, scene.height) = scene3d::fit_size(req.comp_size);
    let n = scene.rate.sane().frame_at(Tick(req.time.0)).clamp(0, i64::from(scene.duration_frames.saturating_sub(1))) as u32;
    if req.camera.is_some()
        && let Some(o) = shot_camera(&scene, n, req).and_then(|shot| comp_camera_overrides(&scene.overrides, &shot, req))
    {
        scene.overrides = o;
    }
    Some((scene, n))
}

/// The id of the camera `scene` draws through (the helper outline's `shot_camera`), cached per
/// layer and scene so each frame doesn't ask the helper again.
// ponytail: one shot camera per scene; a script switching cameras mid-shot keeps the first one.
fn shot_camera(scene: &assembly_project::Scene3d, n: u32, req: &SceneRequest) -> Option<String> {
    use std::collections::HashMap;
    use std::hash::{DefaultHasher, Hash, Hasher};
    use std::sync::{LazyLock, Mutex, PoisonError};
    static SHOTS: LazyLock<Mutex<HashMap<(u64, u64), String>>> = LazyLock::new(Mutex::default);
    let key = scene3d::layer_key(req.comp.0, req.layer.0);
    let mut h = DefaultHasher::new();
    serde_json::to_string(scene).unwrap_or_default().hash(&mut h);
    let ck = (key.0, h.finish());
    if let Some(shot) = SHOTS.lock().unwrap_or_else(PoisonError::into_inner).get(&ck) {
        return Some(shot.clone());
    }
    let shot = scene3d::with_helper(key, scene, n, |h| Ok(h.outline(n)?.shot_camera)).ok()?;
    let mut shots = SHOTS.lock().unwrap_or_else(PoisonError::into_inner);
    if shots.len() > 1024 {
        shots.clear();
    }
    shots.insert(ck, shot.clone());
    Some(shot)
}

/// "Use composition camera" (lane: camera): `scene`'s overrides with the shot camera `shot` (the
/// outline's `shot_camera` id) moved onto the comp camera `req.camera`. The scene's own position,
/// rotation, field of view and aim overrides on that camera are replaced; everything else is kept.
/// `None` = draw through the scene's own camera (no comp camera, or one Three.js can't take).
/// Coordinate conventions: `assembly_motion_render::scene3d::camera`. Render the frame at the comp's
/// aspect (`req.width` x `req.height`) so the script's `camera.aspect` matches.
// ponytail: position/rotation overrides are local, so this assumes the shot camera is a child of
// the scene root (true for the usual scripts); a camera inside a moved
// group would need the parent's world matrix from the outline. `camera.zoom` != 1 set by a script
// is not undone either.
pub(crate) fn comp_camera_overrides(scene: &assembly_scene::Overrides, shot: &str, req: &SceneRequest) -> Option<assembly_scene::Overrides> {
    use assembly_scene::{Ease, Override, Property, Value};
    use ec::render::scene3d::camera::scene_camera;
    let (w, h) = (f64::from(req.comp_size.0), f64::from(req.comp_size.1));
    let cam = scene_camera(req.camera.as_ref()?, w, h)?;
    let mine = [Property::Position, Property::Rotation, Property::CameraFov, Property::CameraTarget];
    let mut out = scene.clone();
    out.overrides.retain(|o| o.id != shot || !mine.contains(&o.property));
    for (property, value) in [
        (Property::Position, Value::Vec3(cam.position)),
        (Property::Rotation, Value::Vec3(cam.rotation)),
        (Property::CameraFov, Value::Number(cam.fov.clamp(1e-3, 179.0))),
    ] {
        out.overrides.push(Override { id: shot.to_string(), property, value: Some(value), keys: None, ease: Ease::Linear });
    }
    Some(out)
}

#[cfg(all(test, unix))]
mod tests {
    use std::path::{Path, PathBuf};

    use assembly_project::{Scene3d, SceneSource};
    use ec::project::{Comp, ItemId, ItemKind, LayerSource, Project, Solid, build, scene3d::Scene3dLayer};
    use ec::render::{FootageSource, RenderOpts, Renderer};
    use ec::time::{FrameRate, Tick as EcTick};

    use super::*;

    /// A fake `appa-scene-helper`: logs each frame request's size, fails to load `fail.js`, and
    /// draws the top half opaque red, the bottom half transparent, at whatever size is asked.
    const FAKE: &str = r#"#!/usr/bin/perl
use strict; $| = 1;
my $out = $ARGV[0];
(my $dir = $0) =~ s{/[^/]*$}{};
while (my $l = <STDIN>) {
  open(my $rq, '>>', "$dir/requests"); print $rq $l; close $rq;
  if ($l =~ /"op":"hello"/) { print qq({"error":null,"width":0,"height":0,"engine_ms":0,"protocol":PROTO,"version":"fake"}\n); }
  elsif ($l =~ /"op":"load"/ && $l =~ /fail\.js/) { print qq({"error":"failed during setup: boom","width":0,"height":0,"engine_ms":0}\n); }
  elsif ($l =~ /"op":"outline"/) { print qq({"error":null,"width":0,"height":0,"engine_ms":0,"outline":{"shot_camera":"shot","objects":[]}}\n); }
  elsif ($l =~ /"op":"set_overrides"/) { print qq({"error":null,"width":0,"height":0,"engine_ms":0}\n); }
  elsif ($l =~ /"op":"load"/) { print qq({"error":null,"width":0,"height":0,"engine_ms":0}\n); }
  elsif ($l =~ /"op":"frame".*?"width":(\d+),"height":(\d+)/) {
    my ($w, $h) = ($1, $2); my $top = int($h / 2);
    open(my $log, '>>', "$dir/frames"); print $log "${w}x$h\n"; close $log;
    open(my $f, '>', $out); binmode $f; print $f ("\xff\x00\x00\xff" x ($w * $top)) . ("\x00" x (4 * $w * ($h - $top))); close $f;
    print qq({"error":null,"width":$w,"height":$h,"engine_ms":0}\n);
  }
  else { print qq({"error":"fake script error","width":0,"height":0,"engine_ms":0}\n); }
}
"#;

    /// The fake helper's folder when `APPA_SCENE_HELPER` points at it. Otherwise installs it,
    /// re-runs test `name` in a child process with the variable set (setting it here would need
    /// `unsafe`), checks that passed, and returns None.
    fn fake_helper(name: &str) -> Option<PathBuf> {
        use std::os::unix::fs::PermissionsExt;
        // Only the fake installed below counts: a real helper set for the ignored test is replaced.
        if let Some(exe) = std::env::var_os("APPA_SCENE_HELPER").filter(|e| e.to_string_lossy().contains("appa-fake-layer-helper")) {
            return PathBuf::from(exe).parent().map(Path::to_path_buf);
        }
        let dir = std::env::temp_dir().join(format!("appa-fake-layer-helper-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("appa-scene-helper");
        std::fs::write(&exe, FAKE.replace("PROTO", &assembly_scene::PROTOCOL.to_string())).unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &format!("compose3d::render_bridge::tests::{name}"), "--nocapture", "--test-threads=1"])
            .env("APPA_SCENE_HELPER", &exe)
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let log = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success() && log.contains("1 passed"), "{log}{}", String::from_utf8_lossy(&out.stderr));
        None
    }

    /// The host Assembly Pro Engine gives every motion graphic, reduced to the 3D bridge.
    struct Host;
    impl FootageSource for Host {
        fn frame(&self, _: ItemId, _: &ec::project::Footage, _: EcTick) -> Option<Arc<ec::raster::Image>> {
            None
        }
        fn scene3d_frame(&self, req: &SceneRequest) -> Option<Arc<ec::raster::Image>> {
            scene_frame(req)
        }
    }

    /// A `w`x`h` comp: a 3D Scene layer playing `script` (assets from its folder) over a blue solid.
    fn comp(script: &Path, (w, h): (u32, u32)) -> (Project, ItemId) {
        let mut p = Project::default();
        p.settings.bit_depth = ec::project::BitDepth::Bpc32;
        let c = Comp::new(w, h, FrameRate::FPS_30, EcTick::from_seconds_f64(2.0));
        let cid = p.add_item("Comp", ec::color::Label::Sandstone, None, ItemKind::Comp(c.clone().into()));
        let sc = Scene3d::new(
            SceneSource::File { path: script.to_string_lossy().into() },
            script.parent().unwrap().to_string_lossy().into(),
            640,
            360,
            assembly_time::FrameRate::FPS_30,
            60,
        );
        let scene = build::layer(&mut p, &c, "Scene", LayerSource::Scene3d(Box::new(Scene3dLayer::new(serde_json::to_value(&sc).unwrap()))), (w, h), None);
        let sid = p.add_item("Blue", ec::color::Label::Blue, None, ItemKind::Solid(Solid { color: [0.0, 0.0, 1.0], width: w, height: h, pixel_aspect: 1.0 }));
        let solid = build::layer(&mut p, &c, "Blue", LayerSource::Solid { item: sid }, (w, h), None);
        p.comp_mut(cid).unwrap().layers.extend([scene, solid]);
        (p, cid)
    }

    fn render(p: &Project, cid: ItemId, scale: f64) -> ec::raster::Image {
        Renderer::new(p, &Host, RenderOpts { scale, ..Default::default() }).comp_frame(cid, EcTick::from_seconds_f64(0.5))
    }

    fn frames(dir: &Path) -> Vec<String> {
        std::fs::read_to_string(dir.join("frames")).unwrap_or_default().lines().map(String::from).collect()
    }

    fn near(a: [f32; 4], b: [f32; 4]) -> bool {
        a.iter().zip(b).all(|(x, y)| (x - y).abs() < 0.02)
    }

    #[test]
    fn scene_layer_composites_with_alpha_caches_and_renders_draft_sizes() {
        let Some(dir) = fake_helper("scene_layer_composites_with_alpha_caches_and_renders_draft_sizes") else { return };
        assembly_render::scene3d::stop_all();
        let js = dir.join("scene.js");
        std::fs::write(&js, "export function render() {}").unwrap();
        let (p, cid) = comp(&js, (64, 32));

        // Opaque scene pixels cover the solid; empty scene space shows the 2D layer under it.
        let key = assembly_render::scene3d::layer_key(cid.0, p.comp(cid).unwrap().layers[0].id.0);
        let a = render(&p, cid, 1.0);
        assert!(near(a.get(32, 4), [1.0, 0.0, 0.0, 1.0]), "{:?} {:?}", a.get(32, 4), assembly_scene::status::failure(key.0));
        assert!(near(a.get(32, 28), [0.0, 0.0, 1.0, 1.0]), "{:?}", a.get(32, 28));
        // Rendered at the comp's size (not the scene's own 640x360), then served from the cache.
        let b = render(&p, cid, 1.0);
        assert_eq!(frames(&dir), ["64x32"]);
        assert_eq!(a.data, b.data);
        // Determinism: a fresh helper (cache dropped) gives the same pixels.
        assembly_render::scene3d::stop_all();
        assert_eq!(render(&p, cid, 1.0).data, a.data);
        assert_eq!(frames(&dir).len(), 2);
        // Draft while scrubbing: the helper draws the smaller frame itself.
        let d = render(&p, cid, 0.5);
        assert_eq!((d.width, d.height), (32, 16));
        assert_eq!(frames(&dir).last().map(String::as_str), Some("32x16"));
        assert!(near(d.get(16, 2), [1.0, 0.0, 0.0, 1.0]) && near(d.get(16, 14), [0.0, 0.0, 1.0, 1.0]));
        // A command's helper sweep keeps layer helpers (they are not project items).
        let pid = assembly_render::scene3d::helper_pid(assembly_render::scene3d::layer_key(cid.0, p.comp(cid).unwrap().layers[0].id.0));
        assembly_render::scene3d::retain(&assembly_project::Project::new("x"));
        assert!(pid.is_some() && pid == assembly_render::scene3d::helper_pid(assembly_render::scene3d::layer_key(cid.0, p.comp(cid).unwrap().layers[0].id.0)));
        assembly_render::scene3d::stop_all();
    }

    /// Integration (camera + render-bridge): with "Use composition camera" the frame is drawn
    /// with the shot camera moved onto the comp camera (it used to draw through the scene's own).
    #[test]
    fn frames_draw_through_the_composition_camera() {
        let Some(dir) = fake_helper("frames_draw_through_the_composition_camera") else { return };
        assembly_render::scene3d::stop_all();
        let js = dir.join("scene.js");
        std::fs::write(&js, "export function render() {}").unwrap();
        let (mut p, cid) = comp(&js, (64, 32));
        let c = p.comp(cid).unwrap().clone();
        let cam = build::layer(&mut p, &c, "Camera", LayerSource::Camera, (64, 32), None);
        let comp = p.comp_mut(cid).unwrap();
        if let LayerSource::Scene3d(sc) = &mut comp.layers[0].source {
            sc.use_comp_camera = true;
        }
        comp.layers.insert(0, cam);
        render(&p, cid, 1.0);
        let log = std::fs::read_to_string(dir.join("requests")).unwrap_or_default();
        let posed = log
            .lines()
            .filter(|l| l.contains(r#""op":"load""#) || l.contains(r#""op":"set_overrides""#))
            .any(|l| l.contains(r#""id":"shot""#) && l.contains("camera.fov"));
        assert!(posed, "the shot camera is posed by the comp camera: {log}");
        assembly_render::scene3d::stop_all();
    }

    #[test]
    fn a_failing_scene_layer_shows_the_failure_card() {
        let Some(dir) = fake_helper("a_failing_scene_layer_shows_the_failure_card") else { return };
        assembly_render::scene3d::stop_all();
        let js = dir.join("fail.js");
        std::fs::write(&js, "export function render() {}").unwrap();
        let (p, cid) = comp(&js, (64, 32));
        let img = render(&p, cid, 1.0);
        // An opaque dark red card over the whole comp (not the blue solid, not empty).
        for (x, y) in [(1, 1), (32, 16), (62, 30)] {
            let px = img.get(x, y);
            assert!(px[3] > 0.99 && px[0] > px[2], "({x},{y}) {px:?}");
        }
        let key = assembly_render::scene3d::layer_key(cid.0, p.comp(cid).unwrap().layers[0].id.0);
        assert!(assembly_scene::status::failure(key.0).is_some_and(|m| m.contains("boom")), "the script's failure, not a helper mismatch");
        assembly_render::scene3d::stop_all();
    }

    #[test]
    fn an_unreadable_scene_draws_nothing() {
        let mut p = Project::default();
        let c = Comp::new(8, 8, FrameRate::FPS_30, EcTick::from_seconds_f64(1.0));
        let cid = p.add_item("Comp", ec::color::Label::Sandstone, None, ItemKind::Comp(c.clone().into()));
        let l = build::layer(&mut p, &c, "Scene", LayerSource::Scene3d(Box::new(Scene3dLayer::new(serde_json::json!({"nope": 1})))), (8, 8), None);
        p.comp_mut(cid).unwrap().layers.push(l);
        assert_eq!(render(&p, cid, 1.0).get(4, 4)[3], 0.0);
    }

    /// Real helper: the orbiting scene over the solid, twice from fresh helpers (same pixels).
    /// Writes stills to `$APPA_STILLS_DIR` when set.
    #[test]
    #[ignore = "needs the appa-scene-helper binary and a GPU"]
    fn real_helper_scene_layer_is_deterministic() {
        assembly_render::scene3d::stop_all();
        // Scripts must sit in a folder of their own (not the repo).
        let dir = std::env::temp_dir().join(format!("appa-layer-real-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let js = dir.join("scene3d.js");
        let engine = Path::new(env!("CARGO_MANIFEST_DIR")).join("../script-engine");
        std::fs::copy(engine.join("scripts/scene3d.js"), &js).unwrap();
        std::fs::copy(engine.join("vendor/assets/Avocado.glb"), dir.join("Avocado.glb")).unwrap();
        let (p, cid) = comp(&js, (640, 360));
        let a = render(&p, cid, 1.0);
        assembly_render::scene3d::stop_all();
        let b = render(&p, cid, 1.0);
        let d = render(&p, cid, 0.5);
        assembly_render::scene3d::stop_all();
        let drawn = a.data.iter().filter(|px| !near(**px, [0.0, 0.0, 1.0, 1.0])).count();
        assert!(
            drawn > 100 && drawn < a.data.len() / 2,
            "the scene draws something and leaves the solid visible ({drawn} px, {:?})",
            assembly_scene::status::failure(assembly_render::scene3d::layer_key(cid.0, p.comp(cid).unwrap().layers[0].id.0).0)
        );
        assert_eq!(a.data, b.data, "same frame, same pixels");
        if let Some(out) = std::env::var_os("APPA_STILLS_DIR") {
            for (name, img) in [("full", &a), ("draft", &d)] {
                let png = assembly_export::encode_png(img.to_rgba8(), img.width, img.height).unwrap();
                std::fs::write(Path::new(&out).join(format!("scene-layer-{name}.png")), png).unwrap();
            }
        }
    }
}
