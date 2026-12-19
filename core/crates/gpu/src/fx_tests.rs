//! GPU-vs-CPU parity of the effect stage (`assembly_render::gpufx::FxOp::apply` is the
//! reference).
//!
//! Tolerances:
//! - Exact checks ([`gpu_effects_match_cpu_exactly`]): the working image read back as f32 from a
//!   half-float-representable source (so the source draw is lossless) must match the CPU op to
//!   [`EXACT`] per value (f32 arithmetic and the GPU's `pow` / `sqrt` differ in the last bits).
//!   Step functions (Posterize, Color Pass, Leave Color and Change to Color keys, Extract) may
//!   flip a pixel that lands on a threshold; at most [`FLIPS`] of the values may differ by more.
//! - Composited plans ([`gpu_effect_layers_match_cpu_plan`]): the compositor's criterion (p99 of
//!   the per-pixel max 8-bit channel difference ≤ 6, mean < 1.5) away from layer outlines, as for
//!   the blend modes.

use super::blend_tests::{device, interior, ramp_layer, stats8, yuv_frame};
use super::*;
use assembly_geom::{Affine, Vec2};
use assembly_project::{EffectInstance, ParamValue, find_effect};
use assembly_render::effects::FxCtx;
use assembly_render::gpufx::FxOp;
use assembly_render::plan::{LayerFx, execute_cpu};
use assembly_time::Tick;

const EXACT: f32 = 1e-4;
const FLIPS: f64 = 0.01;

fn cx(t: Tick, px_scale: f32) -> FxCtx<'static> {
    FxCtx { t, px_scale, seconds: 0.0, timecode: "", clip_name: "", project: None, env: None, working: assembly_color::WorkingSpace::Rec709, unclamped: false }
}

fn effect(id: &str, params: &[(&str, ParamValue)]) -> EffectInstance {
    let mut e = find_effect(id).unwrap_or_else(|| panic!("{id}")).instance();
    for (k, v) in params {
        e.params.get_mut(*k).unwrap_or_else(|| panic!("{id}.{k}")).value = v.clone();
    }
    e
}

fn fl(v: f64) -> ParamValue {
    ParamValue::Float(v)
}
fn col(r: f32, g: f32, b: f32) -> ParamValue {
    ParamValue::Color([r, g, b, 1.0])
}
fn pt(x: f64, y: f64) -> ParamValue {
    ParamValue::Vec2(Vec2::new(x, y))
}

fn half(v: f32) -> f32 {
    super::blend_tests::f16_to_f32(f32_to_f16(v))
}

/// Linear premultiplied test picture, every value representable in half floats: hue sweep along
/// x, lightness along y, a grey ramp, black and white columns, super-whites (up to 1.6), and
/// alpha 1 / partial / 0 bands.
fn picture(w: u32, h: u32) -> Vec<f32> {
    let mut px = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let fx = x as f32 / (w - 1) as f32;
            let fy = y as f32 / (h - 1) as f32;
            let c = match x % 11 {
                0 => [0.0, 0.0, 0.0],
                1 => [1.0, 1.0, 1.0],
                2 => [fy, fy, fy],
                3 => [1.6 * fy, 1.2 * fy, 0.3],
                _ => {
                    let rgb = assembly_color::hsl_to_rgb(fx, 0.25 + 0.75 * ((y % 5) as f32 / 4.0), 0.1 + 0.8 * fy);
                    rgb.map(assembly_color::srgb_to_linear)
                }
            };
            let a = match y % 7 {
                0 => 0.0,
                1 | 2 => 0.5 + 0.4 * fx,
                3 => 0.25,
                _ => 1.0,
            };
            px.extend_from_slice(&[c[0] * a, c[1] * a, c[2] * a, a].map(half));
        }
    }
    px
}

/// Max |cpu − gpu| (finite values required) and the share of values off by more than 0.02.
fn compare(cpu: &[f32], gpu: &[f32]) -> (f32, f64) {
    assert_eq!(cpu.len(), gpu.len());
    let mut worst = 0f32;
    let mut flips = 0usize;
    for (a, b) in cpu.iter().zip(gpu) {
        assert!(b.is_finite(), "non-finite GPU value");
        let d = (a - b).abs() / (1.0 + a.abs());
        if d > 0.02 {
            flips += 1;
        } else {
            worst = worst.max(d);
        }
    }
    (worst, flips as f64 / cpu.len() as f64)
}

