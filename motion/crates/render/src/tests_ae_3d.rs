//! The reference motion graphics app frame oracle for Classic 3D: 3D layer transforms, cameras, depth sorting, intersections,
//! lights and materials, rendered by the reference motion graphics app 22.6 (`tests/fixtures/ae-frames-3d/`, made by
//! `apps/editor/scripts/ae-oracle/run-frames.sh spec.json <dir>`, same settings as
//! `tests_ae_frames`). `ae-probes.json` holds the reference motion graphics app's `toComp` of chosen layer points, compared
//! here with our projection to 1e-3 px.
//!
//! `tests/fixtures/ae-frames-3d-2/` (`ae_frames_3d_2`, round 2) adds Shadow Diffusion at more
//! distances, falloff variants, multiple lights, shadow-only materials, shininess extremes, 3D
//! parenting (camera and light parents), auto-orient along a 3D path, collapsed 3D precomps and
//! depth of field.
//!
//! Metric: The reference motion graphics app's Classic 3D antialiases plane edges (and intersection lines) with its own
//! coverage sampling, which we don't reproduce: edge pixels differ by up to ~90 levels while the
//! geometry matches (the probes). So the per-pixel max (`TOL`) is taken over interior pixels only
//! (the reference motion graphics app's 3x3 neighbourhood within `FLAT` levels of the centre in every channel), and the mean over
//! all pixels must stay under `MEAN` (a misplaced edge or wrong shading fails it).

use assembly_motion_color::Label;
use assembly_motion_geom::Vec3;
use assembly_motion_keyframe::{Keyframe, Value};
use assembly_motion_project::build;
use assembly_motion_project::{AutoOrient, Comp, ItemId, ItemKind, Layer, LayerSource, LightKind, Project, Solid};
use assembly_motion_time::{FrameRate, Tick};
use serde_json::Value as J;

use crate::{EvalCtx, render_frame};

const TOL: u8 = 2;
const FLAT: u8 = 8;
const MEAN: f64 = 0.3;

/// Known divergences: (frame, own tolerance, why).
const KNOWN: &[(&str, u8, &str)] = &[
    // Shadow Diffusion penumbra: the ramp width matches (light half-size model, fitted on the
    // round-2 sd-* sweep), but the reference motion graphics app's ramp has ~1-2 px soft tails at both ends that our box lacks.
    ("3d-shadow-soft", 3, "penumbra tails"),
];

/// Probe tolerance overrides (px): (frame, tolerance, why).
const PROBE_KNOWN: &[(&str, f64, &str)] = &[
    // The position itself differs by 0.0025 px at t = 0.6 on a curved 3-key 3D spatial path
    // (the reference motion graphics app's arc-length timing along the auto-Bézier); the orientation along it matches.
    ("orient-path-3key", 5e-3, "3D spatial arc-length timing"),
];

/// The reference motion graphics app display name → engine property path inside `group`.
fn path(group: &str, name: &str) -> String {
    let m = match name {
        "Anchor Point" => "anchor".to_string(),
        "Point of Interest" => "poi".to_string(),
        "Depth of Field" => "dof".to_string(),
        "X Rotation" => "rotationX".to_string(),
        "Y Rotation" => "rotationY".to_string(),
        "Z Rotation" => "rotation".to_string(),
        _ => {
            let mut w = name.split(' ');
            let first = w.next().unwrap().to_lowercase();
            first + &w.collect::<String>()
        }
    };
    format!("{group}/{m}")
}

/// Set the reference motion graphics app-named values (the reference motion graphics app value conventions: colours 0..1 RGB, popups 1-based, checkboxes 0/1).
fn set_named(l: &mut Layer, group: &str, vals: &J) {
    let Some(o) = vals.as_object() else { return };
    for (k, v) in o {
        let p = path(group, k);
        let pr = l.props.prop_mut(&p).unwrap_or_else(|| panic!("no {p}"));
        pr.value = match (&pr.value, v) {
            (Value::Color(_), J::Array(a)) => {
                let c: Vec<f64> = a.iter().map(|x| x.as_f64().unwrap()).collect();
                Value::Color([c[0], c[1], c[2], 1.0])
            }
            (Value::Enum(_), J::Number(n)) if k == "Falloff" => Value::Enum(n.as_u64().unwrap() as u32 - 1),
            (Value::Enum(_), J::Number(n)) => Value::Enum(n.as_u64().unwrap() as u32),
            (Value::Bool(_), J::Number(n)) => Value::Bool(n.as_f64().unwrap() != 0.0),
            (Value::Vec3(_), J::Array(a)) => Value::Vec3([a[0].as_f64().unwrap(), a[1].as_f64().unwrap(), a.get(2).and_then(J::as_f64).unwrap_or(0.0)]),
            (Value::Vec2(_), J::Array(a)) => Value::Vec2([a[0].as_f64().unwrap(), a[1].as_f64().unwrap()]),
            (_, J::Number(n)) => Value::Scalar(n.as_f64().unwrap()),
            (old, v) => panic!("{p}: {old:?} <- {v}"),
        };
    }
}

