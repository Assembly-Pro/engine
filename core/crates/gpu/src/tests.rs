use super::*;
use assembly_geom::{Affine, Vec2};
use assembly_render::Blend;
use assembly_render::plan::execute_cpu;

fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).ok()?;
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()
}

fn yuv_frame(w: u32, h: u32) -> Arc<VideoFrame> {
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    let y: Vec<u8> = (0..w * h).map(|i| (16 + ((i % w) * 219 / w)) as u8).collect();
    let u: Vec<u8> = (0..cw * ch).map(|i| (64 + (i / cw) * 128 / ch) as u8).collect();
    let v: Vec<u8> = (0..cw * ch).map(|i| (200 - (i % cw) * 100 / cw) as u8).collect();
    Arc::new(VideoFrame {
        width: w,
        height: h,
        data: PixelData::Yuv8 { planes: [Arc::new(y), Arc::new(u), Arc::new(v)], chroma: Chroma::C420, alpha: None },
        color: assembly_color::ColorInfo::REC709,
        par: (1, 1),
        pts: Default::default(),
    })
}

#[test]
fn gpu_matches_cpu_plan() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut c = GpuCompositor::new(&dev, &q);
    let pixels = assembly_media::generators::render(
        &assembly_media::Generator::Demo(assembly_media::DemoScene::OceanSunset),
        320,
        180,
        1.0,
        24,
        assembly_time::FrameRate::FPS_24,
    );
    let rgba = Arc::new(VideoFrame::rgba8(320, 180, pixels));
    let (w, h) = (320usize, 180usize);
    let plan = FramePlan::Layers {
        width: w,
        height: h,
        layers: vec![
            PlanLayer { frame: yuv_frame(640, 360), matrix: Affine::scale(0.5, 0.5), opacity: 1.0, blend: Blend::Normal, fx: None, mix: None, color: None },
            PlanLayer {
                frame: rgba,
                matrix: Affine::motion(Vec2::new(200.0, 100.0), Vec2::new(0.4, 0.4), 12.0, Vec2::new(160.0, 90.0)),
                opacity: 0.7,
                blend: Blend::Normal,
                fx: None,
                mix: None,
                color: None,
            },
        ],
    };
    let cpu = execute_cpu(&plan).over_black_rgba8();
    c.composite(&plan);
    let (gw, gh, gpu) = c.read_output().expect("readback");
    assert_eq!((gw as usize, gh as usize), (w, h));
    // compare away from antialiased edges: mean abs error and 99th percentile
    let mut diffs: Vec<u32> =
        cpu.chunks(4).zip(gpu.chunks(4)).map(|(a, b)| (0..3).map(|k| (a[k] as i32 - b[k] as i32).unsigned_abs()).max().unwrap_or(0)).collect();
    diffs.sort_unstable();
    let p99 = diffs[diffs.len() * 99 / 100];
    let mean = diffs.iter().sum::<u32>() as f64 / diffs.len() as f64;
    assert!(p99 <= 6 && mean < 1.5, "p99 {p99}, mean {mean}");
    // cache: compositing the same plan again uploads nothing
    let before = c.uploaded_bytes;
    c.composite(&plan);
    assert_eq!(c.uploaded_bytes, before);
}

#[test]
fn half_float_conversion() {
    for v in [0.0f32, 1.0, 0.5, 0.123, 65504.0, -2.0, 1e-5] {
        let h = f32_to_f16(v);
        // decode
        let s = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
        let e = ((h >> 10) & 0x1f) as i32;
        let m = (h & 0x3ff) as f32;
        let d = if e == 0 { s * m * 2f32.powi(-24) } else { s * (1.0 + m / 1024.0) * 2f32.powi(e - 15) };
        assert!((d - v).abs() <= v.abs() * 1e-3 + 1e-6, "{v} → {d}");
    }
}