/// Effect cases: (effect id, parameters, whether a threshold may flip pixels).
fn cases() -> Vec<(&'static str, Vec<(&'static str, ParamValue)>, bool)> {
    vec![
        ("brightness_contrast", vec![("brightness", fl(30.0)), ("contrast", fl(40.0))], false),
        ("brightness_contrast", vec![("brightness", fl(-100.0)), ("contrast", fl(-100.0))], false),
        ("brightness_contrast", vec![("brightness", fl(100.0)), ("contrast", fl(100.0))], false),
        ("brightness_contrast", vec![("brightness", fl(-20.0)), ("contrast", fl(900.0))], false),
        ("proc_amp", vec![("brightness", fl(10.0)), ("contrast", fl(130.0)), ("hue", fl(200.0)), ("saturation", fl(150.0))], false),
        ("proc_amp", vec![("hue", fl(-400.0)), ("saturation", fl(0.0))], false),
        ("proc_amp", vec![("saturation", fl(0.0)), ("split_screen", ParamValue::Bool(true)), ("split_percent", fl(37.0))], false),
        ("color_balance_hls", vec![("hue", fl(90.0)), ("lightness", fl(-30.0)), ("saturation", fl(50.0))], false),
        ("color_balance_hls", vec![("lightness", fl(100.0)), ("saturation", fl(-100.0))], false),
        ("tint", vec![], false),
        ("tint", vec![("black", col(0.2, 0.1, 0.5)), ("white", col(1.0, 0.9, 0.3)), ("amount", fl(60.0))], false),
        ("black_white", vec![], false),
        ("color_balance", vec![("shadow_r", fl(50.0)), ("mid_g", fl(-40.0)), ("hi_b", fl(80.0)), ("shadow_b", fl(-100.0)), ("hi_r", fl(100.0))], false),
        ("color_balance", vec![("mid_r", fl(70.0)), ("hi_g", fl(-60.0)), ("preserve", ParamValue::Bool(true))], false),
        ("leave_color", vec![("amount", fl(80.0)), ("tolerance", fl(20.0)), ("softness", fl(30.0))], true),
        ("leave_color", vec![("amount", fl(100.0)), ("color", col(0.1, 0.8, 0.2)), ("tolerance", fl(0.0)), ("softness", fl(0.0))], true),
        ("change_to_color", vec![], true),
        ("change_to_color", vec![("hue_tol", fl(30.0)), ("softness", fl(10.0)), ("to", col(0.9, 0.9, 0.1))], true),
        (
            "change_to_color",
            vec![("hue_tol", fl(30.0)), ("change", ParamValue::Choice(2)), ("change_by", ParamValue::Choice(1)), ("to", col(0.2, 0.3, 0.9))],
            true,
        ),
        ("change_to_color", vec![("hue_tol", fl(40.0)), ("change", ParamValue::Choice(3)), ("light_tol", fl(20.0)), ("sat_tol", fl(80.0))], true),
        ("change_to_color", vec![("hue_tol", fl(25.0)), ("change", ParamValue::Choice(1)), ("view_matte", ParamValue::Bool(true))], true),
        ("color_pass", vec![("similarity", fl(30.0))], true),
        ("color_pass", vec![("similarity", fl(45.0)), ("reverse", ParamValue::Bool(true)), ("color", col(0.2, 0.4, 0.9))], true),
        ("gamma_correction", vec![("gamma", fl(5.0))], false),
        ("gamma_correction", vec![("gamma", fl(28.0))], false),
        ("gamma_correction", vec![("gamma", fl(0.0))], false),
        ("gamma_correction", vec![("gamma", fl(-3.0))], false),
        ("levels", vec![("in_black", fl(20.0)), ("in_white", fl(230.0)), ("out_black", fl(10.0)), ("out_white", fl(240.0)), ("gamma", fl(150.0))], false),
        ("levels", vec![("in_black", fl(200.0)), ("in_white", fl(0.0)), ("gamma", fl(5.0)), ("out_white", fl(-50.0))], true),
        ("levels", vec![("r_in_black", fl(40.0)), ("g_gamma", fl(180.0)), ("b_out_white", fl(200.0)), ("in_white", fl(240.0))], false),
        ("extract", vec![("black", fl(40.0)), ("white", fl(200.0)), ("softness", fl(30.0))], true),
        ("extract", vec![("black", fl(90.0)), ("white", fl(160.0)), ("invert", ParamValue::Bool(true))], true),
        ("invert", vec![("blend", fl(30.0))], false),
        ("invert", vec![("channel", ParamValue::Choice(1))], false),
        ("invert", vec![("channel", ParamValue::Choice(2)), ("blend", fl(70.0))], false),
        ("invert", vec![("channel", ParamValue::Choice(3))], false),
        ("invert", vec![("channel", ParamValue::Choice(4)), ("blend", fl(20.0))], false),
        ("invert", vec![("channel", ParamValue::Choice(9))], false),
        ("posterize", vec![("levels", fl(2.0))], true),
        ("posterize", vec![("levels", fl(7.0))], true),
        ("posterize", vec![("levels", fl(255.0))], true),
        ("gaussian_blur", vec![("blurriness", fl(0.0))], false),
        ("gaussian_blur", vec![("blurriness", fl(5.0))], false),
        ("gaussian_blur", vec![("blurriness", fl(5.0)), ("repeat_edge", ParamValue::Bool(true))], false),
        ("gaussian_blur", vec![("blurriness", fl(80.0))], false),
        ("gaussian_blur", vec![("blurriness", fl(80.0)), ("repeat_edge", ParamValue::Bool(true))], false),
        ("gaussian_blur", vec![("blurriness", fl(12.0)), ("dimensions", ParamValue::Choice(1))], false),
        ("gaussian_blur", vec![("blurriness", fl(12.0)), ("dimensions", ParamValue::Choice(2)), ("repeat_edge", ParamValue::Bool(true))], false),
        ("gaussian_blur", vec![("blurriness", fl(3000.0)), ("repeat_edge", ParamValue::Bool(true))], false),
        ("gaussian_blur", vec![("blurriness", fl(1e9))], false),
        ("gaussian_blur", vec![("blurriness", fl(-50.0))], false),
        ("camera_blur", vec![("percent", fl(20.0))], false),
        ("directional_blur", vec![("length", fl(10.0)), ("direction", fl(30.0))], false),
        ("directional_blur", vec![("length", fl(0.2))], false),
        ("directional_blur", vec![("length", fl(1000.0)), ("direction", fl(-100.0))], false),
        ("sharpen", vec![("amount", fl(80.0))], false),
        ("sharpen", vec![("amount", fl(4000.0))], false),
        ("unsharp_mask", vec![("amount", fl(150.0)), ("radius", fl(3.0)), ("threshold", fl(10.0))], true),
        ("unsharp_mask", vec![("radius", fl(0.1))], false),
        ("unsharp_mask", vec![("amount", fl(300.0)), ("radius", fl(250.0))], false),
        ("crop", vec![("left", fl(10.0)), ("top", fl(5.0)), ("right", fl(20.0)), ("bottom", fl(15.0))], false),
        ("crop", vec![("left", fl(10.0)), ("top", fl(5.0)), ("right", fl(20.0)), ("bottom", fl(15.0)), ("feather", fl(12.0))], false),
        ("crop", vec![("left", fl(12.0)), ("top", fl(5.0)), ("right", fl(20.0)), ("zoom", ParamValue::Bool(true))], false),
        ("crop", vec![("left", fl(70.0)), ("right", fl(70.0)), ("feather", fl(5000.0))], false),
        ("edge_feather", vec![("amount", fl(30.0))], false),
        ("transform", vec![("scale_height", fl(150.0)), ("rotation", fl(30.0)), ("position", pt(30.0, 20.0)), ("opacity", fl(60.0))], false),
        (
            "transform",
            vec![
                ("uniform_scale", ParamValue::Bool(false)),
                ("scale_width", fl(80.0)),
                ("scale_height", fl(120.0)),
                ("skew", fl(20.0)),
                ("skew_axis", fl(45.0)),
                ("anchor", pt(10.0, 30.0)),
            ],
            false,
        ),
        ("horizontal_flip", vec![], false),
        ("vertical_flip", vec![], false),
        ("mirror", vec![("center", pt(20.0, 10.0)), ("angle", fl(30.0))], false),
        ("mirror", vec![("angle", fl(200.0))], false),
        ("offset", vec![("shift", pt(10.0, 30.0)), ("blend", fl(25.0))], false),
        ("offset", vec![("shift", pt(-1e5, 7.25))], false),
        ("asc_cdl", vec![("r_slope", fl(1.4)), ("g_offset", fl(-0.1)), ("b_power", fl(2.2)), ("saturation", fl(1.6))], false),
        ("asc_cdl", vec![("r_power", fl(0.0)), ("g_slope", fl(0.0)), ("saturation", fl(0.0))], false),
        ("channel_mix", vec![("rr", fl(50.0)), ("rg", fl(60.0)), ("gb", fl(-80.0)), ("bc", fl(30.0))], false),
        ("channel_mix", vec![("rb", fl(120.0)), ("monochrome", ParamValue::Bool(true))], false),
        ("color_replace", vec![("similarity", fl(40.0))], true),
        ("color_replace", vec![("similarity", fl(25.0)), ("solid", ParamValue::Bool(true)), ("target", col(0.3, 0.6, 0.2))], true),
        ("color_replace", vec![("similarity", fl(0.0))], true),
        ("alpha_adjust", vec![("opacity", fl(60.0))], false),
        ("alpha_adjust", vec![("ignore", ParamValue::Bool(true)), ("invert", ParamValue::Bool(true))], false),
        ("alpha_adjust", vec![("invert", ParamValue::Bool(true)), ("mask_only", ParamValue::Bool(true)), ("opacity", fl(150.0))], false),
        ("color_grade", vec![], false),
        ("color_grade", lumetri_grade_params(), false),
        (
            "color_grade",
            vec![
                ("contrast", fl(-60.0)),
                ("exposure", fl(-1.2)),
                ("vignette_amount", fl(2.5)),
                ("vignette_roundness", fl(-70.0)),
                ("vignette_feather", fl(0.0)),
            ],
            false,
        ),
        (
            "color_grade",
            vec![
                ("basic_on", ParamValue::Bool(false)),
                ("creative_on", ParamValue::Bool(false)),
                ("exposure", fl(3.0)),
                ("curve_red", ParamValue::Curve(vec![[0.0, 0.2], [1.0, 0.8]])),
            ],
            false,
        ),
        (
            "color_grade",
            vec![
                ("hue_vs_hue", ParamValue::Curve(vec![[0.1, 0.6], [0.5, 0.45]])),
                ("hue_vs_luma", ParamValue::Curve(vec![[0.2, 0.7], [0.7, 0.3]])),
                ("sat_vs_sat", ParamValue::Curve(vec![[0.2, 0.5], [0.8, 0.65]])),
                ("curve_green", ParamValue::Curve(vec![[0.0, 0.0], [0.4, 0.5], [1.0, 1.0]])),
                ("wheel_midtones", pt(-0.3, 0.4)),
                ("wheel_shadows_l", fl(-10.0)),
                ("wheel_highlights_l", fl(8.0)),
            ],
            false,
        ),
        ("color_grade", vec![("look", ParamValue::Choice(1)), ("look_intensity", fl(80.0))], false),
        ("color_grade", vec![("look", ParamValue::Choice(2))], false),
        ("color_grade", vec![("look", ParamValue::Choice(3))], false),
        ("color_grade", vec![("look", ParamValue::Choice(4)), ("look_intensity", fl(150.0))], false),
        ("color_grade", vec![("look", ParamValue::Choice(5))], false),
        ("color_grade", vec![("look", ParamValue::Choice(6))], false),
        ("color_grade", vec![("look", ParamValue::Choice(7))], false),
        ("color_grade", vec![("look", ParamValue::Choice(8)), ("faded_film", fl(60.0))], false),
        ("color_grade", vec![("sharpen", fl(40.0)), ("exposure", fl(0.3)), ("curve_luma", ParamValue::Curve(vec![[0.0, 0.05], [1.0, 0.95]]))], false),
        ("color_grade", vec![("sharpen", fl(-60.0))], false),
        (
            "color_grade",
            vec![
                ("hsl_on", ParamValue::Bool(true)),
                ("hsl_hue", fl(30.0)),
                ("hsl_hue_range", fl(70.0)),
                ("hsl_sat", fl(160.0)),
                ("hsl_hue_shift", fl(25.0)),
                ("hsl_temp", fl(30.0)),
                ("hsl_tint", fl(-20.0)),
            ],
            true,
        ),
        (
            "color_grade",
            vec![
                ("hsl_on", ParamValue::Bool(true)),
                ("hsl_hue", fl(200.0)),
                ("hsl_sat_min", fl(0.0)),
                ("hsl_luma_max", fl(100.0)),
                ("hsl_hue_soft", fl(40.0)),
                ("hsl_invert", ParamValue::Bool(true)),
                ("hsl_contrast", fl(40.0)),
                ("hsl_wheel", pt(0.2, -0.3)),
                ("hsl_wheel_l", fl(10.0)),
                ("sharpen", fl(30.0)),
            ],
            true,
        ),
        (
            "color_grade",
            vec![
                ("hsl_on", ParamValue::Bool(true)),
                ("hsl_hue", fl(20.0)),
                ("hsl_hue_range", fl(120.0)),
                ("hsl_sat_min", fl(0.0)),
                ("hsl_luma_min", fl(0.0)),
                ("hsl_luma_max", fl(100.0)),
                ("hsl_wheel_mode", ParamValue::Choice(1)),
                ("hsl_wheel_sh", pt(-0.4, 0.2)),
                ("hsl_wheel_sh_l", fl(-15.0)),
                ("hsl_wheel", pt(0.1, 0.3)),
                ("hsl_wheel_hi", pt(0.5, -0.1)),
                ("hsl_wheel_hi_l", fl(20.0)),
            ],
            true,
        ),
        ("color_grade", vec![("hsl_on", ParamValue::Bool(true)), ("hsl_luma_on", ParamValue::Bool(false)), ("hsl_show_mask", ParamValue::Choice(1))], true),
        ("color_grade", vec![("hsl_on", ParamValue::Bool(true)), ("hsl_hue_on", ParamValue::Bool(false)), ("hsl_show_mask", ParamValue::Choice(2))], true),
        ("color_grade", vec![("hsl_on", ParamValue::Bool(true)), ("hsl_show_mask", ParamValue::Choice(3)), ("hsl_soft", fl(60.0))], true),
        // HSL Refine and Correction ▸ Sharpen: the key-plane passes (CLR-086)
        ("color_grade", vec![("hsl_on", ParamValue::Bool(true)), ("hsl_hue_range", fl(90.0)), ("hsl_hue_shift", fl(60.0)), ("hsl_denoise", fl(30.0))], true),
        ("color_grade", vec![("hsl_on", ParamValue::Bool(true)), ("hsl_denoise", fl(100.0)), ("hsl_show_mask", ParamValue::Choice(3))], true),
        ("color_grade", vec![("hsl_on", ParamValue::Bool(true)), ("hsl_hue_range", fl(90.0)), ("hsl_sat", fl(40.0)), ("hsl_blur", fl(20.0))], true),
        ("color_grade", vec![("hsl_on", ParamValue::Bool(true)), ("hsl_blur", fl(100.0)), ("hsl_show_mask", ParamValue::Choice(3))], true),
        ("color_grade", vec![("hsl_on", ParamValue::Bool(true)), ("hsl_hue_range", fl(120.0)), ("hsl_sharpen", fl(80.0))], true),
        ("color_grade", vec![("hsl_on", ParamValue::Bool(true)), ("hsl_invert", ParamValue::Bool(true)), ("hsl_sharpen", fl(80.0))], true),
        (
            "color_grade",
            vec![
                ("hsl_on", ParamValue::Bool(true)),
                ("hsl_hue", fl(200.0)),
                ("hsl_hue_range", fl(120.0)),
                ("hsl_invert", ParamValue::Bool(true)),
                ("hsl_denoise", fl(60.0)),
                ("hsl_blur", fl(10.0)),
                ("hsl_sharpen", fl(-50.0)),
                ("hsl_wheel", pt(0.2, -0.3)),
                ("sharpen", fl(30.0)),
            ],
            true,
        ),
    ]
}

