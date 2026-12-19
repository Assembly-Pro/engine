//! 2.5D motion graphics (the reference motion graphics app 3D layers, no extruded text): every feature the reference motion graphics app 3D-layer
//! piece needs renders in a native graphic's Program frame. One test per feature of the item-4
//! audit (docs/two-and-half-d.md); each asserts the visible effect, not just that a property exists.
use assembly_engine::Session;
use assembly_media::FrameRequest;
use assembly_motion_engine as ec;
use assembly_project::ItemId;
use assembly_time::Tick;
use serde_json::{Value, json};

const W: usize = 320;
const H: usize = 180;

fn call(s: &mut ec::Session, id: &str, p: Value) -> u64 {
    s.execute(id, p).unwrap()["layer"].as_u64().unwrap_or(0)
}
fn native() -> ec::Session {
    let mut s = ec::Session::new();
    s.execute("comp.new", json!({"name":"Depth","width":W,"height":H,"frameRate":30,"duration":4})).unwrap();
    s
}
fn set(s: &mut ec::Session, layer: u64, path: &str, value: Value) {
    s.execute("prop.set", json!({"layer":layer,"path":path,"value":value})).unwrap();
}
/// A 3D solid card of `size` at `pos` (centre, comp pixels; z away from the camera).
fn card(s: &mut ec::Session, color: &str, size: [u32; 2], pos: [f64; 3]) -> u64 {
    let id = call(s, "layer.newSolid", json!({"color":color,"width":size[0],"height":size[1]}));
    s.execute("layer.setSwitch", json!({"layers":[id],"switch":"threeD","value":true})).unwrap();
    set(s, id, "transform/position", json!(pos));
    id
}
fn camera(s: &mut ec::Session, extra: Value) -> u64 {
    let mut p = json!({"name":"Cam","type":"twoNode","zoom":600,"position":[160,90,-600],"poi":[160,90,0]});
    p.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    call(s, "layer.newCamera", p)
}
fn import(e: &ec::Session) -> (Session, ItemId) {
    let root = e.state.active_comp.unwrap().0;
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":W,"height":H,"fps":30})).unwrap();
    let v = assembly_engine::podcast_composition::import_composition(&mut s, &json!({"project":&*e.project,"comp":root,"time":0})).unwrap();
    (s, ItemId(v["item"].as_u64().unwrap()))
}
fn op(s: &mut Session, item: ItemId, commands: Value) -> assembly_engine::Result<Value> {
    s.execute("podcast.graphic.command", json!({"item":item.0,"commands":commands}))
}
fn frame(s: &Session, item: ItemId, t: f64) -> Vec<u8> {
    let mut f = s.source(item).unwrap().video_frame(FrameRequest::full(Tick::from_seconds_f64(t))).unwrap().to_rgba8();
    // Straight alpha -> as seen over black, so soft edges read as partial pixels.
    for p in f.chunks_exact_mut(4) {
        for c in 0..3 {
            p[c] = (p[c] as u32 * p[3] as u32 / 255) as u8;
        }
    }
    f
}
fn px(f: &[u8], x: usize, y: usize) -> [u8; 4] {
    let i = (y * W + x) * 4;
    [f[i], f[i + 1], f[i + 2], f[i + 3]]
}
/// Mean x of pixels that match `pick`.
fn centroid_x(f: &[u8], pick: impl Fn([u8; 4]) -> bool) -> f64 {
    let (mut sum, mut n) = (0.0, 0.0);
    for y in 0..H {
        for x in 0..W {
            if pick(px(f, x, y)) {
                sum += x as f64;
                n += 1.0;
            }
        }
    }
    assert!(n > 0.0, "nothing matched");
    sum / n
}
fn count(f: &[u8], pick: impl Fn([u8; 4]) -> bool) -> usize {
    f.chunks_exact(4).filter(|p| pick([p[0], p[1], p[2], p[3]])).count()
}
fn luma(p: [u8; 4]) -> u32 {
    p[0] as u32 + p[1] as u32 + p[2] as u32
}
fn red(p: [u8; 4]) -> bool {
    p[0] > 150 && p[1] < 80 && p[2] < 80
}
fn blue(p: [u8; 4]) -> bool {
    p[2] > 150 && p[0] < 80 && p[1] < 80
}