/// The f32 → half conversion before P2 (branchy, one case at a time).
fn f32_to_f16_reference(v: f32) -> u16 {
    let x = v.to_bits();
    let sign = ((x >> 16) & 0x8000) as u16;
    let exp = ((x >> 23) & 0xff) as i32;
    let mant = x & 0x7f_ffff;
    if exp == 0xff {
        return sign | 0x7c00 | if mant != 0 { 0x200 } else { 0 };
    }
    let e = exp - 127 + 15;
    if e >= 0x1f {
        return sign | 0x7c00;
    }
    if e <= 0 {
        if e < -10 {
            return sign;
        }
        let m = (mant | 0x80_0000) >> (1 - e);
        let round = (m >> 12) & 1;
        return sign | (((m >> 13) + round) as u16);
    }
    let m = mant >> 13;
    let round_bits = mant & 0x1fff;
    let mut h = (sign as u32) | ((e as u32) << 10) | m;
    if round_bits > 0x1000 || (round_bits == 0x1000 && (m & 1) == 1) {
        h += 1;
    }
    h as u16
}

/// The branch-free conversion gives the same bits as the reference: every exponent and sign with
/// 4096 mantissa tops × the low bit patterns, and 2M scattered inputs; all 2^32 inputs with
/// `--ignored` (`cargo test --release -p assembly-gpu half_float_matches -- --ignored`).
#[test]
fn half_float_matches_the_reference_on_a_sweep() {
    let same = |x: u32| assert_eq!(f32_to_f16(f32::from_bits(x)), f32_to_f16_reference(f32::from_bits(x)), "{x:#x}");
    for top in 0..1u32 << 9 {
        for j in 0..1u32 << 12 {
            for low in [0, 1, 0x3ff, 0x400, 0x401, 0x7ff] {
                same(top << 23 | j << 11 | low);
            }
        }
    }
    (0..2_000_000u32).for_each(|k| same(k.wrapping_mul(0x9E37_79B1)));
}

#[test]
#[ignore = "4 billion inputs: run in release"]
fn half_float_matches_the_reference_for_every_input() {
    use rayon::prelude::*;
    (0..=u32::MAX).into_par_iter().for_each(|x| assert_eq!(f32_to_f16(f32::from_bits(x)), f32_to_f16_reference(f32::from_bits(x)), "{x:#x}"));
}

#[test]
fn changed_layer_reuses_prepared_texels_and_existing_gpu_uploads() {
    let Some((device, queue)) = device() else { panic!("GPU required for drag upload regression") };
    let fixed = Arc::new(VideoFrame::rgba_f32(8, 8, vec![0.2; 8 * 8 * 4]));
    let original = Arc::new(VideoFrame::rgba_f32(3, 3, vec![0.8; 3 * 3 * 4]));
    let base = FramePlan::Layers {
        width: 32,
        height: 24,
        layers: vec![
            PlanLayer::new(fixed.clone(), Affine::IDENTITY, 1.0, Blend::Normal),
            PlanLayer::new(original, Affine::translate(10.0, 10.0), 1.0, Blend::Normal),
        ],
    };
    let converted = prepare(&base);
    let changed = Arc::new(VideoFrame::rgba_f32(4, 4, vec![0.5; 4 * 4 * 4]));
    let moved = FramePlan::Layers {
        width: 32,
        height: 24,
        layers: vec![PlanLayer::new(fixed, Affine::IDENTITY, 1.0, Blend::Normal), PlanLayer::new(changed, Affine::translate(17.0, 5.0), 1.0, Blend::Normal)],
    };
    let reused = prepare_reusing(&moved, &base, &converted);
    assert!(
        Arc::ptr_eq(&converted.layers[0].as_ref().unwrap().planes[0], &reused.layers[0].as_ref().unwrap().planes[0]),
        "unchanged f32 frames share their already converted bytes"
    );
    let mut compositor = GpuCompositor::new(&device, &queue);
    compositor.composite_prepared(&base, Some(&converted));
    let uploaded = compositor.uploaded_bytes;
    compositor.composite_prepared(&moved, Some(&reused));
    assert_eq!(compositor.uploaded_bytes - uploaded, 4 * 4 * 8, "only the changed graphic uploads");
    let reused_pixels = compositor.read_output().unwrap().2;
    compositor.composite_prepared(&moved, Some(&prepare(&moved)));
    assert_eq!(reused_pixels, compositor.read_output().unwrap().2);
}

