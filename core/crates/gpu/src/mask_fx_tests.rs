//! GPU-vs-CPU parity of masks on the effect stage: masked effects ([`FxOp::Masked`]) and opacity
//! masks ([`FxOp::OpacityMasks`]) against `FxOp::apply` (the CPU reference, which is
//! `mask::apply_effect` / `mask::apply_opacity_masks` exactly: see the render crate's
//! `masked_op_is_apply_effect`).
//!
//! Tolerances: mask coverage on the GPU matches the CPU to ~2e-4 (as `GpuMask`); the working
//! image values therefore to [`TOL`] relative, with no value off by more than 2 % (no flips:
//! coverage is continuous). Composited plans use the compositor's criterion (p99 ≤ 6, mean < 1.5
//! 8-bit, away from layer outlines).

use super::blend_tests::{device, interior, ramp_layer, stats8, yuv_frame};
use super::*;
use assembly_geom::{Affine, Vec2};
use assembly_project::{EffectInstance, Mask, MaskMode, MaskPath, ParamValue, find_effect};
use assembly_render::effects::FxCtx;
use assembly_render::gpufx::FxOp;
use assembly_render::mask::{masked_op, prepare};
use assembly_render::plan::{LayerFx, execute_cpu};
use assembly_time::Tick;

const TOL: f32 = 5e-4;

fn cx(t: Tick) -> FxCtx<'static> {
    FxCtx {
        t,
        px_scale: 1.0,
        seconds: 0.0,
        timecode: "",
        clip_name: "",
        project: None,
        env: None,
        working: assembly_color::WorkingSpace::Rec709,
        unclamped: false,
    }
}

fn effect(id: &str, params: &[(&str, f64)]) -> EffectInstance {
    let mut e = find_effect(id).unwrap_or_else(|| panic!("{id}")).instance();
    for (k, v) in params {
        e.params.get_mut(*k).unwrap_or_else(|| panic!("{id}.{k}")).value = ParamValue::Float(*v);
    }
    e
}

fn mask(path: MaskPath, feather: f64, mode: MaskMode) -> Mask {
    let mut m = Mask::new("m", path);
    m.feather.value = ParamValue::Float(feather);
    m.mode = mode;
    m
}

/// Linear premultiplied picture with values representable in half floats (the source draw is
/// then lossless): colour gradients, partial alpha rows.
fn picture(w: u32, h: u32) -> Vec<f32> {
    let half = |v: f32| super::blend_tests::f16_to_f32(f32_to_f16(v));
    let mut px = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let (fx, fy) = (x as f32 / (w - 1) as f32, y as f32 / (h - 1) as f32);
            let a = if y % 5 == 0 { 0.5 } else { 1.0 };
            let c = [fx, fy, 1.0 - fx * fy];
            px.extend_from_slice(&[c[0] * a, c[1] * a, c[2] * a, a].map(half));
        }
    }
    px
}

/// (worst relative difference, values off by more than 2 %).
fn compare(cpu: &[f32], gpu: &[f32]) -> (f32, usize) {
    assert_eq!(cpu.len(), gpu.len());
    let mut worst = 0f32;
    let mut off = 0;
    for (a, b) in cpu.iter().zip(gpu) {
        assert!(b.is_finite(), "non-finite GPU value");
        let d = (a - b).abs() / (1.0 + a.abs());
        if d > 0.02 {
            off += 1;
        } else {
            worst = worst.max(d);
        }
    }
    (worst, off)
}

/// The GPU working image of `ops` on `px` vs the CPU reference.
fn check(c: &mut GpuCompositor, w: u32, h: u32, px: &[f32], ops: Vec<FxOp>, label: &str) -> Vec<f32> {
    assert!(ops.iter().all(FxOp::gpu_ok), "{label}: GPU-capable");
    let mut cpu = assembly_render::Image { w: w as usize, h: h as usize, px: px.to_vec() };
    for op in &ops {
        op.apply(&mut cpu);
    }
    let frame = VideoFrame::rgba_f32(w, h, px.to_vec());
    let (_, _, gpu) = c.effect_image(&frame, &LayerFx { size: (w, h), decimation: 1, ops, unclamped: false, backdrop: false }).expect("effect image");
    let (worst, off) = compare(&cpu.px, &gpu);
    eprintln!("{label}: max rel diff {worst:.2e}, {off} off");
    assert!(worst < TOL && off == 0, "{label}: {worst}, {off}");
    assert_ne!(cpu.px, px, "{label}: the op changes the picture");
    gpu
}