fn add_layer(p: &mut Project, comp: &Comp, pre: &[(String, ItemId)], s: &J) -> Layer {
    let size = (comp.width, comp.height);
    let v3 = |v: &J| Value::Vec3([v[0].as_f64().unwrap(), v[1].as_f64().unwrap(), v.get(2).and_then(J::as_f64).unwrap_or(0.0)]);
    let mut l = if let Some(name) = s["comp"].as_str() {
        let id = pre.iter().find(|(n, _)| n == name).unwrap().1;
        let mut l = build::layer(p, comp, name, LayerSource::Comp { item: id }, size, None);
        l.switches.three_d = s["three"].as_bool().unwrap_or(false);
        l.switches.collapse = s["collapse"].as_bool().unwrap_or(false);
        if !s["pos"].is_null() {
            l.props.prop_mut("transform/position").unwrap().value = v3(&s["pos"]);
        }
        l
    } else if s["camera"].as_bool() == Some(true) {
        let mut l = build::layer(p, comp, "Camera", LayerSource::Camera, size, None);
        if s["oneNode"].as_bool() == Some(true) {
            l.auto_orient = AutoOrient::Off;
        }
        l
    } else if let Some(k) = s["light"].as_str() {
        let kind = match k {
            "POINT" => LightKind::Point,
            "SPOT" => LightKind::Spot,
            "PARALLEL" => LightKind::Parallel,
            _ => LightKind::Ambient,
        };
        build::layer(p, comp, "Light", LayerSource::Light { kind }, size, None)
    } else {
        let c: Vec<f32> = s["solid"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap() as f32 / 255.0).collect();
        let (w, h) = (s["size"][0].as_u64().unwrap() as u32, s["size"][1].as_u64().unwrap() as u32);
        let sid = p.add_item("Solid", Label::Red, None, ItemKind::Solid(Solid { color: [c[0], c[1], c[2]], width: w, height: h, pixel_aspect: 1.0 }));
        let mut l = build::layer(p, comp, "Solid", LayerSource::Solid { item: sid }, (w, h), None);
        l.switches.three_d = s["three"].as_bool().unwrap_or(false);
        let pr = l.props.prop_mut("transform/position").unwrap();
        match s["pos"]["k"].as_array() {
            Some(keys) => pr.keys = keys.iter().map(|k| Keyframe::new(Tick::from_seconds_f64(k[0].as_f64().unwrap()), v3(&k[1]))).collect(),
            None => pr.value = v3(&s["pos"]),
        }
        if let Some(o) = s["opacity"].as_f64() {
            l.props.prop_mut("transform/opacity").unwrap().value = Value::Scalar(o);
        }
        l
    };
    set_named(&mut l, "transform", &s["xf"]);
    let opts = if l.is_camera() { "cameraOptions" } else { "lightOptions" };
    set_named(&mut l, opts, &s["opts"]);
    set_named(&mut l, "materialOptions", &s["mat"]);
    l.switches.video = s["video"].as_bool().unwrap_or(true);
    l
}

fn compare(dir: &str, name: &str, p: &Project, cid: ItemId, t: Tick) -> (u8, f64, String) {
    let ae = image::open(format!("{dir}/{name}.png")).unwrap().to_rgba8();
    let ours = render_frame(p, cid, t, 1.0);
    if let Ok(dir) = std::env::var("AE_FRAMES_DUMP") {
        let px: Vec<u8> = ours.data.iter().flat_map(|p| p.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)).collect();
        image::RgbaImage::from_raw(ours.width, ours.height, px).unwrap().save(format!("{dir}/{name}.png")).unwrap();
    }
    let (mut max, mut sum, mut worst) = (0u8, 0u64, String::new());
    for y in 0..ae.height() {
        for x in 0..ae.width() {
            let a = ae.get_pixel(x, y).0;
            let interior = (-1i64..=1).all(|dy| {
                (-1i64..=1).all(|dx| {
                    let (nx, ny) = ((x as i64 + dx).clamp(0, ae.width() as i64 - 1), (y as i64 + dy).clamp(0, ae.height() as i64 - 1));
                    let n = ae.get_pixel(nx as u32, ny as u32).0;
                    (0..4).all(|c| n[c].abs_diff(a[c]) <= FLAT)
                })
            });
            let o = ours.get(x as i64, y as i64).map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8);
            for c in 0..4 {
                let d = a[c].abs_diff(o[c]);
                sum += d as u64;
                if interior && d > max {
                    max = d;
                    worst = format!("({x},{y}) AE {a:?} ours {o:?}");
                }
            }
        }
    }
    (max, sum as f64 / (ae.width() * ae.height() * 4) as f64, worst)
}