#[test]
fn prepared_upload_matches_inline_conversion() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let (w, h) = (64u32, 36u32);
    let yuv16 = Arc::new(VideoFrame {
        width: w,
        height: h,
        data: PixelData::Yuv16 {
            planes: [
                Arc::new((0..w * h).map(|i| (64 + (i * 7) % 876) as u16).collect()),
                Arc::new((0..w * h / 2).map(|i| (64 + (i * 13) % 896) as u16).collect()),
                Arc::new((0..w * h / 2).map(|i| (960 - (i * 5) % 896) as u16).collect()),
            ],
            chroma: Chroma::C422,
            bits: 10,
            alpha: None,
        },
        color: assembly_color::ColorInfo::REC709,
        par: (1, 1),
        pts: Default::default(),
    });
    let f32_layer: Vec<f32> = (0..w * h * 4).map(|i| ((i * 37) % 1000) as f32 / 1000.0 * if i % 4 == 3 { 1.0 } else { 0.6 }).collect();
    let rgbaf = Arc::new(VideoFrame::rgba_f32(w, h, f32_layer.clone()));
    let layers = FramePlan::Layers {
        width: w as usize,
        height: h as usize,
        layers: vec![
            PlanLayer { frame: yuv16, matrix: Affine::IDENTITY, opacity: 1.0, blend: Blend::Normal, fx: None, mix: None, color: None },
            PlanLayer { frame: rgbaf, matrix: Affine::scale(0.5, 0.5), opacity: 0.8, blend: Blend::Normal, fx: None, mix: None, color: None },
        ],
    };
    let image = FramePlan::Image(assembly_render::Image { w: w as usize, h: h as usize, px: f32_layer });
    for plan in [layers, image] {
        let mut a = GpuCompositor::new(&dev, &q);
        a.composite(&plan);
        let inline = a.read_output().expect("readback");
        let mut b = GpuCompositor::new(&dev, &q);
        let prep = prepare(&plan);
        assert!(prep.bytes() > 0);
        b.composite_prepared(&plan, Some(&prep));
        let prepared = b.read_output().expect("readback");
        assert!(inline == prepared, "prepared upload differs");
    }
}

/// The upload cache is keyed by pixel-buffer address, so it must keep the buffer alive: otherwise
/// a new frame allocated at a freed frame's address is drawn with the stale texture (seen as
/// whole frames from a previous composite in `crates/golden` GPU parity).
#[test]
fn upload_cache_keeps_buffers_alive() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut c = GpuCompositor::new(&dev, &q);
    let px = Arc::new(vec![200u8; 16 * 8 * 4]);
    let frame = Arc::new(VideoFrame { width: 16, height: 8, data: PixelData::Rgba8(px.clone()), ..(*yuv_frame(16, 8)).clone() });
    let plan = FramePlan::Layers {
        width: 16,
        height: 8,
        layers: vec![PlanLayer { frame, matrix: Affine::IDENTITY, opacity: 1.0, blend: Blend::Normal, fx: None, mix: None, color: None }],
    };
    c.composite(&plan);
    drop(plan);
    assert!(Arc::strong_count(&px) > 1, "cached upload must own its pixel buffer");
}

/// The WGSL tetrahedral LUT matches `Lut3d::apply` on the CPU.
#[test]
fn gpu_lut_matches_cpu_tetrahedral() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let g = GpuLut::new(&dev, &q);
    for size in [2usize, 17, 33, 65] {
        let mut lut = assembly_color::Lut3d::from_fn(size, |c| {
            [(c[0] * c[1] + c[2] * c[2]).sin(), c[1].powf(0.45) * (1.0 - 0.3 * c[0]), (c[0] - c[2]).abs() + 0.1 * c[1]]
        });
        if size == 17 {
            lut.domain_min = [-0.1, 0.0, 0.0];
            lut.domain_max = [1.2, 1.0, 2.0];
        }
        let mut s = 99u64;
        let mut px = Vec::new();
        for _ in 0..70_000 {
            for k in 0..4 {
                s ^= s << 13;
                s ^= s >> 7;
                s ^= s << 17;
                px.push(if k == 3 { 0.5 } else { (s % 10_001) as f32 / 10_000.0 * 1.2 - 0.1 });
            }
        }
        let gpu = g.apply(&lut, &px).expect("gpu lut");
        let mut worst = 0f32;
        for (i, p) in px.as_chunks::<4>().0.iter().enumerate() {
            let c = lut.apply([p[0], p[1], p[2]]);
            for k in 0..3 {
                worst = worst.max((c[k] - gpu[i * 4 + k]).abs());
            }
            assert_eq!(gpu[i * 4 + 3], 0.5);
        }
        eprintln!("LUT {size}³: max |cpu − gpu| = {worst:e}");
        assert!(worst < 1e-4, "size {size}: max |cpu - gpu| = {worst}");
    }
}