#[test]
fn two_node_camera_truck_gives_parallax_by_depth() {
    let mut e = native();
    card(&mut e, "#ff0000", [40, 40], [160.0, 50.0, -200.0]);
    card(&mut e, "#0000ff", [80, 80], [160.0, 130.0, 600.0]);
    let cam = camera(&mut e, json!({}));
    let (mut s, item) = import(&e);
    let before = frame(&s, item, 0.0);
    let (r0, b0) = (centroid_x(&before, red), centroid_x(&before, blue));
    op(&mut s, item, json!([{"id":"layer.cameraSettings","params":{"layer":cam,"position":[220,90,-600],"poi":[220,90,0]}}])).unwrap();
    let after = frame(&s, item, 0.0);
    let (near, far) = (r0 - centroid_x(&after, red), b0 - centroid_x(&after, blue));
    assert!(near > 0.0 && far > 0.0, "both move against the truck: near {near}, far {far}");
    assert!(near > far * 2.0, "the near card moves much more than the far one: near {near}, far {far}");
}

#[test]
fn depth_of_field_blurs_what_is_out_of_focus() {
    let mut e = native();
    card(&mut e, "#0000ff", [120, 120], [160.0, 90.0, 900.0]);
    let cam = camera(&mut e, json!({}));
    let (mut s, item) = import(&e);
    let soft = |f: &[u8]| count(f, |p| p[2] > 20 && p[2] < 200);
    let sharp = soft(&frame(&s, item, 0.0));
    // Focus on the near plane (z = 0, 600 px away) with a wide aperture.
    op(&mut s, item, json!([{"id":"layer.cameraSettings","params":{"layer":cam,"dof":true,"focusDistance":600,"aperture":120}}])).unwrap();
    let blurred = soft(&frame(&s, item, 0.0));
    assert!(blurred > sharp * 4 + 200, "out-of-focus edges spread: {sharp} -> {blurred} partial pixels");
}

#[test]
fn four_light_kinds_shade_3d_layers_and_accepts_lights_off_opts_out() {
    let lit = |kind: &str, accepts: bool| {
        let mut e = native();
        let wall = card(&mut e, "#ffffff", [320, 180], [160.0, 90.0, 0.0]);
        set(&mut e, wall, "materialOptions/specularIntensity", json!(0));
        if !accepts {
            set(&mut e, wall, "materialOptions/acceptsLights", json!(false));
        }
        camera(&mut e, json!({}));
        let (mut s, item) = import(&e);
        let unlit = frame(&s, item, 0.0);
        let p = json!({"kind":kind,"intensity":80,"position":[160,90,-300],"poi":[160,90,0],"coneAngle":40,"coneFeather":10,"falloff":"None"});
        op(&mut s, item, json!([{"id":"layer.newLight","params":p}])).unwrap();
        (unlit, frame(&s, item, 0.0))
    };
    for kind in ["Parallel", "Spot", "Point", "Ambient"] {
        let (unlit, f) = lit(kind, true);
        assert_ne!(f, unlit, "{kind} changes the shading");
        let (centre, corner) = (luma(px(&f, 160, 90)), luma(px(&f, 4, 4)));
        match kind {
            "Spot" => assert!(centre > corner + 150, "spot: lit cone {centre} vs dark outside {corner}"),
            "Ambient" => assert!(centre.abs_diff(corner) < 6, "ambient is flat: {centre} vs {corner}"),
            _ => assert!(centre > 100, "{kind}: centre lit {centre}"),
        }
        let (unlit, off) = lit(kind, false);
        assert_eq!(off, unlit, "{kind}: Accepts Lights Off ignores the light");
    }
}

