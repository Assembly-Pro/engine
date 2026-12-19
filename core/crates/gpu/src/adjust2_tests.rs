//! GPU-vs-CPU parity of the adjust2 lane: adjustment layers with effect masks, opacity masks and a
//! Motion region ([`FxOp::Region`]), and adjustment layers in managed plans (HDR / wide gamut,
//! Composite in Linear Color off).
//!
//! References: `FxOp::apply` for the region op alone (float working image), `execute_cpu` for
//! plain plans (compositor criterion: interior 8-bit p99 ≤ 6, mean < 1.5) and `execute_managed`
//! for managed plans (the `seqcolor_tests` criteria: Display 8-bit p99 ≤ 1, float relative p99 ≤
//! 0.005).

use super::is_backdrop;
use crate::blend_tests::{device, interior, ramp_layer, stats8, yuv_frame};
use crate::*;
use assembly_color::{ColorPipeline, WorkingSpace};
use assembly_geom::{Affine, Vec2};
use assembly_project::{Mask, MaskMode, MaskPath, ParamValue, find_effect};
use assembly_render::effects::FxCtx;
use assembly_render::gpufx::FxOp;
use assembly_render::mask::{masked_op, prepare};
use assembly_render::plan::{LayerFx, execute_cpu};
use assembly_render::plan_color::{ManagedPlan, PlanOutput, execute_managed};
use assembly_time::Tick;

const W: usize = 320;
const H: usize = 180;

fn op(id: &str, params: &[(&str, f64)], masks: &[Mask]) -> FxOp {
    let cx = FxCtx {
        t: Tick::ZERO,
        px_scale: 1.0,
        seconds: 0.0,
        timecode: "",
        clip_name: "",
        project: None,
        env: None,
        working: WorkingSpace::Rec709,
        unclamped: false,
    };
    let mut e = find_effect(id).unwrap_or_else(|| panic!("{id}")).instance();
    for (k, v) in params {
        e.params.get_mut(*k).unwrap_or_else(|| panic!("{id}.{k}")).value = ParamValue::Float(*v);
    }
    e.masks = masks.to_vec();
    masked_op(FxOp::eval(&e, &cx, W, H).unwrap_or_else(|| panic!("{id} has a GPU op")), &e, Tick::ZERO, 1.0)
}

fn mask(path: MaskPath, feather: f64, inverted: bool) -> Mask {
    let mut m = Mask::new("m", path);
    m.feather.value = ParamValue::Float(feather);
    m.inverted = inverted;
    m.mode = MaskMode::Add;
    m
}

fn adjustment(ops: Vec<FxOp>, opacity: f32, blend: Blend) -> PlanLayer {
    let fx = LayerFx { size: (W as u32, H as u32), decimation: 1, ops, unclamped: false, backdrop: true };
    PlanLayer { fx: Some(Arc::new(fx)), ..PlanLayer::new(Arc::new(VideoFrame::rgba_f32(1, 1, vec![0.0; 4])), Affine::IDENTITY, opacity, blend) }
}

/// Motion regions as `adjustment_region_map` builds them: (frame size, map to output pixels).
fn regions() -> Vec<(&'static str, (usize, usize), Affine)> {
    let centred = |s: f64, rot: f64, pos: Vec2| Affine::motion(pos, Vec2::new(s, s), rot, Vec2::new(W as f64 / 2.0, H as f64 / 2.0));
    let c = Vec2::new(W as f64 / 2.0, H as f64 / 2.0);
    vec![
        ("scaled 50 %", (W, H), centred(0.5, 0.0, c)),
        ("scaled 20 % (mip path)", (W, H), centred(0.2, 0.0, c)),
        ("scaled 130 %", (W, H), centred(1.3, 0.0, c)),
        ("moved + rotated 17°", (W, H), centred(0.6, 17.0, Vec2::new(200.5, 70.25))),
        ("moved by a fraction", (W, H), Affine::translate(-40.3, 25.7)),
        ("smaller frame", (200, 100), Affine::IDENTITY),
        ("odd frame, 30 %", (171, 97), Affine::translate(20.0, 10.0).then_apply(&Affine::scale(0.3, 0.3))),
    ]
}