/// Mask settings, one at a time: hard and feathered edges, expansion both ways, inverted,
/// opacity, every mode over a base mask, several masks, a None mask (ignored), paths partly
/// outside the image and degenerate ones.
fn mask_cases() -> Vec<(String, Vec<Mask>)> {
    let ell = || MaskPath::ellipse(Vec2::new(70.0, 45.0), Vec2::new(45.0, 28.0));
    let tri = || MaskPath::polygon(&[Vec2::new(20.0, 10.0), Vec2::new(130.0, 25.0), Vec2::new(60.0, 85.0)]);
    let mut out: Vec<(String, Vec<Mask>)> = vec![
        ("hard rect".into(), vec![mask(MaskPath::rect(10.5, 8.0, 100.25, 70.0), 0.0, MaskMode::Add)]),
        ("hard ellipse".into(), vec![mask(ell(), 0.0, MaskMode::Add)]),
        ("feather 0.5".into(), vec![mask(ell(), 0.5, MaskMode::Add)]),
        ("feather 25".into(), vec![mask(ell(), 25.0, MaskMode::Add)]),
        ("off the image".into(), vec![mask(MaskPath::ellipse(Vec2::new(150.0, -10.0), Vec2::new(60.0, 50.0)), 6.0, MaskMode::Add)]),
    ];
    for (name, e) in [("expansion +9", 9.0), ("expansion -7", -7.0)] {
        let mut m = mask(tri(), 4.0, MaskMode::Add);
        m.expansion.value = ParamValue::Float(e);
        out.push((name.into(), vec![m]));
    }
    let mut m = mask(ell(), 10.0, MaskMode::Add);
    m.inverted = true;
    out.push(("inverted".into(), vec![m]));
    let mut m = mask(tri(), 3.0, MaskMode::Add);
    m.opacity.value = ParamValue::Float(40.0);
    out.push(("opacity 40".into(), vec![m]));
    for mode in MaskMode::ALL.into_iter().filter(|m| *m != MaskMode::None) {
        // as the first mask (its start value) and combined over a base mask
        out.push((format!("{mode:?} alone"), vec![mask(tri(), 2.0, mode)]));
        let mut second = mask(tri(), 5.0, mode);
        second.opacity.value = ParamValue::Float(80.0);
        out.push((format!("{mode:?} over Add"), vec![mask(ell(), 8.0, MaskMode::Add), second]));
    }
    let mut a = mask(ell(), 12.0, MaskMode::Add);
    a.expansion.value = ParamValue::Float(4.0);
    let mut b = mask(tri(), 0.0, MaskMode::Subtract);
    b.opacity.value = ParamValue::Float(70.0);
    let mut c = mask(MaskPath::rect(90.0, 40.0, 150.0, 90.0), 3.5, MaskMode::Difference);
    c.inverted = true;
    out.push(("three masks".into(), vec![a, b, c]));
    out.push(("None + Add".into(), vec![mask(tri(), 0.0, MaskMode::None), mask(ell(), 6.0, MaskMode::Add)]));
    // a path with two vertices covers nothing (inverted: everything)
    let mut line = mask(MaskPath::polygon(&[Vec2::new(10.0, 10.0), Vec2::new(90.0, 60.0)]), 0.0, MaskMode::Add);
    line.inverted = true;
    out.push(("degenerate inverted".into(), vec![line, mask(ell(), 4.0, MaskMode::Intersect)]));
    out
}