#[test]
fn shadows_fall_on_layers_behind_and_only_when_cast() {
    let render = |casts: bool| {
        let mut e = native();
        let floor = card(&mut e, "#ffffff", [320, 180], [160.0, 90.0, 300.0]);
        set(&mut e, floor, "materialOptions/specularIntensity", json!(0));
        let c = card(&mut e, "#ff0000", [60, 60], [160.0, 90.0, 0.0]);
        if casts {
            set(&mut e, c, "materialOptions/castsShadows", json!(1));
        }
        camera(&mut e, json!({}));
        let p = json!({"kind":"Point","intensity":100,"position":[60,90,-300],"falloff":"None","castsShadows":true,"shadowDarkness":100});
        let (mut s, item) = import(&e);
        op(&mut s, item, json!([{"id":"layer.newLight","params":p}])).unwrap();
        frame(&s, item, 0.0)
    };
    let floor_light = |f: &[u8]| f.chunks_exact(4).map(|p| [p[0], p[1], p[2], p[3]]).filter(|p| !red(*p)).map(luma).sum::<u32>();
    let (none, cast) = (render(false), render(true));
    assert!(floor_light(&cast) * 100 < floor_light(&none) * 97, "the card's shadow darkens the floor: {} vs {}", floor_light(&cast), floor_light(&none));
    // The shadow lands away from the light (the light is to the left).
    let dark = |f: &[u8]| centroid_x(f, |p| !red(p) && luma(p) < 120);
    assert!(dark(&cast) > 160.0, "shadow right of the card: {}", dark(&cast));
}

#[test]
fn null_parent_carries_3d_children_together() {
    let mut e = native();
    let rig = call(&mut e, "layer.newNull", json!({"name":"Rig"}));
    e.execute("layer.setSwitch", json!({"layers":[rig],"switch":"threeD","value":true})).unwrap();
    set(&mut e, rig, "transform/position", json!([160, 90, 0]));
    let a = card(&mut e, "#ff0000", [40, 40], [-50.0, 0.0, 0.0]);
    let b = card(&mut e, "#0000ff", [40, 40], [50.0, 0.0, 0.0]);
    e.execute("layer.setParent", json!({"layers":[a,b],"parent":rig,"compensate":false})).unwrap();
    camera(&mut e, json!({}));
    let (mut s, item) = import(&e);
    let flat = frame(&s, item, 0.0);
    let gap = centroid_x(&flat, blue) - centroid_x(&flat, red);
    op(&mut s, item, json!([{"id":"prop.set","params":{"layer":rig,"path":"transform/rotationY","value":60}}])).unwrap();
    let turned = frame(&s, item, 0.0);
    let gap2 = centroid_x(&turned, blue) - centroid_x(&turned, red);
    assert!(gap2 > 0.0 && gap2 < gap * 0.7, "turning the null swings both cards in depth: gap {gap} -> {gap2}");
}

#[test]
fn collapsed_precomp_keeps_its_3d_under_the_parent_camera() {
    let render = |collapse: bool| {
        let mut e = native();
        let outer = e.state.active_comp.unwrap();
        let nested = e.execute("comp.new", json!({"name":"Inner","asLayer":true})).unwrap();
        let (inner, pre) = (nested["comp"].as_u64().unwrap(), nested["layer"].as_u64().unwrap());
        e.execute("comp.open", json!({"comp":inner})).unwrap();
        card(&mut e, "#ff0000", [40, 40], [160.0, 90.0, -250.0]);
        e.execute("comp.open", json!({"comp":outer.0})).unwrap();
        e.execute("layer.setSwitch", json!({"layers":[pre],"switch":"threeD","value":true})).unwrap();
        let cam = camera(&mut e, json!({}));
        let (mut s, item) = import(&e);
        op(&mut s, item, json!([{"id":"layer.setSwitch","params":{"layers":[pre],"switch":"collapse","value":collapse}}])).unwrap();
        let x0 = centroid_x(&frame(&s, item, 0.0), red);
        op(&mut s, item, json!([{"id":"layer.cameraSettings","params":{"layer":cam,"position":[220,90,-600],"poi":[220,90,0]}}])).unwrap();
        x0 - centroid_x(&frame(&s, item, 0.0), red)
    };
    // Collapsed, the nested card keeps its own depth (z -250, near the camera) and moves like a
    // near layer; not collapsed, the precomp is one flat card at z 0.
    let (flat, kept) = (render(false), render(true));
    assert!(kept > flat * 1.4, "collapsed precomp keeps the nested depth: flat {flat}, collapsed {kept}");
}