/// The region op alone on a float working image: GPU vs `FxOp::apply`, edges included.
#[test]
fn region_op_matches_cpu() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut c = GpuCompositor::new(&dev, &q);
    if c.fx.is_none() {
        eprintln!("no effect stage; skipping");
        return;
    }
    let frame = ramp_layer(W as u32, H as u32, 3);
    let base = assembly_render::Image { w: W, h: H, px: frame.to_linear_f32() };
    for (name, size, m) in regions() {
        let rop = FxOp::Region { size, m };
        assert!(rop.gpu_ok(), "{name}");
        let fx = LayerFx { size: (W as u32, H as u32), decimation: 1, ops: vec![rop.clone()], unclamped: false, backdrop: false };
        let (_, _, gpu) = c.effect_image(&frame, &fx).expect("effect stage");
        let mut cpu = base.clone();
        rop.apply(&mut cpu);
        let max = cpu.px.iter().zip(&gpu).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        let covered = cpu.px.chunks(4).filter(|p| p[3] > 0.0).count();
        eprintln!("{name}: max abs diff {max:e}, {covered} covered pixels");
        assert!(max < 2e-3, "{name}: max abs diff {max}");
        assert!(covered > 0 && covered < W * H, "{name}: the region restricts the picture");
    }
}

fn under() -> Vec<PlanLayer> {
    vec![
        PlanLayer::new(yuv_frame(640, 360), Affine::scale(0.5, 0.5), 1.0, Blend::Normal),
        PlanLayer::new(ramp_layer(160, 120, 1), Affine::motion(Vec2::new(120.0, 80.0), Vec2::new(0.8, 0.8), 12.0, Vec2::new(80.0, 60.0)), 0.9, Blend::Normal),
    ]
}

/// Masked effects, opacity masks and Motion regions on adjustment layers (several opacities and
/// blend modes, a clip above): the GPU matches the CPU plan.
#[test]
fn masked_and_moved_adjustment_layers_match_cpu_plan() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut c = GpuCompositor::new(&dev, &q);
    let ellipse = MaskPath::ellipse(Vec2::new(150.0, 90.0), Vec2::new(90.0, 55.0));
    let masked = vec![
        op("brightness_contrast", &[("brightness", 10.0), ("contrast", 30.0)], &[mask(ellipse.clone(), 16.0, false)]),
        op("gaussian_blur", &[("blurriness", 5.0)], &[mask(MaskPath::rect(100.0, 40.0, 300.0, 150.0), 0.0, true)]),
        op("tint", &[("amount", 35.0)], &[]),
    ];
    let opacity_masks = FxOp::OpacityMasks { masks: prepare(&[mask(MaskPath::rect(20.0, 10.0, 260.0, 170.0), 8.0, false)], Tick::ZERO, 1.0) };
    let mut cases: Vec<(String, Vec<FxOp>)> = vec![("masked effects".into(), masked.clone()), ("opacity masks".into(), vec![opacity_masks.clone()])];
    for (name, size, m) in regions() {
        cases.push((name.into(), vec![op("invert", &[], &[]), FxOp::Region { size, m }]));
    }
    let (_, size, m) = regions()[3];
    cases.push(("everything".into(), masked.into_iter().chain([opacity_masks, FxOp::Region { size, m }]).collect()));
    for (name, ops) in cases {
        for (opacity, mode) in [(1.0, Blend::Normal), (0.6, Blend::Normal), (0.8, Blend::Screen), (0.7, Blend::Overlay), (0.9, Blend::Multiply)] {
            let mut layers = under();
            layers.push(adjustment(ops.clone(), opacity, mode));
            layers.push(PlanLayer::new(ramp_layer(80, 60, 2), Affine::translate(220.0, 20.0), 0.8, Blend::Normal));
            let plan = FramePlan::Layers { width: W, height: H, layers };
            let cpu = execute_cpu(&plan).over_black_rgba8();
            c.composite(&plan);
            let (_, _, gpu) = c.read_output().expect("readback");
            let (p99, mean, max) = stats8(&cpu, &gpu, &interior(&plan));
            eprintln!("{name}, {mode:?} at {opacity}: interior 8-bit p99 {p99} mean {mean:.3} max {max}");
            assert!(p99 <= 6 && mean < 1.5, "{name}, {mode:?} at {opacity}: p99 {p99}, mean {mean}");
        }
    }
}