fn test_masks(scale: f32) -> Vec<assembly_render::mask::FlatMask> {
    use assembly_project::{Mask, MaskMode, MaskPath, ParamValue};
    let mut a = Mask::new("a", MaskPath::ellipse(Vec2::new(150.0, 90.0), Vec2::new(90.0, 55.0)));
    a.feather.value = ParamValue::Float(24.0);
    a.expansion.value = ParamValue::Float(6.0);
    let mut b = Mask::new("b", MaskPath::polygon(&[Vec2::new(40.0, 20.0), Vec2::new(260.0, 50.0), Vec2::new(120.0, 170.0)]));
    b.mode = MaskMode::Subtract;
    b.feather.value = ParamValue::Float(0.0);
    b.opacity.value = ParamValue::Float(70.0);
    let mut c = Mask::new("c", MaskPath::rect(200.0, 100.0, 300.0, 175.0));
    c.mode = MaskMode::Difference;
    c.inverted = true;
    c.feather.value = ParamValue::Float(3.5);
    assembly_render::mask::prepare(&[a, b, c], assembly_time::Tick(0), scale)
}

#[test]
fn gpu_mask_coverage_matches_cpu() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let g = crate::GpuMask::new(&dev, &q);
    for scale in [1.0f32, 0.5] {
        let masks = test_masks(scale);
        let (w, h) = ((320.0 * scale) as usize, (180.0 * scale) as usize);
        let cpu = assembly_render::mask::coverage(&masks, w, h).unwrap();
        let gpu = g.coverage(&masks, w, h).expect("gpu coverage");
        let worst = cpu.iter().zip(&gpu).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max);
        eprintln!("mask coverage @{scale}: max |cpu − gpu| = {worst:e}");
        assert!(worst < 2e-4, "scale {scale}: {worst}");
        assert!(cpu.iter().any(|v| *v > 0.99) && cpu.iter().any(|v| *v < 0.01) && cpu.iter().any(|v| *v > 0.2 && *v < 0.8));
    }
}

#[test]
fn gpu_masked_mix_matches_cpu() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let g = crate::GpuMask::new(&dev, &q);
    let masks = test_masks(1.0);
    let (w, h) = (320usize, 180usize);
    let original = assembly_render::Image { w, h, px: (0..w * h * 4).map(|i| ((i * 37) % 101) as f32 / 100.0).collect() };
    let mut effected = original.clone();
    effected.px.iter_mut().for_each(|v| *v = 1.0 - *v * 0.5);
    let gpu = g.mix(&masks, w, h, &original.px, &effected.px).expect("gpu mix");
    let cov = assembly_render::mask::coverage(&masks, w, h).unwrap();
    let mut cpu = effected.clone();
    assembly_render::mask::mix(&mut cpu, &original, &cov);
    let worst = cpu.px.iter().zip(&gpu).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max);
    eprintln!("masked mix: max |cpu − gpu| = {worst:e}");
    assert!(worst < 2e-4, "{worst}");
}