#[test]
fn per_character_3d_text_turns_each_letter() {
    let mut e = native();
    let text = call(&mut e, "layer.newText", json!({"text":"WIDE","size":70,"fill":"#ffffff","position":[60,120]}));
    camera(&mut e, json!({}));
    let (mut s, item) = import(&e);
    let ink = |f: &[u8]| count(f, |p| luma(p) > 300);
    let flat = ink(&frame(&s, item, 0.0));
    op(
        &mut s,
        item,
        json!([
            {"id":"layer.enablePerChar3D","params":{"layer":text,"enabled":true}},
            {"id":"layer.addTextAnimator","params":{"layer":text,"property":"rotation"}},
            {"id":"prop.set","params":{"layer":text,"path":"text/animators/animator/properties/rotationY","value":70}}
        ]),
    )
    .unwrap();
    let turned = ink(&frame(&s, item, 0.0));
    assert!(turned * 10 < flat * 7, "each letter turns edge-on: {flat} -> {turned} ink pixels");
}

#[test]
fn motion_blur_smears_a_fast_3d_layer() {
    let render = |blur: bool| {
        let mut e = native();
        let c = card(&mut e, "#ffffff", [40, 40], [60.0, 90.0, 0.0]);
        e.execute("prop.addKey", json!({"layer":c,"path":"transform/position","time":0,"value":[40,90,0]})).unwrap();
        e.execute("prop.addKey", json!({"layer":c,"path":"transform/position","time":1,"value":[280,90,-200]})).unwrap();
        camera(&mut e, json!({}));
        // Chat's path: the switch goes through the graphic command.
        let (mut s, item) = import(&e);
        op(&mut s, item, json!([{"id":"layer.setSwitch","params":{"layers":[c],"switch":"motionBlur","value":blur}}])).unwrap();
        frame(&s, item, 0.5)
    };
    let partial = |f: &[u8]| count(f, |p| luma(p) > 60 && luma(p) < 700);
    let (sharp, smeared) = (partial(&render(false)), partial(&render(true)));
    assert!(smeared > sharp * 2, "motion blur spreads the card along its 3D path: {sharp} -> {smeared}");
}

#[test]
fn camera_focus_and_light_rig_commands_run_in_a_graphic() {
    let mut e = native();
    let near = card(&mut e, "#ff0000", [40, 40], [160.0, 90.0, 300.0]);
    let cam = camera(&mut e, json!({"dof":true}));
    let light = call(&mut e, "layer.newLight", json!({"kind":"Spot","position":[0,0,-500],"poi":[160,90,0]}));
    let (mut s, item) = import(&e);
    let focus = op(&mut s, item, json!([{"id":"camera.setFocusToLayer","params":{"camera":cam,"layer":near}}])).unwrap();
    let d = focus["results"][0]["focusDistance"].as_f64().unwrap();
    assert!((d - 900.0).abs() < 1e-6, "camera at z -600 to the card at z 300: {d}");
    op(&mut s, item, json!([{"id":"camera.linkFocusToLayer","params":{"camera":cam,"layer":near}}])).unwrap();
    op(&mut s, item, json!([{"id":"camera.linkFocusToPoi","params":{"camera":cam}}])).unwrap();
    let rig = op(&mut s, item, json!([{"id":"light.controlWithCamera","params":{"layers":[light]}}])).unwrap();
    assert_eq!(rig["results"][0]["controlled"], true);
    // A locked focus layer is only read, so focusing on it works.
    op(&mut s, item, json!([{"id":"layer.setSwitch","params":{"layers":[near],"switch":"locked","value":true}}])).unwrap();
    op(&mut s, item, json!([{"id":"camera.setFocusToLayer","params":{"camera":cam,"layer":near}}])).unwrap();
    // A locked camera or light stays as it is, whether named or left to a selection of the locked layers.
    op(&mut s, item, json!([{"id":"layer.setSwitch","params":{"layers":[cam, light],"switch":"locked","value":true}}])).unwrap();
    let before = s.project.clone();
    for c in [
        json!({"id":"camera.setFocusToLayer","params":{"camera":cam,"layer":near}}),
        json!({"id":"camera.linkFocusToPoi","params":{"camera":cam}}),
        json!({"id":"camera.setFocusToLayer","params":{"layer":near}}),
        json!({"id":"camera.linkFocusToLayer","params":{"layer":near}}),
        json!({"id":"light.controlWithCamera","params":{"layers":[light],"on":false}}),
        json!({"id":"light.controlWithCamera","params":{"camera":cam,"on":false}}),
    ] {
        let select = json!({"id":"layer.select","params":{"layers":[cam, light]}});
        let err = op(&mut s, item, json!([select, c])).unwrap_err().to_string();
        assert!(err.contains("Unlock") || err.contains("named"), "{c}: {err}");
        assert_eq!(s.project, before, "{c}");
    }
}