/// A premultiplied float frame from a straight-colour function of (x, y).
fn float_frame(w: u32, h: u32, f: impl Fn(u32, u32) -> [f32; 4]) -> Arc<VideoFrame> {
    let px = (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).flat_map(|(x, y)| {
        let c = f(x, y);
        [c[0] * c[3], c[1] * c[3], c[2] * c[3], c[3]]
    });
    Arc::new(VideoFrame::rgba_f32(w, h, px.collect()))
}

/// Footage, an HDR layer (highlights to 6× reference white), a Multiply patch, then an adjustment
/// layer and a half-transparent layer above it.
fn managed(color: ColorPipeline, linear: bool, output: PlanOutput, adj: PlanLayer) -> ManagedPlan {
    let hdr = float_frame(160, 90, |x, y| {
        let k = x as f32 / 159.0;
        [6.0 * k * k, 0.4 + 2.0 * k * (y as f32 / 89.0), 0.2 + 0.5 * (1.0 - k), 1.0]
    });
    let patch = float_frame(64, 48, |x, _| [0.05, 0.9, 0.1 + x as f32 / 128.0, 1.0]);
    let layers = vec![
        PlanLayer::new(yuv_frame(640, 360), Affine::scale(0.5, 0.5), 1.0, Blend::Normal),
        PlanLayer::new(hdr, Affine::translate(-4.0, -4.0).then_apply(&Affine::scale(1.2, 1.2)), 0.7, Blend::Normal),
        PlanLayer::new(patch, Affine::translate(30.0, 20.0), 0.8, Blend::Multiply),
        adj,
        PlanLayer::new(float_frame(100, 40, |_, _| [0.3, 0.6, 0.9, 0.6]), Affine::translate(150.0, 10.0), 0.9, Blend::Normal),
    ];
    ManagedPlan { width: W, height: H, layers, color, linear, output, overlay: Vec::new() }
}

/// (99th percentile, max).
fn stats(mut d: Vec<f32>) -> (f32, f32) {
    d.sort_by(f32::total_cmp);
    (d[d.len() * 99 / 100], d.last().copied().unwrap_or(0.0))
}

/// Pixels at least [`BLUR_MARGIN`] px away from every non-adjustment layer's outline (the CPU
/// resampler fades an edge over one more pixel than the GPU quad; an adjustment layer's blur then
/// spreads that edge difference, amplified by HDR highlights, over its radius).
fn interior_managed(m: &ManagedPlan) -> Vec<bool> {
    let layers = m.layers.iter().filter(|l| !is_backdrop(l)).cloned().collect();
    let keep = interior(&FramePlan::Layers { width: m.width, height: m.height, layers });
    let r = BLUR_MARGIN as isize;
    (0..m.width * m.height)
        .map(|i| {
            let (x, y) = ((i % m.width) as isize, (i / m.width) as isize);
            (-r..=r).all(|dy| {
                (-r..=r).all(|dx| {
                    let (px, py) = (x + dx, y + dy);
                    px < 0 || py < 0 || px >= m.width as isize || py >= m.height as isize || keep[py as usize * m.width + px as usize]
                })
            })
        })
        .collect()
}

/// Larger than the test grade's blur radius.
const BLUR_MARGIN: usize = 10;

