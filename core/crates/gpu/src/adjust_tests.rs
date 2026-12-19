//! GPU-vs-CPU parity of adjustment layers (backdrop layers, `adjust.rs`): the CPU plan executor
//! is the reference, with the compositor's criterion (p99 of the per-pixel max 8-bit channel
//! difference ≤ 6, mean < 1.5, away from layer outlines).

use super::blend_tests::{device, interior, ramp_layer, stats8, yuv_frame};
use super::*;
use assembly_geom::{Affine, Vec2};
use assembly_project::{ParamValue, find_effect};
use assembly_render::effects::FxCtx;
use assembly_render::gpufx::FxOp;
use assembly_render::plan::{LayerFx, execute_cpu};
use assembly_time::Tick;

fn ops(list: &[(&str, &[(&str, f64)])], w: usize, h: usize) -> Vec<FxOp> {
    let cx = FxCtx {
        t: Tick::ZERO,
        px_scale: 1.0,
        seconds: 0.0,
        timecode: "",
        clip_name: "",
        project: None,
        env: None,
        working: assembly_color::WorkingSpace::Rec709,
        unclamped: false,
    };
    list.iter()
        .map(|(id, params)| {
            let mut e = find_effect(id).unwrap_or_else(|| panic!("{id}")).instance();
            for (k, v) in *params {
                e.params.get_mut(*k).unwrap_or_else(|| panic!("{id}.{k}")).value = ParamValue::Float(*v);
            }
            FxOp::eval(&e, &cx, w, h).unwrap_or_else(|| panic!("{id} has a GPU op"))
        })
        .collect()
}

fn adjustment(w: usize, h: usize, ops: Vec<FxOp>, opacity: f32, blend: Blend) -> PlanLayer {
    let fx = LayerFx { size: (w as u32, h as u32), decimation: 1, ops, unclamped: false, backdrop: true };
    PlanLayer { fx: Some(Arc::new(fx)), ..PlanLayer::new(Arc::new(VideoFrame::rgba_f32(1, 1, vec![0.0; 4])), Affine::IDENTITY, opacity, blend) }
}

fn grade(w: usize, h: usize) -> Vec<FxOp> {
    ops(&[("brightness_contrast", &[("brightness", 10.0), ("contrast", 30.0)]), ("gaussian_blur", &[("blurriness", 5.0)]), ("tint", &[("amount", 35.0)])], w, h)
}

fn check(c: &mut GpuCompositor, plan: &FramePlan, what: &str) {
    let cpu = execute_cpu(plan).over_black_rgba8();
    c.composite(plan);
    let (_, _, gpu) = c.read_output().expect("readback");
    let (p99, mean, max) = stats8(&cpu, &gpu, &interior(plan));
    eprintln!("{what}: interior 8-bit p99 {p99} mean {mean:.3} max {max}");
    assert!(p99 <= 6 && mean < 1.5, "{what}: p99 {p99}, mean {mean}");
}

/// Footage, a placed clip, an adjustment layer (several opacities and blend modes), a clip above
/// and a second adjustment layer on top: the GPU matches the CPU plan.
#[test]
fn gpu_adjustment_layers_match_cpu_plan() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut c = GpuCompositor::new(&dev, &q);
    let (w, h) = (320usize, 180usize);
    for (opacity, mode) in [(1.0, Blend::Normal), (0.6, Blend::Normal), (0.8, Blend::Screen), (1.0, Blend::Multiply), (0.7, Blend::Overlay)] {
        let plan = FramePlan::Layers {
            width: w,
            height: h,
            layers: vec![
                PlanLayer::new(yuv_frame(640, 360), Affine::scale(0.5, 0.5), 1.0, Blend::Normal),
                PlanLayer::new(
                    ramp_layer(160, 120, 1),
                    Affine::motion(Vec2::new(120.0, 80.0), Vec2::new(0.8, 0.8), 12.0, Vec2::new(80.0, 60.0)),
                    0.9,
                    Blend::Normal,
                ),
                adjustment(w, h, grade(w, h), opacity, mode),
                PlanLayer::new(ramp_layer(160, 120, 2), Affine::translate(200.0, 30.0), 0.8, Blend::Normal),
                adjustment(w, h, ops(&[("black_white", &[])], w, h), 0.5, Blend::Normal),
            ],
        };
        check(&mut c, &plan, &format!("{mode:?} at {opacity}"));
    }
}

/// An adjustment layer with nothing under it (its effects on a transparent canvas) and one
/// without effects (the composite drawn over itself) match too.
#[test]
fn gpu_adjustment_layer_edge_cases_match_cpu() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut c = GpuCompositor::new(&dev, &q);
    let (w, h) = (200usize, 150usize);
    let first = FramePlan::Layers {
        width: w,
        height: h,
        layers: vec![
            adjustment(w, h, ops(&[("invert", &[])], w, h), 1.0, Blend::Normal),
            PlanLayer::new(ramp_layer(100, 80, 0), Affine::translate(40.0, 30.0), 1.0, Blend::Normal),
        ],
    };
    check(&mut c, &first, "adjustment at the bottom");
    let empty = FramePlan::Layers {
        width: w,
        height: h,
        layers: vec![PlanLayer::new(yuv_frame(200, 150), Affine::IDENTITY, 1.0, Blend::Normal), adjustment(w, h, Vec::new(), 0.8, Blend::Screen)],
    };
    check(&mut c, &empty, "adjustment without effects");
}

/// Without an effect stage the compositor reads the composite back and runs the adjustment
/// layer's effects on the CPU: the picture is the same.
#[test]
fn adjustment_layers_fall_back_to_the_cpu_without_a_stage() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let (w, h) = (200usize, 150usize);
    let plan = FramePlan::Layers {
        width: w,
        height: h,
        layers: vec![
            PlanLayer::new(yuv_frame(200, 150), Affine::IDENTITY, 1.0, Blend::Normal),
            adjustment(w, h, grade(w, h), 0.8, Blend::Screen),
            PlanLayer::new(ramp_layer(100, 80, 0), Affine::translate(40.0, 30.0), 0.7, Blend::Normal),
            adjustment(w, h, ops(&[("invert", &[])], w, h), 0.5, Blend::Normal),
        ],
    };
    for stage in [true, false] {
        let mut c = GpuCompositor::new(&dev, &q);
        if !stage {
            c.fx = None;
        }
        check(&mut c, &plan, &format!("effect stage {stage}"));
    }
}