#[test]
fn frame_grab_shows_a_graphic_from_3d_views() {
    let mut e = native();
    let floor = card(&mut e, "#ff0000", [200, 120], [160.0, 120.0, 0.0]);
    set(&mut e, floor, "transform/rotationX", json!(90));
    camera(&mut e, json!({}));
    let root = e.state.active_comp.unwrap().0;
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":W,"height":H,"fps":30})).unwrap();
    let v = assembly_engine::podcast_composition::import_composition(&mut s, &json!({"project":&*e.project,"comp":root,"time":0})).unwrap();
    let clip = v["clip"].as_u64().unwrap_or_else(|| panic!("{v}"));
    let revision = s.revision;
    let mut ink = |view: &str| {
        let g = s.execute("assistant.frameGrab", json!({"time":0.5,"id":clip,"view":view})).unwrap();
        assert_eq!((g["view"].as_str(), g["media_type"].as_str()), (Some(view), Some("image/png")));
        let png = assembly_project::gtemplate::base64_decode(g["data"].as_str().unwrap()).unwrap();
        let img = image::load_from_memory(&png).unwrap().to_rgba8();
        let n = |f: &dyn Fn(&image::Rgba<u8>) -> bool| img.pixels().filter(|p| f(p)).count();
        (n(&|p| p[0] > 150 && p[1] < 80), n(&|p| p.0[..3] == [80, 200, 255]), n(&|p| p.0[..3] == [255, 210, 60]))
    };
    // A floor lying flat is edge-on from the front and a whole rectangle from the top.
    let ((front, edge, camera), (top, _, _)) = (ink("front"), ink("top"));
    assert!(front < 400 && top > 3_000, "top view shows the floor: front {front}, top {top} red pixels");
    // Edge-on layers still show their outline, and the camera is drawn, as in the reference motion graphics app' views.
    assert!(edge > 50 && camera > 20, "front view outlines the edge-on floor ({edge} px) and the camera ({camera} px)");
    assert_eq!(s.revision, revision, "read-only");
    let bad = s.execute("assistant.frameGrab", json!({"time":0.5,"id":clip,"view":"sideways"})).unwrap_err().to_string();
    assert!(bad.contains("top, front"), "{bad}");
    assert!(s.execute("assistant.frameGrab", json!({"time":0.5,"view":"top"})).unwrap_err().to_string().contains("clip id"));
    // An `id` without a view is not silently a program frame; a time outside the clip is refused, not swapped.
    assert!(s.execute("assistant.frameGrab", json!({"time":0.5,"id":clip})).unwrap_err().to_string().contains("view"));
    // A 2D graphic has no 3D views.
    let mut flat = native();
    flat.execute("layer.newSolid", json!({"color":"#ff0000","width":40,"height":40})).unwrap();
    let root = flat.state.active_comp.unwrap().0;
    let v =
        assembly_engine::podcast_composition::import_composition(&mut s, &json!({"project":&*flat.project,"comp":root,"time":Tick::from_seconds_f64(4.0).0}))
            .unwrap();
    let err = s.execute("assistant.frameGrab", json!({"time":4.5,"id":v["clip"],"view":"top"})).unwrap_err().to_string();
    assert!(err.contains("no 3D layers"), "{err}");
    // A time outside the 3D clip (0-4 s) is refused rather than swapped for another frame.
    let err = s.execute("assistant.frameGrab", json!({"time":6,"id":clip,"view":"top"})).unwrap_err().to_string();
    assert!(err.contains("outside clip"), "{err}");
}

