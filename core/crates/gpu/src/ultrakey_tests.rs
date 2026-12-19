//! GPU-vs-CPU parity of Chroma Key (`assembly_render::vfx::UltraKey::apply` is the reference),
//! with `fx_tests`' tolerances: the working image read back as f32 from a half-float-exact source
//! must match to [`EXACT`] (relative) per value; at most [`FLIPS`] of the values may be off by
//! more than 0.02. Colour Correction goes through HSL, whose saturation is singular next to white
//! (`d / (2 − max − min)`): a white pixel the source draw leaves one ulp off grey turns into a
//! saturated colour on either side. With it on, at most [`CC_OFF`] of the values may differ by more
//! than [`EXACT`].

use super::blend_tests::{device, f16_to_f32};
use super::*;
use assembly_geom::Affine;
use assembly_project::{EffectInstance, ParamValue, find_effect};
use assembly_render::effects::FxCtx;
use assembly_render::gpufx::FxOp;
use assembly_render::plan::LayerFx;
use assembly_time::Tick;

const EXACT: f32 = 1e-4;
const FLIPS: f64 = 0.002;
const CC_OFF: f64 = 0.002;

fn cx(px_scale: f32, unclamped: bool) -> FxCtx<'static> {
    FxCtx {
        t: Tick::ZERO,
        px_scale,
        seconds: 0.0,
        timecode: "",
        clip_name: "",
        project: None,
        env: None,
        working: assembly_color::WorkingSpace::Rec709,
        unclamped,
    }
}

fn ultra(params: &[(&str, ParamValue)]) -> EffectInstance {
    let mut e = find_effect("chroma_key").map(|d| d.instance()).unwrap_or_else(|| panic!("chroma_key"));
    for (k, v) in params {
        e.params.get_mut(*k).unwrap_or_else(|| panic!("ultra_key.{k}")).value = v.clone();
    }
    e
}

fn fl(v: f64) -> ParamValue {
    ParamValue::Float(v)
}
fn ch(v: u32) -> ParamValue {
    ParamValue::Choice(v)
}

fn half(v: f32) -> f32 {
    f16_to_f32(f32_to_f16(v))
}

/// A green screen (with uneven lighting and some blue / red cast) behind a foreground: a skin-ish
/// disc, a grey ramp, spill on the disc's edge, a blue-screen corner, super-whites, and alpha
/// 1 / partial / 0 bands. Linear premultiplied, every value half-float exact.
fn screen(w: u32, h: u32) -> Vec<f32> {
    let mut px = Vec::with_capacity((w * h * 4) as usize);
    let (fw, fh) = (w as f32, h as f32);
    for y in 0..h {
        for x in 0..w {
            let (u, v) = (x as f32 / (fw - 1.0), y as f32 / (fh - 1.0));
            let d = ((u - 0.45) * fw / fh).hypot(v - 0.5);
            let shade = 0.7 + 0.3 * ((x * 7 + y * 13) % 17) as f32 / 16.0;
            let enc = if d < 0.25 {
                // foreground disc, green spill towards its rim
                let spill = ((d - 0.17) / 0.08).clamp(0.0, 1.0) * 0.35;
                [0.85 - spill * 0.5, 0.62 + spill, 0.5 - spill * 0.3]
            } else if u > 0.85 && v < 0.3 {
                [0.1, 0.2 + 0.1 * v, 0.85 * shade]
            } else if x % 13 == 0 {
                [v, v, v]
            } else if y % 17 == 0 {
                [1.0, 1.0, 1.0]
            } else {
                [0.15 + 0.2 * u, 0.75 * shade, 0.25 + 0.2 * v]
            };
            let mut c = enc.map(assembly_color::srgb_to_linear);
            if x % 23 == 5 {
                c = c.map(|q| q * 1.5);
            }
            let a = match y % 9 {
                0 => 0.0,
                1 => 0.5 + 0.4 * u,
                2 => 0.25,
                _ => 1.0,
            };
            px.extend_from_slice(&[c[0] * a, c[1] * a, c[2] * a, a].map(half));
        }
    }
    px
}

/// Max relative |cpu − gpu| (finite values required) and the share off by more than `flip`.
fn compare(cpu: &[f32], gpu: &[f32], flip: f32) -> (f32, f64) {
    assert_eq!(cpu.len(), gpu.len());
    let mut worst = 0f32;
    let mut flips = 0usize;
    for (a, b) in cpu.iter().zip(gpu) {
        assert!(b.is_finite(), "non-finite GPU value");
        let d = (a - b).abs() / (1.0 + a.abs());
        if d > flip {
            flips += 1;
        } else {
            worst = worst.max(d);
        }
    }
    (worst, flips as f64 / cpu.len() as f64)
}