/// The parts of colour grade the GPU does not run keep the effect on the CPU (`FxOp::eval` is None).
#[test]
fn lumetri_cpu_only_parts_stay_on_the_cpu() {
    let (w, h) = (16, 16);
    let on = ("hsl_on", ParamValue::Bool(true));
    // HSL Refine and Correction Sharpen run on the GPU (key-plane passes)...
    for refine in [("hsl_denoise", fl(30.0)), ("hsl_blur", fl(20.0)), ("hsl_sharpen", fl(50.0))] {
        assert!(FxOp::eval(&effect("color_grade", &[on.clone(), refine.clone()]), &cx(Tick::ZERO, 1.0), w, h).is_some_and(|o| o.gpu_ok()), "{refine:?}");
    }
    // ...but a Denoise median wider than 7×7 (above full resolution) stays on the CPU
    let wide = effect("color_grade", &[on.clone(), ("hsl_denoise", fl(100.0))]);
    assert!(FxOp::eval(&wide, &cx(Tick::ZERO, 2.0), w, h).is_some_and(|o| !o.gpu_ok()));
    // HSL Secondary without Refine is per pixel: GPU (also Correction Sharpen while a mask shows)
    assert!(FxOp::eval(&effect("color_grade", std::slice::from_ref(&on)), &cx(Tick::ZERO, 1.0), w, h).is_some_and(|o| o.gpu_ok()));
    let mask_view = [on, ("hsl_sharpen", fl(50.0)), ("hsl_show_mask", ParamValue::Choice(2))];
    assert!(FxOp::eval(&effect("color_grade", &mask_view), &cx(Tick::ZERO, 1.0), w, h).is_some_and(|o| o.gpu_ok()));
    // the same parts switched off by their section run on the GPU
    let off = [("sharpen", fl(40.0)), ("creative_on", ParamValue::Bool(false))];
    assert!(FxOp::eval(&effect("color_grade", &off), &cx(Tick::ZERO, 1.0), w, h).is_some_and(|o| o.gpu_ok()));
    // HDR working spaces grade on the CPU
    let mut hdr = cx(Tick::ZERO, 1.0);
    hdr.working = assembly_color::WorkingSpace::Rec2100Pq;
    assert!(FxOp::eval(&effect("color_grade", &[]), &hdr, w, h).is_none());
    // non-finite parameters too
    let nan = effect("color_grade", &[("exposure", fl(f64::NAN))]);
    assert!(FxOp::eval(&nan, &cx(Tick::ZERO, 1.0), w, h).is_none_or(|o| !o.gpu_ok()));
}