#[test]
fn masked_effects_and_opacity_masks_match_cpu_for_every_mask_setting() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut c = GpuCompositor::new(&dev, &q);
    let (w, h) = (160u32, 96u32);
    let px = picture(w, h);
    let tint = effect("tint", &[("amount", 100.0)]);
    let blur = effect("gaussian_blur", &[("blurriness", 14.0)]);
    for (name, masks) in mask_cases() {
        for e in [&tint, &blur] {
            let mut e = e.clone();
            e.masks = masks.clone();
            let op = FxOp::eval(&e, &cx(Tick::ZERO), w as usize, h as usize).expect("op");
            let op = masked_op(op, &e, Tick::ZERO, 1.0);
            check(&mut c, w, h, &px, vec![op], &format!("{name}: masked {}", e.effect));
        }
        let flat = prepare(&masks, Tick::ZERO, 1.0);
        check(&mut c, w, h, &px, vec![FxOp::OpacityMasks { masks: flat }], &format!("{name}: opacity masks"));
    }
}

/// Masked effects whose passes keep extra working textures (Unsharp's original, HSL Secondary's
/// key plane, box blurs) and a whole chain of them with opacity masks last, at a fractional
/// `px_scale` (a decimated working image).
#[test]
fn masked_multi_pass_chains_match_cpu() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut c = GpuCompositor::new(&dev, &q);
    let (w, h) = (128u32, 80u32);
    let px = picture(w, h);
    let px_scale = 0.8;
    let cx = FxCtx { px_scale, ..cx(Tick::ZERO) };
    let mut hsl = find_effect("color_grade").expect("color_grade").instance();
    for (k, v) in [
        ("hsl_on", ParamValue::Bool(true)),
        ("hsl_hue_range", ParamValue::Float(120.0)),
        ("hsl_hue_shift", ParamValue::Float(40.0)),
        ("hsl_blur", ParamValue::Float(15.0)),
        ("hsl_sharpen", ParamValue::Float(70.0)),
    ] {
        hsl.params.get_mut(k).unwrap_or_else(|| panic!("{k}")).value = v;
    }
    let chain = [
        effect("brightness_contrast", &[("brightness", 30.0), ("contrast", 20.0)]),
        effect("unsharp_mask", &[("amount", 150.0), ("radius", 3.0)]),
        hsl,
        effect("gaussian_blur", &[("blurriness", 120.0)]),
        effect("crop", &[("left", 10.0), ("feather", 5.0)]),
    ];
    let masks = [
        vec![mask(MaskPath::ellipse(Vec2::new(60.0, 40.0), Vec2::new(40.0, 30.0)), 10.0, MaskMode::Add)],
        vec![mask(MaskPath::rect(0.0, 0.0, 80.0, 100.0), 0.0, MaskMode::Add)],
        vec![mask(MaskPath::rect(30.0, 10.0, 150.0, 90.0), 20.0, MaskMode::Add)],
        vec![mask(MaskPath::polygon(&[Vec2::new(5.0, 5.0), Vec2::new(150.0, 30.0), Vec2::new(40.0, 95.0)]), 3.0, MaskMode::Add)],
        vec![],
    ];
    let mut ops = Vec::new();
    for (e, m) in chain.iter().zip(masks) {
        let mut e = e.clone();
        e.masks = m;
        let op = FxOp::eval(&e, &cx, w as usize, h as usize).unwrap_or_else(|| panic!("{}", e.effect));
        let op = masked_op(op, &e, Tick::ZERO, px_scale);
        // one at a time, then together
        check(&mut c, w, h, &px, vec![op.clone()], &format!("masked {}", e.effect));
        ops.push(op);
    }
    let mut hole = mask(MaskPath::ellipse(Vec2::new(100.0, 50.0), Vec2::new(25.0, 20.0)), 6.0, MaskMode::Subtract);
    hole.expansion.value = ParamValue::Float(2.0);
    ops.push(FxOp::OpacityMasks { masks: prepare(&[mask(MaskPath::rect(5.0, 5.0, 150.0, 95.0), 8.0, MaskMode::Add), hole], Tick::ZERO, px_scale) });
    check(&mut c, w, h, &px, ops, "chain + opacity masks");
}