/// Output modes, settings presets, matte cleanup (integer and fractional radii), spill and
/// colour correction, other key colours.
fn cases() -> Vec<(Vec<(&'static str, ParamValue)>, f32)> {
    let green = ParamValue::Color([0.15, 0.75, 0.3, 1.0]);
    vec![
        (vec![], 1.0),
        (vec![("output", ch(1))], 1.0),
        (vec![("output", ch(2))], 1.0),
        (vec![("setting", ch(1))], 1.0),
        (vec![("setting", ch(2)), ("key_color", green.clone())], 1.0),
        (
            vec![
                ("setting", ch(3)),
                ("transparency", fl(80.0)),
                ("highlight", fl(60.0)),
                ("shadow", fl(10.0)),
                ("tolerance", fl(20.0)),
                ("pedestal", fl(40.0)),
            ],
            1.0,
        ),
        // Choke 30 % = 1.2 px (fractional), Soften 50 % = 2 px (integer)
        (vec![("key_color", green.clone()), ("choke", fl(30.0))], 1.0),
        (vec![("key_color", green.clone()), ("soften", fl(50.0))], 1.0),
        (vec![("key_color", green.clone()), ("choke", fl(65.0)), ("soften", fl(37.0)), ("output", ch(1))], 1.0),
        (vec![("key_color", green.clone()), ("choke", fl(100.0)), ("soften", fl(100.0))], 0.5),
        (vec![("contrast", fl(60.0)), ("mid_point", fl(30.0)), ("soften", fl(20.0))], 1.0),
        // spill
        (vec![("key_color", green.clone()), ("spill", fl(0.0)), ("desaturate", fl(0.0))], 1.0),
        (vec![("key_color", green.clone()), ("spill", fl(100.0)), ("range", fl(0.0)), ("spill_luma", fl(100.0))], 1.0),
        (vec![("key_color", green.clone()), ("spill", fl(100.0)), ("range", fl(100.0)), ("spill_luma", fl(0.0)), ("desaturate", fl(50.0))], 1.0),
        (vec![("key_color", green.clone()), ("spill", fl(70.0)), ("output", ch(2))], 1.0),
        // colour correction
        (vec![("key_color", green.clone()), ("cc_saturation", fl(140.0)), ("cc_hue", fl(-35.0)), ("cc_luminance", fl(80.0))], 1.0),
        (vec![("cc_hue", fl(170.0)), ("cc_saturation", fl(0.0)), ("output", ch(2))], 1.0),
        // blue and red keys (other dominant channels)
        (vec![("key_color", ParamValue::Color([0.1, 0.25, 0.85, 1.0])), ("spill", fl(80.0)), ("choke", fl(20.0))], 1.0),
        (vec![("key_color", ParamValue::Color([0.85, 0.2, 0.15, 1.0])), ("spill", fl(80.0))], 1.0),
    ]
}

/// Every case on the GPU against the CPU effect, clipped and float SDR (Chroma Key clips either way).
#[test]
fn ultra_key_matches_cpu() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut c = GpuCompositor::new(&dev, &q);
    let (w, h) = (83u32, 47u32);
    let px = screen(w, h);
    let frame = VideoFrame::rgba_f32(w, h, px.clone());
    let mut failures = Vec::new();
    for unclamped in [false, true] {
        for (params, px_scale) in cases() {
            let e = ultra(&params);
            let ctx = cx(px_scale, unclamped);
            let op = FxOp::eval(&e, &ctx, w as usize, h as usize).unwrap_or_else(|| panic!("{params:?}: no GPU op"));
            assert!(matches!(op, FxOp::UltraKey(_)) && op.gpu_ok(), "{params:?}: not GPU-capable");
            // the op is the effect: `effects::apply` (the CPU render) gives the same bytes
            let mut cpu = assembly_render::Image { w: w as usize, h: h as usize, px: px.clone() };
            assembly_render::effects::apply(&mut cpu, &e, &ctx);
            let mut via_op = assembly_render::Image { w: w as usize, h: h as usize, px: px.clone() };
            op.apply_with(&mut via_op, unclamped);
            assert_eq!(cpu.px, via_op.px, "{params:?}: FxOp::apply is the effect");
            let fx = LayerFx { size: (w, h), decimation: 1, ops: vec![op], unclamped, backdrop: false };
            let (_, _, gpu) = c.effect_image(&frame, &fx).expect("effect image");
            let cc = op_cc(&op_of(&e, &ctx, w, h));
            let (worst, flips) = compare(&cpu.px, &gpu, if cc { EXACT } else { 0.02 });
            eprintln!("ultra_key {params:?} x{px_scale} unclamped={unclamped}: max rel diff {worst:.2e}, {:.3}% flipped", flips * 100.0);
            if worst > EXACT || flips > if cc { CC_OFF } else { FLIPS } {
                failures.push(format!("{params:?} x{px_scale} unclamped={unclamped}: {worst:.2e}, flips {flips:.4}"));
            }
        }
    }
    assert!(failures.is_empty(), "GPU Chroma Key differs from the CPU:\n{}", failures.join("\n"));
}