/// A project LUT with a shaper and a cube, both on domains other than 0…1 (CLR-086).
fn shaper_cube_project() -> assembly_project::Project {
    use assembly_color::{Lut, Lut1d, Lut3d};
    let shaper = Lut1d {
        domain_min: [-0.1; 3],
        domain_max: [1.2; 3],
        data: (0..17).map(|i| [(i as f32 / 16.0).powf(0.8), (i as f32 / 16.0), (i as f32 / 16.0).powf(1.3)]).collect(),
    };
    let mut cube = Lut3d::from_fn(9, |c| [c[1] * 0.8 + 0.1, c[2], c[0] * 0.9 + c[1] * 0.1]);
    cube.domain_min = [0.05, 0.0, 0.0];
    cube.domain_max = [0.95, 1.0, 1.1];
    let text = Lut { title: "t".into(), shaper: Some(shaper), cube: Some(cube) }.to_cube();
    let mut p = assembly_project::Project::default();
    p.luts.push(assembly_project::ProjectLut { id: "sc".into(), name: "sc".into(), source_path: None, format: "cube".into(), text: text.into() });
    p
}

/// The colour grade's Input LUT and Creative ▸ Look LUT run on the GPU and match the CPU (CLR-086).
#[test]
fn lumetri_luts_match_cpu_exactly() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut c = GpuCompositor::new(&dev, &q);
    let (w, h) = (67u32, 41u32);
    let px = picture(w, h);
    let frame = VideoFrame::rgba_f32(w, h, px.clone());
    let project = shaper_cube_project();
    let mut ctx = cx(Tick::ZERO, 1.0);
    ctx.project = Some(&project);
    let input = format!("builtin:{}", assembly_render::luts::input_builtins().next().map(|b| b.id.as_str()).unwrap_or(""));
    let look = assembly_render::luts::builtins().iter().find(|b| b.id.starts_with("look-")).map(|b| format!("builtin:{}", b.id)).unwrap_or_default();
    let text = |s: &str| ParamValue::Text(s.to_string());
    let cases = vec![
        vec![("input_lut", text(&input))],
        vec![("look_lut", text(&look)), ("look_intensity", fl(70.0))],
        vec![("input_lut", text("lib:sc")), ("exposure", fl(0.4))],
        vec![("look_lut", text("lib:sc")), ("look", ParamValue::Choice(3))],
        vec![
            ("input_lut", text(&input)),
            ("look_lut", text("lib:sc")),
            ("curve_luma", ParamValue::Curve(vec![[0.0, 0.1], [1.0, 0.9]])),
            ("wheel_midtones", pt(0.2, -0.1)),
        ],
    ];
    let mut failures = Vec::new();
    for params in cases {
        let op = FxOp::eval(&effect("color_grade", &params), &ctx, w as usize, h as usize).expect("lumetri with LUTs has a GPU op");
        assert!(op.gpu_ok(), "{params:?}: not GPU-capable");
        assert!(matches!(&op, FxOp::ColorGrade { input_lut, look_lut, .. } if input_lut.is_some() || look_lut.is_some()), "{params:?}: LUT not resolved");
        let mut cpu = assembly_render::Image { w: w as usize, h: h as usize, px: px.clone() };
        op.apply(&mut cpu);
        // twice: the second frame reuses the uploaded LUT
        for _ in 0..2 {
            let fx = LayerFx { size: (w, h), decimation: 1, ops: vec![op.clone()], unclamped: false, backdrop: false };
            let (_, _, gpu) = c.effect_image(&frame, &fx).expect("effect image");
            let (worst, flips) = compare(&cpu.px, &gpu);
            eprintln!("lumetri {params:?}: max rel diff {worst:.2e}, {:.3}% flipped", flips * 100.0);
            if worst > EXACT || flips > 0.0 {
                failures.push(format!("{params:?}: {worst:.2e}, flips {flips:.4}"));
            }
        }
    }
    assert!(failures.is_empty(), "GPU Color Grade LUTs differ from the CPU:\n{}", failures.join("\n"));
    // a LUT over the GPU caps grades on the CPU
    let big = assembly_color::Lut::from_cube(assembly_color::Lut3d::identity(assembly_render::gpufx::GPU_LUT_MAX_3D + 1));
    assert!(!assembly_render::gpufx::lut_gpu_ok(&big));
    let mut nan = assembly_color::Lut::from_cube(assembly_color::Lut3d::identity(3));
    if let Some(c) = nan.cube.as_mut() {
        c.data[4] = [f32::NAN, 0.0, 0.0];
    }
    assert!(!assembly_render::gpufx::lut_gpu_ok(&nan));
}