#[test]
fn camera_tools_move_the_active_camera_and_respect_its_lock() {
    let mut e = native();
    card(&mut e, "#ff0000", [80, 80], [160.0, 90.0, 0.0]);
    let cam = camera(&mut e, json!({}));
    let (mut s, item) = import(&e);
    let v3 = |r: &Value, k: &str| -> [f64; 3] { serde_json::from_value(r["results"][0][k].clone()).unwrap() };
    // No `layer`: the tools move the graphic's active camera (one undo step each), as the reference motion graphics app's camera tools do.
    let undo = s.history.undo.len();
    let r = op(&mut s, item, json!([{"id":"camera.pan","params":{"dx":50,"dy":0}}])).unwrap();
    assert_eq!(r["results"][0]["layer"], cam);
    let (eye, poi) = (v3(&r, "position"), v3(&r, "poi"));
    // Dragging right trucks the camera left by the drag at the target's depth (the reference motion graphics app Track XY).
    assert!((eye[0] - 110.0).abs() < 1e-6 && (poi[0] - 110.0).abs() < 1e-6, "pan trucks eye and target: {eye:?} {poi:?}");
    let r = op(&mut s, item, json!([{"id":"camera.dolly","params":{"amount":100}}])).unwrap();
    assert!((v3(&r, "position")[2] + 500.0).abs() < 1e-6 && (v3(&r, "poi")[2] - 100.0).abs() < 1e-6, "Track Z moves both 100 px: {r}");
    let r = op(&mut s, item, json!([{"id":"camera.orbit","params":{"yaw":30,"pitch":0}}])).unwrap();
    let (eye, poi) = (v3(&r, "position"), v3(&r, "poi"));
    let dist = ((eye[0] - poi[0]).powi(2) + (eye[2] - poi[2]).powi(2)).sqrt();
    assert!((eye[0] - 410.0).abs() < 1e-3 && (dist - 600.0).abs() < 1e-3, "orbit swings the eye 30 degrees round the target: {eye:?} {poi:?}");
    assert_eq!(s.history.undo.len(), undo + 3);
    // A locked camera stays put, named or not, even with an unlocked layer selected.
    op(&mut s, item, json!([{"id":"layer.setSwitch","params":{"layers":[cam],"switch":"locked","value":true}}])).unwrap();
    let before = s.project.clone();
    for c in [json!({"id":"camera.orbit","params":{"yaw":10}}), json!({"id":"camera.pan","params":{"dx":5,"layer":cam}})] {
        let err = op(&mut s, item, json!([c])).unwrap_err().to_string();
        assert!(err.contains("Unlock"), "{c}: {err}");
        assert_eq!(s.project, before, "{c}");
    }
    // A 3D graphic without a camera says how to get one.
    let mut flat = native();
    card(&mut flat, "#ff0000", [80, 80], [160.0, 90.0, 0.0]);
    let (mut s2, item2) = import(&flat);
    let err = op(&mut s2, item2, json!([{"id":"camera.orbit","params":{"yaw":10}}])).unwrap_err().to_string();
    assert!(err.contains("no camera"), "{err}");
}