fn op_of(e: &EffectInstance, ctx: &FxCtx, w: u32, h: u32) -> Option<FxOp> {
    FxOp::eval(e, ctx, w as usize, h as usize)
}

fn op_cc(op: &Option<FxOp>) -> bool {
    matches!(op, Some(FxOp::UltraKey(k)) if k.cc)
}

/// The key keys: a sizeable share of the default case is transparent, the disc stays opaque.
#[test]
fn ultra_key_case_picture_is_keyed() {
    let (w, h) = (83usize, 47usize);
    let mut img = assembly_render::Image { w, h, px: screen(w as u32, h as u32) };
    let e = ultra(&[("key_color", ParamValue::Color([0.15, 0.75, 0.3, 1.0]))]);
    assembly_render::effects::apply(&mut img, &e, &cx(1.0, false));
    let clear = img.px.chunks_exact(4).filter(|p| p[3] < 0.05).count();
    assert!(clear > w * h / 4, "screen keyed out: {clear} of {}", w * h);
    assert!(img.get(37, 23)[3] > 0.95, "the foreground disc stays: {:?}", img.get(37, 23));
}

/// Hostile numbers keep the effect on the CPU.
#[test]
fn hostile_ultra_key_stays_on_cpu() {
    for (k, v) in [("transparency", f64::NAN), ("cc_hue", f64::INFINITY), ("contrast", f64::NAN)] {
        let op = FxOp::eval(&ultra(&[(k, fl(v))]), &cx(1.0, false), 16, 16);
        assert!(op.is_some_and(|o| !o.gpu_ok()), "{k} = {v}");
    }
    // a huge or non-finite cleanup radius is clamped like the CPU filter, so it stays GPU-able
    let op = FxOp::eval(&ultra(&[("choke", fl(1e30))]), &cx(1.0, false), 16, 16);
    assert!(op.is_some_and(|o| o.gpu_ok()));
}

/// Chroma Key at 1080p, CPU effect vs GPU op (composite + readback, which includes the transfer).
/// `cargo test -p assembly-gpu --release --lib ultra_key_1080p_timing -- --ignored --nocapture`.
#[test]
#[ignore]
fn ultra_key_1080p_timing() {
    let (w, h) = (1920u32, 1080u32);
    let px = screen(w, h);
    let n = 10;
    for (label, params) in [
        ("default", vec![("key_color", ParamValue::Color([0.15, 0.75, 0.3, 1.0]))]),
        ("choke+soften", vec![("key_color", ParamValue::Color([0.15, 0.75, 0.3, 1.0])), ("choke", fl(30.0)), ("soften", fl(50.0))]),
    ] {
        let e = ultra(&params);
        let cxv = cx(1.0, false);
        let mut img = assembly_render::Image { w: w as usize, h: h as usize, px: px.clone() };
        assembly_render::effects::apply(&mut img, &e, &cxv);
        let t0 = std::time::Instant::now();
        for _ in 0..n {
            let mut img = assembly_render::Image { w: w as usize, h: h as usize, px: px.clone() };
            assembly_render::effects::apply(&mut img, &e, &cxv);
        }
        println!("ultra_key {label} 1080p CPU: {:.2} ms/frame", t0.elapsed().as_secs_f64() * 1000.0 / n as f64);
        let Some(op) = FxOp::eval(&e, &cxv, w as usize, h as usize).filter(FxOp::gpu_ok) else {
            println!("ultra_key {label}: no GPU op");
            continue;
        };
        let Some((dev, q)) = device() else {
            println!("ultra_key 1080p GPU: no adapter, not measured");
            return;
        };
        let mut c = GpuCompositor::new(&dev, &q);
        let frame = Arc::new(VideoFrame::rgba_f32(w, h, px.clone()));
        let plan = FramePlan::Layers {
            width: w as usize,
            height: h as usize,
            layers: vec![PlanLayer {
                fx: Some(Arc::new(LayerFx { size: (w, h), decimation: 1, ops: vec![op], unclamped: false, backdrop: false })),
                ..PlanLayer::new(frame, Affine::IDENTITY, 1.0, Blend::Normal)
            }],
        };
        c.composite(&plan);
        let _ = c.read_output();
        let t0 = std::time::Instant::now();
        for _ in 0..n {
            c.composite(&plan);
            let _ = c.read_output();
        }
        println!("ultra_key {label} 1080p GPU (composite + readback): {:.2} ms/frame", t0.elapsed().as_secs_f64() * 1000.0 / n as f64);
    }
}