/// Every effect case on the GPU against its CPU reference, on the working image read back as f32.
#[test]
fn gpu_effects_match_cpu_exactly() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut c = GpuCompositor::new(&dev, &q);
    let (w, h) = (67u32, 41u32);
    let px = picture(w, h);
    let frame = VideoFrame::rgba_f32(w, h, px.clone());
    let mut failures = Vec::new();
    // CLR-076: clipped SDR (old projects) and float SDR (new projects: `dec` keeps the picture's
    // super-whites, up to 1.6 in `picture`)
    let mut kept = 0;
    for unclamped in [false, true] {
        for (id, params, steps) in cases() {
            let e = effect(id, &params);
            let ctx = FxCtx { unclamped, ..cx(Tick::ZERO, 1.0) };
            let op = FxOp::eval(&e, &ctx, w as usize, h as usize).unwrap_or_else(|| panic!("{id} has no GPU op"));
            assert!(op.gpu_ok(), "{id} {params:?}: not GPU-capable");
            let mut cpu = assembly_render::Image { w: w as usize, h: h as usize, px: px.clone() };
            op.apply_with(&mut cpu, unclamped);
            if unclamped && cpu.px.chunks_exact(4).any(|p| p[3] > 0.99 && p[..3].iter().any(|v| *v > 1.01)) {
                kept += 1;
            }
            let fx = LayerFx { size: (w, h), decimation: 1, ops: vec![op], unclamped, backdrop: false };
            let (_, _, gpu) = c.effect_image(&frame, &fx).expect("effect image");
            let (worst, flips) = compare(&cpu.px, &gpu);
            eprintln!("{id} {params:?} unclamped={unclamped}: max rel diff {worst:.2e}, {:.3}% flipped", flips * 100.0);
            if worst > EXACT || flips > if steps { FLIPS } else { 0.0 } {
                failures.push(format!("{id} {params:?} unclamped={unclamped}: {worst:.2e}, flips {flips:.4}"));
            }
        }
    }
    assert!(failures.is_empty(), "GPU effects differ from the CPU:\n{}", failures.join("\n"));
    eprintln!("float SDR kept super-whites in {kept} cases");
    assert!(kept > 10, "float SDR keeps super-whites through most colour ops ({kept})");
}