/// TRN-044: the two-input mix stage draws every GPU-mixed transition like the CPU plan executor
/// (A over a background, B scaled down so its canvas has transparent borders, mid-transition,
/// with a border and feather on the iris).
#[test]
fn gpu_transition_mix_matches_cpu() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut c = GpuCompositor::new(&dev, &q);
    let (w, h) = (320usize, 180usize);
    let demo = assembly_media::generators::render(
        &assembly_media::Generator::Demo(assembly_media::DemoScene::OceanSunset),
        320,
        180,
        1.0,
        24,
        assembly_time::FrameRate::FPS_24,
    );
    let rgba = Arc::new(VideoFrame::rgba8(320, 180, demo));
    let ids = [
        "iris_round",
        "iris_box",
        "iris_diamond",
        "iris_cross",
        "barn_doors",
        "linear_wipe",
        "push",
        "slide",
        "wipe",
        "film_dissolve",
        "additive_dissolve",
        "clock_wipe",
        "radial_wipe",
        "inset",
        "dip_to_color",
        "star_wipe",
        "panel_wipe",
        "plateau_wipe",
        "non_additive_dissolve",
        "luma_fade",
        "stretch_wipe",
        "neon_wipe",
        "mosaic_transition",
        "blur_dissolve",
        "burn_alpha",
        "vr_iris_wipe",
        "cross_zoom",
        "zoom_blur",
        "flash",
        "light_leak",
        "chroma_leak",
        "directional_blur_transition",
        "lens_blur",
        "radial_blur",
        "light_sweep",
        "solarize",
        "phosphor",
        "burn_chroma",
        "flare",
        "stripe",
        "whip",
        "glitch",
        "split",
        "roll",
    ];
    let mut bad = Vec::new();
    for id in ids.iter().copied().chain([
        "iris_round+border",
        "linear_wipe+border",
        "push+sharp",
        "clock_wipe+border",
        "star_wipe+border",
        "plateau_wipe+border",
        "mosaic_transition+flat",
        "vr_iris_wipe+border",
    ]) {
        let (id, border) = id.split_once('+').map_or((id, false), |(e, _)| (e, true));
        let mut e = assembly_project::find_effect(id).unwrap().instance();
        if border && id == "push" {
            e.params.get_mut("motion_blur").unwrap().value = assembly_project::ParamValue::Float(0.0);
        }
        if border && id == "mosaic_transition" {
            e.params.get_mut("dissolve").unwrap().value = assembly_project::ParamValue::Bool(false);
        }
        if border && !matches!(id, "push" | "mosaic_transition") {
            e.params.get_mut("border_width").unwrap().value = assembly_project::ParamValue::Float(4.0);
            if let Some(f) = e.params.get_mut("feather") {
                f.value = assembly_project::ParamValue::Float(3.0);
            }
            e.params.get_mut("border_color").unwrap().value = assembly_project::ParamValue::Color([0.9, 0.2, 0.1, 1.0]);
        }
        for p in [0.0, 0.3, 0.6, 1.0] {
            let gpu = assembly_render::transitions::gpu_mix(&e, p, w, h, 1.0).unwrap_or_else(|| panic!("{id} has a GPU mix"));
            let mix = assembly_render::plan::LayerMix {
                size: (w as u32, h as u32),
                a: vec![PlanLayer::new(rgba.clone(), Affine::IDENTITY, 0.9, Blend::Normal)],
                b: vec![PlanLayer::new(
                    yuv_frame(320, 180),
                    Affine::motion(Vec2::new(170.0, 95.0), Vec2::new(0.7, 0.7), 8.0, Vec2::new(160.0, 90.0)),
                    1.0,
                    Blend::Normal,
                )],
                effect: e.clone(),
                p,
                scale: 1.0,
                gpu,
            };
            let plan = FramePlan::Layers {
                width: w,
                height: h,
                layers: vec![
                    PlanLayer::new(yuv_frame(320, 180), Affine::IDENTITY, 1.0, Blend::Normal),
                    PlanLayer {
                        mix: Some(Arc::new(mix)),
                        ..PlanLayer::new(Arc::new(VideoFrame::rgba_f32(1, 1, vec![0.0; 4])), Affine::IDENTITY, 1.0, Blend::Normal)
                    },
                ],
            };
            let cpu = execute_cpu(&plan).over_black_rgba8();
            c.composite(&plan);
            let (_, _, gpu) = c.read_output().unwrap();
            let mut d: Vec<u32> =
                cpu.chunks(4).zip(gpu.chunks(4)).map(|(a, b)| (0..3).map(|k| (a[k] as i32 - b[k] as i32).unsigned_abs()).max().unwrap()).collect();
            d.sort_unstable();
            // (the rotated B and the scaled background differ by a few levels at their edges, as
            // in `gpu_matches_cpu_plan`; the mix itself adds nothing visible)
            let (p99, mean) = (d[d.len() * 99 / 100], d.iter().sum::<u32>() as f64 / d.len() as f64);
            eprintln!("{id} p {p}{}: p99 {p99}, mean {mean:.3}", if border { " border" } else { "" });
            // (motion-blurred Push / Slide average six sub-pixel card positions; the CPU solves
            // each card hit through its 3D camera in f32, a few levels off at moving edges)
            // (Whip streaks a one-sample Push: the same card edges, smeared. Glitch samples B
            // sideways with an RGB split, so the few-level edge differences of the rotated,
            // scaled B canvas above spread over three samples and its shifted bands; on aligned
            // canvases it is exact, `gpu_glitch_matches_cpu_on_aligned_canvases`)
            let tol = match id {
                "push" | "slide" | "whip" | "split" | "roll" if !border => 6,
                "glitch" => 12,
                _ => 2,
            };
            if !(p99 <= tol && mean < 1.0) {
                bad.push(format!("{id} p {p}{}: p99 {p99}, mean {mean:.3}", if border { " +" } else { "" }));
            }
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// PLY-029: the final pass keeps the composite's alpha (premultiplied sRGB, like the CPU monitor
/// frame) so the monitors can show transparent areas over a transparency grid.
#[test]
fn final_pass_keeps_alpha_like_the_cpu_monitor_frame() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut c = GpuCompositor::new(&dev, &q);
    let half = Arc::new(VideoFrame::rgba_f32(4, 4, [0.25, 0.1, 0.05, 0.5].repeat(16)));
    let plan = FramePlan::Layers {
        width: 32,
        height: 16,
        layers: vec![PlanLayer { frame: half, matrix: Affine::scale(4.0, 4.0), opacity: 1.0, blend: Blend::Normal, fx: None, mix: None, color: None }],
    };
    let cpu = execute_cpu(&plan).over_black_alpha_rgba8();
    c.composite(&plan);
    let (w, _, gpu) = c.read_output().expect("readback");
    let at = |px: &[u8], x: usize, y: usize| px[(y * w as usize + x) * 4..][..4].to_vec();
    assert_eq!(at(&gpu, 4, 8)[3], 128, "covered: the layer's alpha");
    assert_eq!(at(&gpu, 28, 8), vec![0, 0, 0, 0], "uncovered: transparent");
    for (x, y) in [(4, 8), (12, 4), (28, 8)] {
        let (g, k) = (at(&gpu, x, y), at(&cpu, x, y));
        assert!(g.iter().zip(&k).all(|(a, b)| a.abs_diff(*b) <= 1), "({x},{y}) GPU {g:?} vs CPU {k:?}");
    }
}

/// Glitch's kernel (bands, RGB split, A/B swap per band, block corruption) reproduces the CPU's
/// hashes exactly: on canvases without resampled edges every pixel matches.
#[test]
fn gpu_glitch_matches_cpu_on_aligned_canvases() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut c = GpuCompositor::new(&dev, &q);
    let (w, h) = (320usize, 180usize);
    let demo = assembly_media::generators::render(
        &assembly_media::Generator::Demo(assembly_media::DemoScene::OceanSunset),
        320,
        180,
        1.0,
        24,
        assembly_time::FrameRate::FPS_24,
    );
    let a = Arc::new(VideoFrame::rgba8(320, 180, demo));
    let b = Arc::new(VideoFrame::rgba8(320, 180, (0..320 * 180 * 4).map(|i| ((i * 7 / 4) % 251) as u8).collect()));
    let mut e = assembly_project::find_effect("glitch").unwrap().instance();
    e.params.get_mut("seed").unwrap().value = assembly_project::ParamValue::Float(17.0);
    for p in [0.2, 0.45, 0.6, 0.8] {
        let gpu = assembly_render::transitions::gpu_mix(&e, p, w, h, 1.0).unwrap();
        let mix = assembly_render::plan::LayerMix {
            size: (w as u32, h as u32),
            a: vec![PlanLayer::new(a.clone(), Affine::IDENTITY, 1.0, Blend::Normal)],
            b: vec![PlanLayer::new(b.clone(), Affine::IDENTITY, 1.0, Blend::Normal)],
            effect: e.clone(),
            p,
            scale: 1.0,
            gpu,
        };
        let frame = Arc::new(VideoFrame::rgba_f32(1, 1, vec![0.0; 4]));
        let plan = FramePlan::Layers {
            width: w,
            height: h,
            layers: vec![PlanLayer { mix: Some(Arc::new(mix)), ..PlanLayer::new(frame, Affine::IDENTITY, 1.0, Blend::Normal) }],
        };
        let cpu = execute_cpu(&plan).over_black_rgba8();
        c.composite(&plan);
        let (_, _, gpu) = c.read_output().unwrap();
        let worst = cpu.chunks(4).zip(gpu.chunks(4)).map(|(x, y)| (0..3).map(|k| x[k].abs_diff(y[k])).max().unwrap()).max().unwrap();
        assert!(worst <= 2, "p {p}: worst {worst}");
    }
}