/// GPU vs `execute_managed` for one plan, away from layer outlines (Display: 8-bit p99 ≤ 1, max ≤
/// 6 (Multiply: p99 ≤ 2, max ≤ 16), except Dissolve, whose per-pixel coin flips can land differently on edge values; Working:
/// relative float p99 ≤ 0.005, max ≤ 0.02). Whole-image p99 is reported too.
fn check_managed(c: &mut GpuCompositor, m: ManagedPlan, what: &str) {
    let cpu = execute_managed(&m);
    let keep = interior_managed(&m);
    let dissolve = m.layers.iter().any(|l| is_backdrop(l) && l.blend == Blend::Dissolve);
    let m_reads_destination = m.layers.iter().any(|l| is_backdrop(l) && l.blend == Blend::Multiply);
    let output = m.output;
    let fp = FramePlan::Managed(Box::new(m));
    let prepared = crate::prepare(&fp);
    c.composite_prepared(&fp, Some(&prepared));
    let d: Vec<f32> = if output == PlanOutput::Display {
        let (_, _, gpu) = c.read_output().expect("readback");
        let want = cpu.over_black_rgba8();
        want.chunks(4).zip(gpu.chunks(4)).map(|(a, b)| (0..4).map(|k| (a[k] as f32 - b[k] as f32).abs()).fold(0.0, f32::max)).collect()
    } else {
        let (_, _, gpu) = c.read_output_f32().expect("float readback");
        cpu.px.chunks(4).zip(gpu.chunks(4)).map(|(a, b)| (0..4).map(|k| (a[k] - b[k]).abs() / a[k].abs().max(1.0)).fold(0.0, f32::max)).collect()
    };
    let (all_p99, all_max) = stats(d.clone());
    let (p99, max) = stats(d.into_iter().zip(&keep).filter(|(_, k)| **k).map(|(v, _)| v).collect());
    eprintln!("{what}: interior p99 {p99} max {max} (whole image p99 {all_p99} max {all_max})");
    // (Multiply over a near-black channel: the half-float accumulator under the adjustment layer
    // decides a few levels; the effect-stage-off path, which composites on the CPU, shows the same)
    let reads = m_reads_destination;
    let (p99_tol, max_tol) = match (output, dissolve, reads) {
        (PlanOutput::Display, true, _) => (1.0, 255.0),
        (PlanOutput::Display, false, true) => (2.0, 16.0),
        (PlanOutput::Display, false, false) => (1.0, 6.0),
        (_, true, _) => (0.005, f32::MAX),
        _ => (0.005, 0.02),
    };
    assert!(p99 <= p99_tol && max <= max_tol, "{what}: interior p99 {p99}, max {max}");
}

fn settings() -> Vec<(&'static str, ColorPipeline, bool)> {
    let p = |working, wide_gamut| ColorPipeline { working, wide_gamut, auto_tone_map: true };
    vec![
        ("rec2100-pq", p(WorkingSpace::Rec2100Pq, false), true),
        ("rec2100-hlg", p(WorkingSpace::Rec2100Hlg, false), true),
        ("rec709-wide", p(WorkingSpace::Rec709, true), true),
        ("rec709-gamma", ColorPipeline::REC709, false),
        ("rec2100-hlg-gamma", p(WorkingSpace::Rec2100Hlg, false), false),
    ]
}

fn managed_adjustments() -> Vec<(&'static str, PlanLayer)> {
    let grade = || {
        vec![
            op("brightness_contrast", &[("brightness", 10.0), ("contrast", 30.0)], &[]),
            op("gaussian_blur", &[("blurriness", 4.0)], &[]),
            op("tint", &[("amount", 35.0)], &[]),
        ]
    };
    let (_, size, m) = regions()[3];
    let masked = vec![op("invert", &[], &[mask(MaskPath::ellipse(Vec2::new(150.0, 90.0), Vec2::new(90.0, 55.0)), 12.0, false)]), FxOp::Region { size, m }];
    vec![
        ("grade, Normal", adjustment(grade(), 1.0, Blend::Normal)),
        ("grade, Normal 60 %", adjustment(grade(), 0.6, Blend::Normal)),
        ("grade, Screen 80 %", adjustment(grade(), 0.8, Blend::Screen)),
        ("grade, Dissolve 70 %", adjustment(grade(), 0.7, Blend::Dissolve)),
        ("masked + region, Normal", adjustment(masked.clone(), 1.0, Blend::Normal)),
        ("masked + region, Multiply 90 %", adjustment(masked, 0.9, Blend::Multiply)),
    ]
}

/// Adjustment layers in every managed setting (both outputs; with and without an effect stage):
/// the GPU matches `execute_managed`, which matches `render_sequence` (render crate's
/// `adjustment_layers_in_managed_sequences_plan_as_layers`).
#[test]
fn adjustment_layers_in_managed_plans_match_cpu() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    for stage in [true, false] {
        let mut c = GpuCompositor::new(&dev, &q);
        if !stage {
            c.fx = None;
        }
        for (name, color, linear) in settings() {
            for (adj_name, adj) in managed_adjustments() {
                for output in [PlanOutput::Display, PlanOutput::Working] {
                    let what = format!("{name} {output:?} {adj_name} (effect stage {stage})");
                    check_managed(&mut c, managed(color, linear, output, adj.clone()), &what);
                }
            }
        }
    }
}