/// Animated mask paths (and feather / expansion / opacity) are evaluated at the layer's time on
/// the CPU: the GPU result follows them.
#[test]
fn animated_masks_follow_time() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut c = GpuCompositor::new(&dev, &q);
    let (w, h) = (120u32, 72u32);
    let px = picture(w, h);
    let one = Tick::from_seconds_f64(1.0);
    let mut m = mask(MaskPath::ellipse(Vec2::new(30.0, 30.0), Vec2::new(20.0, 15.0)), 0.0, MaskMode::Add);
    m.path.put_keyframe(Tick::ZERO, ParamValue::Path(MaskPath::ellipse(Vec2::new(30.0, 30.0), Vec2::new(20.0, 15.0))));
    m.path.put_keyframe(one, ParamValue::Path(MaskPath::ellipse(Vec2::new(90.0, 45.0), Vec2::new(28.0, 22.0))));
    m.feather.put_keyframe(Tick::ZERO, ParamValue::Float(0.0));
    m.feather.put_keyframe(one, ParamValue::Float(20.0));
    m.expansion.put_keyframe(Tick::ZERO, ParamValue::Float(-4.0));
    m.expansion.put_keyframe(one, ParamValue::Float(6.0));
    m.opacity.put_keyframe(Tick::ZERO, ParamValue::Float(100.0));
    m.opacity.put_keyframe(one, ParamValue::Float(60.0));
    let mut e = effect("tint", &[("amount", 100.0)]);
    e.masks = vec![m.clone()];
    let mut last: Option<Vec<f32>> = None;
    for s in [0.0, 0.3, 0.75, 1.0] {
        let t = Tick::from_seconds_f64(s);
        let op = masked_op(FxOp::eval(&e, &cx(t), w as usize, h as usize).expect("tint"), &e, t, 1.0);
        let gpu = check(&mut c, w, h, &px, vec![op, FxOp::OpacityMasks { masks: prepare(std::slice::from_ref(&m), t, 1.0) }], &format!("t = {s}"));
        assert_ne!(last.as_ref(), Some(&gpu), "t = {s}: the keyframes move the mask");
        last = Some(gpu);
    }
}

/// Masked layers composited like the CPU plan executor: decimated YUV source, rotated / scaled
/// placement, partial opacity, blend modes.
#[test]
fn masked_layers_match_cpu_plan() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut c = GpuCompositor::new(&dev, &q);
    let (w, h) = (320usize, 180usize);
    let tint = |masks: Vec<Mask>, lw: u32, lh: u32, px_scale: f32| {
        let mut e = effect("tint", &[("amount", 100.0)]);
        e.masks = masks;
        let cx = FxCtx { px_scale, ..cx(Tick::ZERO) };
        masked_op(FxOp::eval(&e, &cx, lw as usize, lh as usize).expect("tint"), &e, Tick::ZERO, px_scale)
    };
    // clip pixels: the 640×360 source decoded at half size (px_scale 0.5)
    let bg_ops = vec![
        tint(vec![mask(MaskPath::ellipse(Vec2::new(320.0, 180.0), Vec2::new(200.0, 120.0)), 30.0, MaskMode::Add)], 320, 180, 0.5),
        FxOp::OpacityMasks { masks: prepare(&[mask(MaskPath::rect(40.0, 20.0, 600.0, 340.0), 16.0, MaskMode::Add)], Tick::ZERO, 0.5) },
    ];
    let mut inv = mask(MaskPath::ellipse(Vec2::new(80.0, 60.0), Vec2::new(30.0, 25.0)), 4.0, MaskMode::Add);
    inv.inverted = true;
    let fg_ops = vec![FxOp::OpacityMasks { masks: prepare(&[mask(MaskPath::rect(10.0, 10.0, 150.0, 110.0), 0.0, MaskMode::Add), inv], Tick::ZERO, 1.0) }];
    for mode in [Blend::Normal, Blend::Screen, Blend::Multiply] {
        let plan = FramePlan::Layers {
            width: w,
            height: h,
            layers: vec![
                PlanLayer {
                    fx: Some(Arc::new(LayerFx { size: (320, 180), decimation: 2, ops: bg_ops.clone(), unclamped: false, backdrop: false })),
                    ..PlanLayer::new(yuv_frame(640, 360), Affine::IDENTITY, 1.0, Blend::Normal)
                },
                PlanLayer {
                    fx: Some(Arc::new(LayerFx { size: (160, 120), decimation: 1, ops: fg_ops.clone(), unclamped: false, backdrop: false })),
                    ..PlanLayer::new(
                        ramp_layer(160, 120, 1),
                        Affine::motion(Vec2::new(170.0, 95.0), Vec2::new(1.1, 1.1), 17.0, Vec2::new(80.0, 60.0)),
                        0.8,
                        mode,
                    )
                },
            ],
        };
        let cpu = execute_cpu(&plan).over_black_rgba8();
        c.composite(&plan);
        let (_, _, gpu) = c.read_output().expect("readback");
        let (p99, mean, max) = stats8(&cpu, &gpu, &interior(&plan));
        eprintln!("{mode:?}: interior 8-bit p99 {p99} mean {mean:.3} max {max}");
        assert!(p99 <= 6 && mean < 1.5, "{mode:?}: p99 {p99}, mean {mean}");
    }
}