/// Timing (release, `--ignored --nocapture`): a 1080p transition track whose two sides are decoded
/// frames. Before: the CPU mixed it (`plan::mix_image`: both sides composited on the CPU, then
/// `transitions::apply_scaled`), handing the GPU a float image to convert and upload. Now the GPU
/// mixes it.
#[test]
#[ignore]
fn bench_transitions_1080p() {
    let Some((dev, q)) = device() else { return };
    let mut c = GpuCompositor::new(&dev, &q);
    let (w, h) = (1920usize, 1080usize);
    let demo = assembly_media::generators::render(
        &assembly_media::Generator::Demo(assembly_media::DemoScene::OceanSunset),
        1920,
        1080,
        1.0,
        24,
        assembly_time::FrameRate::FPS_24,
    );
    let a = Arc::new(VideoFrame::rgba8(1920, 1080, demo));
    let b = yuv_frame(1920, 1080);
    for id in ["whip", "glitch", "split", "roll"] {
        let e = assembly_project::find_effect(id).unwrap().instance();
        let plan_at = |p: f32| {
            let mix = assembly_render::plan::LayerMix {
                size: (w as u32, h as u32),
                a: vec![PlanLayer::new(a.clone(), Affine::IDENTITY, 1.0, Blend::Normal)],
                b: vec![PlanLayer::new(b.clone(), Affine::IDENTITY, 1.0, Blend::Normal)],
                effect: e.clone(),
                p,
                scale: 1.0,
                gpu: assembly_render::transitions::gpu_mix(&e, p, w, h, 1.0).unwrap(),
            };
            Arc::new(mix)
        };
        let n = 10;
        let ps: Vec<f32> = (0..n).map(|i| 0.05 + 0.9 * i as f32 / n as f32).collect();
        let t0 = std::time::Instant::now();
        for &p in &ps {
            let img = assembly_render::plan::mix_image(&plan_at(p), None);
            let frame = VideoFrame::rgba_f32(img.w as u32, img.h as u32, img.px);
            let plan = FramePlan::Layers { width: w, height: h, layers: vec![PlanLayer::new(Arc::new(frame), Affine::IDENTITY, 1.0, Blend::Normal)] };
            let pp = prepare(&plan);
            c.composite_prepared(&plan, Some(&pp));
            let _ = dev.poll(wgpu::PollType::wait_indefinitely());
        }
        let before = t0.elapsed().as_secs_f64() * 1000.0 / n as f64;
        let t0 = std::time::Instant::now();
        for &p in &ps {
            let frame = Arc::new(VideoFrame::rgba_f32(1, 1, vec![0.0; 4]));
            let plan = FramePlan::Layers {
                width: w,
                height: h,
                layers: vec![PlanLayer { mix: Some(plan_at(p)), ..PlanLayer::new(frame, Affine::IDENTITY, 1.0, Blend::Normal) }],
            };
            c.composite(&plan);
            let _ = dev.poll(wgpu::PollType::wait_indefinitely());
        }
        let after = t0.elapsed().as_secs_f64() * 1000.0 / n as f64;
        eprintln!("1080p {id}: before (CPU mix) {before:.1} ms/frame, after (GPU mix) {after:.1} ms/frame");
    }
}