/// Chains run in order (and Unsharp keeps its original while blurring, between other blurs).
#[test]
fn gpu_effect_chains_match_cpu() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut c = GpuCompositor::new(&dev, &q);
    let (w, h) = (96u32, 54u32);
    let px = picture(w, h);
    let frame = VideoFrame::rgba_f32(w, h, px.clone());
    let chains: Vec<Vec<EffectInstance>> = vec![
        vec![
            effect("brightness_contrast", &[("brightness", fl(20.0)), ("contrast", fl(30.0))]),
            effect("gaussian_blur", &[("blurriness", fl(8.0))]),
            effect("tint", &[("amount", fl(50.0))]),
        ],
        vec![
            effect("gaussian_blur", &[("blurriness", fl(90.0)), ("repeat_edge", ParamValue::Bool(true))]),
            effect("unsharp_mask", &[("amount", fl(200.0)), ("radius", fl(4.0))]),
            effect("gaussian_blur", &[("blurriness", fl(3.0)), ("dimensions", ParamValue::Choice(1))]),
            effect("sharpen", &[("amount", fl(50.0))]),
        ],
        vec![
            effect("crop", &[("left", fl(10.0)), ("bottom", fl(20.0)), ("feather", fl(4.0))]),
            effect("transform", &[("rotation", fl(-15.0)), ("scale_height", fl(110.0))]),
            effect("horizontal_flip", &[]),
            effect("levels", &[("in_black", fl(15.0)), ("gamma", fl(80.0))]),
            effect("offset", &[("shift", pt(70.0, 10.0))]),
            effect("invert", &[("channel", ParamValue::Choice(4))]),
            effect("directional_blur", &[("length", fl(6.0)), ("direction", fl(90.0))]),
        ],
        // HSL key plane + keyed Sharpen between other Unsharps (four working textures)
        vec![
            effect("unsharp_mask", &[("amount", fl(100.0)), ("radius", fl(2.0))]),
            effect(
                "color_grade",
                &[
                    ("hsl_on", ParamValue::Bool(true)),
                    ("hsl_hue_range", fl(120.0)),
                    ("hsl_hue_shift", fl(40.0)),
                    ("hsl_blur", fl(15.0)),
                    ("hsl_sharpen", fl(70.0)),
                    ("sharpen", fl(25.0)),
                ],
            ),
            effect("sharpen", &[("amount", fl(30.0))]),
        ],
    ];
    for chain in chains {
        let ops: Vec<FxOp> = chain.iter().filter_map(|e| FxOp::eval(e, &cx(Tick::ZERO, 1.0), w as usize, h as usize)).collect();
        assert!(ops.iter().all(FxOp::gpu_ok));
        let mut cpu = assembly_render::Image { w: w as usize, h: h as usize, px: px.clone() };
        for op in &ops {
            op.apply(&mut cpu);
        }
        let names: Vec<&str> = chain.iter().map(|e| e.effect.as_str()).collect();
        let (_, _, gpu) = c.effect_image(&frame, &LayerFx { size: (w, h), decimation: 1, ops, unclamped: false, backdrop: false }).expect("effect image");
        let (worst, flips) = compare(&cpu.px, &gpu);
        eprintln!("{names:?}: max rel diff {worst:.2e}, {:.3}% flipped", flips * 100.0);
        assert!(worst < EXACT * 2.0 && flips == 0.0, "{names:?}: {worst}, {flips}");
    }
}

/// Keyframed parameters are evaluated at the layer's time on the CPU: the GPU result follows them.
#[test]
fn keyframed_effects_follow_time() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut c = GpuCompositor::new(&dev, &q);
    let (w, h) = (48u32, 32u32);
    let px = picture(w, h);
    let frame = VideoFrame::rgba_f32(w, h, px.clone());
    let mut blur = effect("gaussian_blur", &[]);
    let mut bc = effect("brightness_contrast", &[]);
    let p = blur.params.get_mut("blurriness").expect("blurriness");
    p.put_keyframe(Tick::ZERO, fl(0.0));
    p.put_keyframe(Tick::from_seconds_f64(1.0), fl(30.0));
    let p = bc.params.get_mut("brightness").expect("brightness");
    p.put_keyframe(Tick::ZERO, fl(-50.0));
    p.put_keyframe(Tick::from_seconds_f64(1.0), fl(60.0));
    let mut last: Option<Vec<f32>> = None;
    for s in [0.0, 0.3, 0.75, 1.0] {
        let cx = cx(Tick::from_seconds_f64(s), 1.0);
        let ops: Vec<FxOp> = [&bc, &blur].iter().filter_map(|e| FxOp::eval(e, &cx, w as usize, h as usize)).collect();
        let mut cpu = assembly_render::Image { w: w as usize, h: h as usize, px: px.clone() };
        for op in &ops {
            op.apply(&mut cpu);
        }
        let (_, _, gpu) = c.effect_image(&frame, &LayerFx { size: (w, h), decimation: 1, ops, unclamped: false, backdrop: false }).expect("effect image");
        let (worst, flips) = compare(&cpu.px, &gpu);
        assert!(worst < EXACT && flips == 0.0, "t = {s}: {worst}, {flips}");
        assert_ne!(last.as_ref(), Some(&gpu), "t = {s}: the keyframes change the picture");
        last = Some(gpu);
    }
}