/// 1080p masked Tint + feathered opacity masks: the CPU layer path (`mask::apply_effect` /
/// `apply_opacity_masks` on the working image) vs the GPU effect stage (composite + readback).
/// `cargo test -p assembly-gpu masked_1080p_timing -- --ignored --nocapture` (test profile: workspace crates at opt-level 1, so the CPU number is pessimistic)
#[test]
#[ignore]
fn masked_1080p_timing() {
    let (w, h) = (1920u32, 1080u32);
    let px = picture(w, h);
    let mut e = effect("tint", &[("amount", 100.0)]);
    e.masks = vec![mask(MaskPath::ellipse(Vec2::new(960.0, 540.0), Vec2::new(600.0, 380.0)), 40.0, MaskMode::Add)];
    let mut hole = mask(MaskPath::ellipse(Vec2::new(1400.0, 300.0), Vec2::new(200.0, 150.0)), 20.0, MaskMode::Subtract);
    hole.expansion.value = ParamValue::Float(10.0);
    let opacity = [mask(MaskPath::rect(60.0, 40.0, 1860.0, 1040.0), 60.0, MaskMode::Add), hole];
    let cxv = cx(Tick::ZERO);
    let n = 10;
    let t0 = std::time::Instant::now();
    for _ in 0..n {
        let mut img = assembly_render::Image { w: w as usize, h: h as usize, px: px.clone() };
        assembly_render::mask::apply_effect(&mut img, &e, &cxv);
        if let Some(cov) = assembly_render::mask::coverage(&prepare(&opacity, Tick::ZERO, 1.0), w as usize, h as usize) {
            assembly_render::mask::scale_by(&mut img, &cov);
        }
    }
    println!("masked 1080p CPU: {:.2} ms/frame", t0.elapsed().as_secs_f64() * 1000.0 / n as f64);
    let Some((dev, q)) = device() else {
        println!("masked 1080p GPU: no adapter, not measured");
        return;
    };
    let mut c = GpuCompositor::new(&dev, &q);
    let ops = vec![
        masked_op(FxOp::eval(&e, &cxv, w as usize, h as usize).expect("tint"), &e, Tick::ZERO, 1.0),
        FxOp::OpacityMasks { masks: prepare(&opacity, Tick::ZERO, 1.0) },
    ];
    let plan = FramePlan::Layers {
        width: w as usize,
        height: h as usize,
        layers: vec![PlanLayer {
            fx: Some(Arc::new(LayerFx { size: (w, h), decimation: 1, ops, unclamped: false, backdrop: false })),
            ..PlanLayer::new(Arc::new(VideoFrame::rgba_f32(w, h, px)), Affine::IDENTITY, 1.0, Blend::Normal)
        }],
    };
    c.composite(&plan);
    let _ = c.read_output();
    let t0 = std::time::Instant::now();
    for _ in 0..n {
        c.composite(&plan);
        let _ = c.read_output();
    }
    println!("masked 1080p GPU (composite + readback): {:.2} ms/frame", t0.elapsed().as_secs_f64() * 1000.0 / n as f64);
}