/// 2D layer transforms (Anchor Point, Position, Scale incl. negative, Rotation, Opacity), same metric.
#[test]
fn ae_frames_transform() {
    run("ae-frames-transform", &[]);
}

fn comp_of(p: &mut Project, pre: &[(String, ItemId)], w: u32, h: u32, specs: &[J]) -> ItemId {
    let mut comp = Comp::new(w, h, FrameRate::FPS_30, Tick::from_seconds_f64(1.0));
    comp.layers = specs.iter().map(|s| add_layer(p, &comp, pre, s)).collect();
    for (i, s) in specs.iter().enumerate() {
        match s["autoOrient"].as_str() {
            Some("camera") => comp.layers[i].auto_orient = AutoOrient::TowardsCamera,
            Some("path") => comp.layers[i].auto_orient = AutoOrient::AlongPath,
            _ => {}
        }
        if let Some(k) = s["parent"].as_u64() {
            comp.layers[i].parent = Some(comp.layers[k as usize - 1].id);
        }
    }
    p.add_item("Comp", Label::Sandstone, None, ItemKind::Comp(comp.into()))
}

fn run(fixtures: &str, known: &[(&str, u8, &str)]) {
    let Some(dir) = crate::ae_oracle::dir(fixtures) else { return };
    let dir = dir.as_str();
    let spec: J = serde_json::from_str(&std::fs::read_to_string(format!("{dir}/spec.json")).unwrap()).unwrap();
    let probes: J = std::fs::read_to_string(format!("{dir}/ae-probes.json")).map_or(J::Null, |s| serde_json::from_str(&s).unwrap());
    let (w, h) = (spec["width"].as_u64().unwrap() as u32, spec["height"].as_u64().unwrap() as u32);
    let mut p = Project::default();
    let mut pre: Vec<(String, ItemId)> = vec![];
    for (name, layers) in spec["precomps"].as_object().unwrap() {
        let id = comp_of(&mut p, &pre, w, h, layers.as_array().unwrap());
        pre.push((name.clone(), id));
    }
    let mut bad = vec![];
    for f in spec["frames"].as_array().unwrap() {
        let name = f["name"].as_str().unwrap();
        let t = Tick::from_seconds_f64(f["time"].as_f64().unwrap_or(0.0));
        let cid = comp_of(&mut p, &pre, w, h, f["layers"].as_array().unwrap());
        // toComp probes: [layer index (1 = top), layer point] against the reference motion graphics app's comp point.
        if let Some(list) = f["probes"].as_array() {
            let comp = p.comp(cid).unwrap();
            let ctx = EvalCtx::new(&p, cid, comp, t);
            let cam = crate::three_d::active_camera(&ctx);
            for (i, q) in list.iter().enumerate() {
                let layer = &comp.layers[q[0].as_u64().unwrap() as usize - 1];
                let pt: Vec<f64> = q[1].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
                let world = ctx.world_matrix(layer).apply(Vec3::from([pt[0], pt[1], pt[2]]));
                let ours = crate::three_d::project_point(&ctx, &cam, [world.x, world.y, world.z]).unwrap();
                let ae = &probes[name][i];
                let d = (ours[0] - ae[0].as_f64().unwrap()).hypot(ours[1] - ae[1].as_f64().unwrap());
                eprintln!("{name:28} probe {i}: ours {ours:?} AE {ae}");
                if d > PROBE_KNOWN.iter().find(|k| k.0 == name).map_or(1e-3, |k| k.1) {
                    bad.push(format!("{name} probe {i}: ours {ours:?} AE {ae} ({d:.4} px)"));
                }
            }
        }
        let tol = known.iter().find(|k| k.0 == name).map_or(TOL, |k| k.1);
        let (max, mean, worst) = compare(dir, name, &p, cid, t);
        eprintln!("{name:28} max {max:3} mean {mean:6.3} {worst}");
        if max > tol || mean > MEAN {
            bad.push(format!("{name}: max {max} mean {mean:.3} worst {worst}"));
        }
    }
    assert!(bad.is_empty(), "{} differ from AE:\n{}", bad.len(), bad.join("\n"));
}

#[test]
fn ae_frames_3d() {
    run("ae-frames-3d", KNOWN);
}

/// Known divergences of round 2: (frame, own tolerance, why).
const KNOWN2: &[(&str, u8, &str)] = &[
    // Penumbra tails (see KNOWN): largest relative to a narrow penumbra (diffusion 3) and a
    // wide one far from the caster (caster–light ratio 1.4, where the umbra also differs by 2).
    ("sd-d3", 7, "penumbra tails"),
    ("sd-c70", 5, "penumbra tails"),
];

#[test]
fn ae_frames_3d_2() {
    run("ae-frames-3d-2", KNOWN2);
}