#[test]
fn camera_tools_in_3d_views_move_only_the_view() {
    use assembly_engine::podcast_graphics::{ViewCamera, view_frame, view_move};
    let mut e = native();
    card(&mut e, "#ff0000", [80, 80], [160.0, 90.0, 0.0]);
    camera(&mut e, json!({}));
    let (s, item) = import(&e);
    // Non-camera views: the tools move the view only (no edit), and the view frame follows it.
    let revision = s.revision;
    let top = view_move(&s, item, "top", None, "pan", json!({"dx":60,"dy":0})).unwrap();
    let home = view_move(&s, item, "top", None, "pan", json!({"dx":0,"dy":0})).unwrap();
    let again = view_move(&s, item, "top", Some(top), "pan", json!({"dx":60,"dy":0})).unwrap();
    let step = top.eye[0] - home.eye[0];
    assert!(step.abs() > 1e-3 && (again.eye[0] - top.eye[0] - step).abs() < 1e-6, "a moved view keeps moving from where it is: {home:?} {top:?} {again:?}");
    let custom = view_move(&s, item, "custom1", None, "orbit", json!({"yaw":40,"pitch":0})).unwrap();
    let start = view_move(&s, item, "custom1", None, "orbit", json!({"yaw":0,"pitch":0})).unwrap();
    assert_ne!(custom.eye, start.eye, "orbit turns the custom view");
    let red = |f: &(u32, u32, Vec<u8>)| f.2.chunks_exact(4).filter(|p| p[0] > 150 && p[1] < 80 && p[2] < 80).count();
    let plain = view_frame(&s, item, Tick::ZERO, "custom1", None, (W as u32, H as u32)).unwrap();
    let moved = view_frame(&s, item, Tick::ZERO, "custom1", Some(ViewCamera { zoom: start.zoom * 2.0, ..start }), (W as u32, H as u32)).unwrap();
    assert!(red(&moved) > red(&plain) * 2, "zooming the view in shows the card bigger: {} vs {}", red(&moved), red(&plain));
    assert_eq!(s.revision, revision, "views are not edits");
    assert!(view_move(&s, item, "activeCamera", None, "orbit", json!({"yaw":5})).unwrap_err().to_string().contains("camera layer"));
}

#[test]
fn side_views_draw_footage_layers_not_empty_boxes() {
    use assembly_engine::podcast_graphics::view_frame;
    // A 3D card whose source is a green picture file (footage), seen from the Front view.
    let path = std::env::temp_dir().join(format!("appa-side-view-footage-{}.png", std::process::id()));
    image::RgbaImage::from_pixel(80, 60, image::Rgba([0, 255, 0, 255])).save(&path).unwrap();
    let mut e = native();
    let id = card(&mut e, "#ff0000", [80, 60], [160.0, 90.0, 0.0]);
    camera(&mut e, json!({}));
    let p = std::sync::Arc::make_mut(&mut e.project);
    let solid = p.items.iter().find_map(|(id, i)| matches!(i.kind, ec::project::ItemKind::Solid(_)).then_some(*id)).unwrap();
    p.items.get_mut(&solid).unwrap().kind = ec::project::ItemKind::Footage(ec::project::Footage {
        path: path.to_string_lossy().into_owned(),
        width: 80,
        height: 60,
        has_video: true,
        ..Default::default()
    });
    let comp = e.state.active_comp.unwrap();
    for l in &mut p.comp_mut(comp).unwrap().layers {
        if l.id.0 == id {
            l.source = ec::project::LayerSource::Footage { item: solid };
        }
    }
    let (s, item) = import(&e);
    let green = |f: &[u8]| f.chunks_exact(4).filter(|p| p[1] > 200 && p[0] < 60 && p[2] < 60).count();
    // The Program frame draws the picture (the card is 80x60 at the comp centre).
    let program = green(&frame(&s, item, 0.0));
    assert!(program > 3_000, "program frame shows the footage: {program} green px");
    // The Front view draws it too (it used to be an empty outline over black).
    let (_, _, front) = view_frame(&s, item, Tick::ZERO, "front", None, (W as u32, H as u32)).unwrap();
    let shown = green(&front);
    let _ = std::fs::remove_file(&path);
    assert!(shown > 500, "front view shows the footage layer's picture: {shown} green px");
}