/// gpumasks × ultrakey (integration): a masked Chroma Key ([`FxOp::Masked`] around
/// [`FxOp::UltraKey`]) keeps the pre-effect image for the mask mix while Chroma Key routes its matte
/// through the key plane (Choke / Soften filter passes included); neither overwrites the other.
/// Also chained with a masked colour grade HSL Secondary (the other key-plane user) and a masked Tint.
#[test]
fn masked_ultra_key_matches_cpu() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut c = GpuCompositor::new(&dev, &q);
    let (w, h) = (128u32, 80u32);
    // the gradient picture with a green screen band (keyed) across its middle
    let half = |v: f32| super::blend_tests::f16_to_f32(f32_to_f16(v));
    let mut px = picture(w, h);
    for y in 25..55usize {
        for x in 0..w as usize {
            let i = (y * w as usize + x) * 4;
            let g = 0.55 + 0.25 * (x as f32 / w as f32);
            px[i..i + 4].copy_from_slice(&[0.05, g, 0.08, 1.0].map(half));
        }
    }
    let px_scale = 0.8;
    let cx = FxCtx { px_scale, ..cx(Tick::ZERO) };
    let key = |choke: f64, soften: f64| {
        let mut e = find_effect("chroma_key").expect("chroma_key").instance();
        e.params.get_mut("key_color").expect("key_color").value = ParamValue::Color([0.05, 0.7, 0.08, 1.0]);
        e.params.get_mut("choke").expect("choke").value = ParamValue::Float(choke);
        e.params.get_mut("soften").expect("soften").value = ParamValue::Float(soften);
        e
    };
    let mut inverted = mask(MaskPath::rect(20.0, 0.0, 70.0, 80.0), 6.0, MaskMode::Add);
    inverted.inverted = true;
    let mask_sets = [
        ("feathered ellipse", vec![mask(MaskPath::ellipse(Vec2::new(64.0, 40.0), Vec2::new(45.0, 30.0)), 12.0, MaskMode::Add)]),
        ("inverted rect", vec![inverted]),
        (
            "two masks",
            vec![
                mask(MaskPath::rect(0.0, 0.0, 90.0, 80.0), 0.0, MaskMode::Add),
                mask(MaskPath::ellipse(Vec2::new(40.0, 40.0), Vec2::new(20.0, 20.0)), 4.0, MaskMode::Subtract),
            ],
        ),
    ];
    for (choke, soften) in [(0.0, 0.0), (30.0, 0.0), (12.5, 40.0)] {
        for (name, masks) in &mask_sets {
            let mut e = key(choke, soften);
            e.masks = masks.clone();
            let op = FxOp::eval(&e, &cx, w as usize, h as usize).expect("chroma key op");
            let op = masked_op(op, &e, Tick::ZERO, px_scale);
            assert!(matches!(&op, FxOp::Masked { op, .. } if matches!(**op, FxOp::UltraKey(_))), "masked Chroma Key");
            let gpu = check(&mut c, w, h, &px, vec![op], &format!("masked Chroma Key choke {choke} soften {soften}, {name}"));
            if *name == "feathered ellipse" {
                // keyed inside the mask (the green band at the centre), untouched outside it
                let alpha = |x: usize, y: usize| gpu[(y * w as usize + x) * 4 + 3];
                assert!(alpha(64, 40) < 0.1, "{name}: the green band is keyed inside the mask ({})", alpha(64, 40));
                assert!(alpha(2, 40) > 0.99, "{name}: the green band is kept outside the mask ({})", alpha(2, 40));
            }
        }
    }
    // chained: masked Chroma Key, masked HSL Secondary (key plane again), masked Tint
    let mut hsl = find_effect("color_grade").expect("color_grade").instance();
    for (k, v) in [
        ("hsl_on", ParamValue::Bool(true)),
        ("hsl_hue_range", ParamValue::Float(120.0)),
        ("hsl_hue_shift", ParamValue::Float(40.0)),
        ("hsl_blur", ParamValue::Float(10.0)),
    ] {
        hsl.params.get_mut(k).unwrap_or_else(|| panic!("{k}")).value = v;
    }
    let mut chain = [key(20.0, 30.0), hsl, effect("tint", &[("amount", 80.0)])];
    for (e, (_, m)) in chain.iter_mut().zip(&mask_sets) {
        e.masks = m.clone();
    }
    let ops: Vec<FxOp> = chain
        .iter()
        .map(|e| masked_op(FxOp::eval(e, &cx, w as usize, h as usize).unwrap_or_else(|| panic!("{}", e.effect)), e, Tick::ZERO, px_scale))
        .collect();
    check(&mut c, w, h, &px, ops, "masked Chroma Key → masked HSL Secondary → masked Tint");
}