/// Hostile values: non-finite parameters stay on the CPU (`gpu_ok` is false), huge radii and
/// sizes are capped as on the CPU and run in bounded time on the GPU.
#[test]
fn hostile_parameters_are_bounded() {
    let (w, h) = (40usize, 24usize);
    let nan = [
        effect("brightness_contrast", &[("brightness", fl(f64::NAN))]),
        effect("gaussian_blur", &[("blurriness", fl(f64::INFINITY))]),
        effect("directional_blur", &[("length", fl(f64::NAN))]),
        effect("transform", &[("rotation", fl(f64::NAN))]),
        effect("crop", &[("left", fl(f64::NAN))]),
        effect("offset", &[("shift", pt(f64::INFINITY, 0.0))]),
        effect("levels", &[("in_black", fl(f64::NEG_INFINITY))]),
        effect("transform", &[("scale_height", fl(1e300))]),
        // minifying resamples (the CPU's mip path) stay on the CPU
        effect("transform", &[("scale_height", fl(20.0))]),
        effect("crop", &[("left", fl(-300.0)), ("zoom", ParamValue::Bool(true))]),
    ];
    for e in &nan {
        let op = FxOp::eval(e, &cx(Tick::ZERO, 1.0), w, h);
        // gaussian with an infinite radius is capped (no blur), which the GPU runs
        if e.effect == "gaussian_blur" {
            assert!(op.as_ref().is_some_and(FxOp::gpu_ok));
            continue;
        }
        assert!(op.as_ref().is_some_and(|o| !o.gpu_ok()), "{}: {op:?}", e.effect);
        // and the CPU reference copes
        let mut img = assembly_render::Image::filled(w, h, [0.3, 0.2, 0.1, 1.0]);
        if let Some(op) = op {
            op.apply(&mut img);
        }
    }
    // huge radii: box radii capped by the image size
    let op = FxOp::eval(&effect("gaussian_blur", &[("blurriness", fl(1e30))]), &cx(Tick::ZERO, 1.0), w, h);
    let Some(FxOp::Gaussian { rx, ry, .. }) = op else { panic!("{op:?}") };
    assert!(rx.iter().chain(&ry).all(|r| *r as usize <= 4 * w.max(h).max(8)), "{rx:?} {ry:?}");
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut c = GpuCompositor::new(&dev, &q);
    let frame = VideoFrame::rgba_f32(w as u32, h as u32, picture(w as u32, h as u32));
    let ops = vec![
        FxOp::eval(&effect("gaussian_blur", &[("blurriness", fl(1e30))]), &cx(Tick::ZERO, 1.0), w, h).expect("op"),
        FxOp::eval(&effect("unsharp_mask", &[("radius", fl(1e30)), ("amount", fl(1e30))]), &cx(Tick::ZERO, 1.0), w, h).expect("op"),
        FxOp::eval(&effect("directional_blur", &[("length", fl(1e30))]), &cx(Tick::ZERO, 1.0), w, h).expect("op"),
    ];
    let t0 = std::time::Instant::now();
    let (_, _, gpu) =
        c.effect_image(&frame, &LayerFx { size: (w as u32, h as u32), decimation: 1, ops, unclamped: false, backdrop: false }).expect("effect image");
    assert!(t0.elapsed().as_secs() < 30);
    assert_eq!(gpu.len(), w * h * 4);
    // a working image larger than any texture is refused, not attempted
    assert!(c.effect_image(&frame, &LayerFx { size: (1 << 20, 4), decimation: 1, ops: vec![FxOp::BlackWhite], unclamped: false, backdrop: false }).is_none());
}

/// Layers with effect chains in a composited plan — YUV and RGBA sources, a decimated working
/// image, rotated / scaled placement, partial opacity and alpha, blend modes — match the CPU plan
/// executor.
#[test]
fn gpu_effect_layers_match_cpu_plan() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut c = GpuCompositor::new(&dev, &q);
    let (w, h) = (320usize, 180usize);
    let ops = |list: &[EffectInstance], lw: u32, lh: u32, px_scale: f32| -> Vec<FxOp> {
        list.iter().filter_map(|e| FxOp::eval(e, &cx(Tick::ZERO, px_scale), lw as usize, lh as usize)).collect()
    };
    let chain_a = [
        effect("brightness_contrast", &[("brightness", fl(15.0)), ("contrast", fl(25.0))]),
        effect("gaussian_blur", &[("blurriness", fl(6.0))]),
        effect("tint", &[("amount", fl(40.0))]),
    ];
    let chain_b = [
        effect("crop", &[("left", fl(8.0)), ("right", fl(12.0)), ("feather", fl(6.0))]),
        effect("unsharp_mask", &[("amount", fl(120.0)), ("radius", fl(2.0))]),
        effect("color_balance", &[("hi_b", fl(60.0)), ("shadow_r", fl(40.0))]),
    ];
    let chain_c = [effect("mirror", &[("angle", fl(90.0))]), effect("gaussian_blur", &[("blurriness", fl(50.0)), ("dimensions", ParamValue::Choice(1))])];
    let ramp = ramp_layer(160, 120, 0);
    for mode in [Blend::Normal, Blend::Screen, Blend::Multiply, Blend::Overlay] {
        let plan = FramePlan::Layers {
            width: w,
            height: h,
            layers: vec![
                // YUV source decoded at half size (decimation 2) with effects, filling the output
                PlanLayer {
                    frame: yuv_frame(640, 360),
                    matrix: Affine::IDENTITY,
                    opacity: 1.0,
                    blend: Blend::Normal,
                    fx: Some(Arc::new(LayerFx { size: (320, 180), decimation: 2, ops: ops(&chain_c, 320, 180, 0.5), unclamped: false, backdrop: false })),
                    mix: None,
                    color: None,
                },
                PlanLayer {
                    frame: ramp.clone(),
                    matrix: Affine::motion(Vec2::new(170.0, 95.0), Vec2::new(1.1, 1.1), 17.0, Vec2::new(80.0, 60.0)),
                    opacity: 0.8,
                    blend: mode,
                    fx: Some(Arc::new(LayerFx { size: (160, 120), decimation: 1, ops: ops(&chain_a, 160, 120, 1.0), unclamped: false, backdrop: false })),
                    mix: None,
                    color: None,
                },
                PlanLayer::new(ramp.clone(), Affine::translate(10.0, 20.0), 0.5, Blend::Normal),
                PlanLayer {
                    frame: yuv_frame(320, 180),
                    matrix: Affine::motion(Vec2::new(250.0, 70.0), Vec2::new(0.45, 0.45), -9.0, Vec2::new(160.0, 90.0)),
                    opacity: 0.7,
                    blend: mode,
                    fx: Some(Arc::new(LayerFx { size: (320, 180), decimation: 1, ops: ops(&chain_b, 320, 180, 1.0), unclamped: false, backdrop: false })),
                    mix: None,
                    color: None,
                },
            ],
        };
        let cpu = execute_cpu(&plan).over_black_rgba8();
        c.composite(&plan);
        let (_, _, gpu) = c.read_output().expect("readback");
        let keep = interior(&plan);
        let (p99, mean, max) = stats8(&cpu, &gpu, &keep);
        let (ap99, amean, _) = stats8(&cpu, &gpu, &vec![true; keep.len()]);
        eprintln!("{mode:?}: interior 8-bit p99 {p99} mean {mean:.3} max {max}; with edges p99 {ap99} mean {amean:.3}");
        assert!(p99 <= 6 && mean < 1.5, "{mode:?}: p99 {p99}, mean {mean}");
    }
}

/// Plans without effects never create working textures.
#[test]
fn plain_layers_skip_the_effect_stage() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut c = GpuCompositor::new(&dev, &q);
    let plan = FramePlan::Layers { width: 64, height: 36, layers: vec![PlanLayer::new(yuv_frame(64, 36), Affine::IDENTITY, 1.0, Blend::Normal)] };
    c.composite(&plan);
    assert!(c.fx.as_ref().is_some_and(fx::FxStage::is_idle));
    let fx = LayerFx { size: (64, 36), decimation: 1, ops: vec![FxOp::BlackWhite], unclamped: false, backdrop: false };
    let with = FramePlan::Layers {
        width: 64,
        height: 36,
        layers: vec![PlanLayer { fx: Some(Arc::new(fx)), ..PlanLayer::new(yuv_frame(64, 36), Affine::IDENTITY, 1.0, Blend::Normal) }],
    };
    c.composite(&with);
    assert!(!c.fx.as_ref().is_some_and(fx::FxStage::is_idle));
    // and they are released once no layer needs them
    c.composite(&plan);
    assert!(c.fx.as_ref().is_some_and(fx::FxStage::is_idle));
}

/// Without an effect stage (devices without compute shaders) the compositor renders a layer's
/// effects on the CPU itself: the picture is the same.
#[test]
fn layers_with_effects_fall_back_to_the_cpu_without_a_stage() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let ops: Vec<FxOp> = [effect("tint", &[("amount", fl(70.0))]), effect("gaussian_blur", &[("blurriness", fl(10.0))])]
        .iter()
        .filter_map(|e| FxOp::eval(e, &cx(Tick::ZERO, 1.0), 160, 120))
        .collect();
    let plan = FramePlan::Layers {
        width: 200,
        height: 150,
        layers: vec![
            PlanLayer::new(yuv_frame(200, 150), Affine::IDENTITY, 1.0, Blend::Normal),
            PlanLayer {
                fx: Some(Arc::new(LayerFx { size: (160, 120), decimation: 1, ops, unclamped: false, backdrop: false })),
                ..PlanLayer::new(
                    ramp_layer(160, 120, 2),
                    Affine::motion(Vec2::new(100.0, 75.0), Vec2::new(0.9, 0.9), 8.0, Vec2::new(80.0, 60.0)),
                    0.8,
                    Blend::Screen,
                )
            },
        ],
    };
    let cpu = execute_cpu(&plan).over_black_rgba8();
    for stage in [true, false] {
        let mut c = GpuCompositor::new(&dev, &q);
        if !stage {
            c.fx = None;
        }
        c.composite(&plan);
        let (_, _, gpu) = c.read_output().expect("readback");
        let (p99, mean, _) = stats8(&cpu, &gpu, &interior(&plan));
        eprintln!("effect stage {stage}: interior p99 {p99}, mean {mean:.3}");
        assert!(p99 <= 6 && mean < 1.5, "stage {stage}: p99 {p99}, mean {mean}");
    }
}

/// A typical heavy colour grade (Basic, Creative, Vignette, Curves, Wheels).
fn lumetri_grade() -> EffectInstance {
    effect("color_grade", &lumetri_grade_params())
}

fn lumetri_grade_params() -> Vec<(&'static str, ParamValue)> {
    vec![
        ("temperature", fl(18.0)),
        ("tint", fl(-6.0)),
        ("exposure", fl(0.4)),
        ("contrast", fl(30.0)),
        ("highlights", fl(-25.0)),
        ("shadows", fl(20.0)),
        ("whites", fl(10.0)),
        ("blacks", fl(-12.0)),
        ("saturation", fl(115.0)),
        ("vibrance", fl(20.0)),
        ("faded_film", fl(15.0)),
        ("shadow_tint", col(0.35, 0.55, 0.65)),
        ("highlight_tint", col(0.65, 0.55, 0.4)),
        ("tint_balance", fl(10.0)),
        ("vignette_amount", fl(-1.5)),
        ("vignette_roundness", fl(30.0)),
        ("curve_luma", ParamValue::Curve(vec![[0.0, 0.03], [0.25, 0.2], [0.75, 0.82], [1.0, 0.97]])),
        ("curve_blue", ParamValue::Curve(vec![[0.0, 0.05], [0.5, 0.48], [1.0, 1.0]])),
        ("hue_vs_sat", ParamValue::Curve(vec![[0.0, 0.5], [0.33, 0.7], [0.66, 0.4]])),
        ("luma_vs_sat", ParamValue::Curve(vec![[0.1, 0.4], [0.5, 0.5], [0.9, 0.45]])),
        ("wheel_shadows", pt(0.2, -0.1)),
        ("wheel_highlights", pt(-0.1, 0.15)),
        ("wheel_midtones_l", fl(5.0)),
    ]
}

/// CLR-086 benchmark: a heavy colour grade on a 1080p frame, CPU reference vs the GPU effect
/// stage (upload, compute, 8-bit readback of the composited frame). Release:
/// `cargo test -p assembly-gpu --release --lib lumetri_1080p_timing -- --ignored --nocapture`.
#[test]
#[ignore]
fn lumetri_1080p_timing() {
    let (w, h) = (1920u32, 1080u32);
    let px = picture(w, h);
    let e = lumetri_grade();
    let cxv = cx(Tick::ZERO, 1.0);
    let mut img = assembly_render::Image { w: w as usize, h: h as usize, px: px.clone() };
    assembly_render::effects::apply(&mut img, &e, &cxv);
    let n = 10;
    let t0 = std::time::Instant::now();
    for _ in 0..n {
        let mut img = assembly_render::Image { w: w as usize, h: h as usize, px: px.clone() };
        assembly_render::effects::apply(&mut img, &e, &cxv);
    }
    println!("lumetri 1080p CPU: {:.2} ms/frame", t0.elapsed().as_secs_f64() * 1000.0 / n as f64);
    let Some(op) = FxOp::eval(&e, &cxv, w as usize, h as usize).filter(FxOp::gpu_ok) else {
        println!("lumetri 1080p GPU: no GPU op (CPU path only)");
        return;
    };
    let Some((dev, q)) = device() else {
        println!("lumetri 1080p GPU: no adapter, not measured");
        return;
    };
    let mut c = GpuCompositor::new(&dev, &q);
    let frame = Arc::new(VideoFrame::rgba_f32(w, h, px));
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
    println!("lumetri 1080p GPU (composite + readback): {:.2} ms/frame", t0.elapsed().as_secs_f64() * 1000.0 / n as f64);
}
