//! GPU colour input stage vs the CPU reference (`LayerColor::decode`), per source colour space.

use super::*;
use assembly_color::{ColorInfo, ColorPipeline, ColorSpace, Primaries, WorkingSpace};
use assembly_geom::{Affine, Vec2};
use assembly_render::plan::{LayerColor, execute_cpu};

fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).ok()?;
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()
}

fn color(cs: ColorSpace, range: Range, pipe: ColorPipeline, peak: Option<f32>) -> LayerColor {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (cs, range, pipe, peak.map(|p| p as u32)).hash(&mut h);
    LayerColor { transform: assembly_render::colorman::input_transform(cs, range, &pipe, peak), key: h.finish() }
}

/// A 10-bit Y'CbCr frame covering the whole code range (super-blacks / -whites and saturated
/// chroma included), `chroma` subsampled.
fn yuv10(w: u32, h: u32, chroma: Chroma, info: ColorInfo) -> Arc<VideoFrame> {
    let (sx, sy) = chroma.shifts();
    let (cw, ch) = (w.div_ceil(1 << sx), h.div_ceil(1 << sy));
    let y: Vec<u16> = (0..w * h).map(|i| ((i % w) * 1023 / (w - 1)) as u16).collect();
    let u: Vec<u16> = (0..cw * ch).map(|i| (64 + (i / cw) * 896 / ch.max(2)) as u16).collect();
    let v: Vec<u16> = (0..cw * ch).map(|i| (960 - (i % cw) * 896 / cw.max(2) + (i / cw) % 3) as u16).collect();
    Arc::new(VideoFrame {
        width: w,
        height: h,
        data: PixelData::Yuv16 { planes: [Arc::new(y), Arc::new(u), Arc::new(v)], chroma, bits: 10, alpha: None },
        color: info,
        par: (1, 1),
        pts: Default::default(),
    })
}

fn info_of(cs: ColorSpace) -> ColorInfo {
    let mut i = ColorInfo::REC709;
    i.matrix = if matches!(cs.gamut(), assembly_color::Gamut::Bt709) { assembly_color::Matrix::Bt709 } else { assembly_color::Matrix::Bt2020Ncl };
    match cs {
        ColorSpace::Rec2100Hlg => (i.transfer, i.primaries) = (Transfer::Hlg, Primaries::Bt2020),
        ColorSpace::Rec2100Pq => (i.transfer, i.primaries) = (Transfer::Pq, Primaries::Bt2020),
        _ => {}
    }
    i
}

/// Largest error of `gpu` against `cpu` (linear), relative above 1.0.
fn max_err(cpu: &[f32], gpu: &[f32]) -> (f32, usize) {
    let mut worst = (0.0f32, 0usize);
    for (i, (c, g)) in cpu.iter().zip(gpu).enumerate() {
        let e = (c - g).abs() / c.abs().max(1.0);
        if e > worst.0 || e.is_nan() {
            worst = (e, i);
        }
    }
    worst
}

const PIPES: [ColorPipeline; 4] = [
    ColorPipeline::REC709,
    ColorPipeline { working: WorkingSpace::Rec709, wide_gamut: false, auto_tone_map: false },
    ColorPipeline { working: WorkingSpace::Rec709, wide_gamut: true, auto_tone_map: true },
    ColorPipeline { working: WorkingSpace::Rec2100Pq, wide_gamut: false, auto_tone_map: true },
];

/// Every source colour space × pipeline: the per-pixel conversion of a full-code-range 10-bit
/// 4:4:4 frame (chroma sampled at its texels, so the stage is compared alone) matches the CPU
/// within half-float precision.
#[test]
fn color_input_matches_cpu_for_every_space() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut c = GpuCompositor::new(&dev, &q);
    let mut report = Vec::new();
    for pipe in PIPES {
        for cs in ColorSpace::ALL {
            for range in [Range::Limited, Range::Full] {
                let info = ColorInfo { range, ..info_of(cs) };
                let f = yuv10(64, 48, Chroma::C444, info);
                let lc = color(cs, range, pipe, (cs == ColorSpace::Rec2100Pq).then_some(4000.0));
                let cpu = lc.decode(&f, 1).px;
                let gpu = convert_readback_any(&mut c, &f, &lc);
                let (e, i) = max_err(&cpu, &gpu);
                report.push(format!("{pipe:?} {cs:?} {range:?}: {e:.5} at {i} (cpu {} gpu {})", cpu[i], gpu[i]));
                assert!(e < 4e-3, "{}", report.last().map_or("", String::as_str));
            }
        }
    }
    eprintln!("{}", report.join("\n"));
}

fn convert_readback_any(c: &mut GpuCompositor, f: &Arc<VideoFrame>, lc: &LayerColor) -> Vec<f32> {
    color::convert_readback(c, f, lc).expect("readback")
}

/// RGBA8 (a Display P3 still) and linear float sources.
#[test]
fn color_input_matches_cpu_for_rgb_sources() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut c = GpuCompositor::new(&dev, &q);
    let (w, h) = (64u32, 32u32);
    let rgba8: Vec<u8> = (0..w * h).flat_map(|i| [(i % 256) as u8, (i * 7 % 256) as u8, (255 - i % 256) as u8, if i % 5 == 0 { 128 } else { 255 }]).collect();
    let f8 = Arc::new(VideoFrame::rgba8(w, h, rgba8));
    let float: Vec<f32> = (0..w * h)
        .flat_map(|i| {
            let a = if i % 4 == 0 { 0.5 } else { 1.0 };
            [(i % 61) as f32 / 20.0 * a, (i % 13) as f32 / 12.0 * a, (i % 7) as f32 / 9.0 * a, a]
        })
        .collect();
    let ff = Arc::new(VideoFrame::rgba_f32(w, h, float));
    for pipe in PIPES {
        for cs in [ColorSpace::P3D65, ColorSpace::Rec2020, ColorSpace::SLog3SGamut3Cine, ColorSpace::Rec2100Hlg, ColorSpace::Rec2100Pq] {
            for f in [&f8, &ff] {
                let lc = color(cs, Range::Full, pipe, None);
                let cpu = lc.decode(f, 1).px;
                let gpu = convert_readback_any(&mut c, f, &lc);
                let (e, i) = max_err(&cpu, &gpu);
                assert!(e < 4e-3, "{pipe:?} {cs:?} {:?}: {e} at {i} (cpu {} gpu {})", std::mem::discriminant(&f.data), cpu[i], gpu[i]);
            }
        }
    }
}

/// Whole-plan parity (the compositor tolerance of `gpu_matches_cpu_plan`): an iPhone-style HLG
/// 4:2:0 layer, a P3 still over it, an S-Log3 layer with a blend mode, and a PQ layer, scaled
/// and rotated.
#[test]
fn managed_layers_composite_like_the_cpu() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut c = GpuCompositor::new(&dev, &q);
    let (w, h) = (320usize, 180usize);
    let pipe = ColorPipeline::REC709;
    let hlg = yuv10(640, 360, Chroma::C420, info_of(ColorSpace::Rec2100Hlg));
    let pq = yuv10(320, 180, Chroma::C420, info_of(ColorSpace::Rec2100Pq));
    let slog = yuv10(320, 180, Chroma::C422, ColorInfo::REC709);
    let still: Vec<u8> = (0..160 * 90).flat_map(|i: u32| [(i % 160 * 255 / 160) as u8, 40, (i / 160 * 255 / 90) as u8, 255]).collect();
    let still = Arc::new(VideoFrame::rgba8(160, 90, still));
    let layer = |f: &Arc<VideoFrame>, cs: ColorSpace, range: Range, m: Affine, op: f32, blend: Blend| PlanLayer {
        color: Some(Arc::new(color(cs, range, pipe, None))),
        ..PlanLayer::new(f.clone(), m, op, blend)
    };
    let plan = FramePlan::Layers {
        width: w,
        height: h,
        layers: vec![
            layer(&hlg, ColorSpace::Rec2100Hlg, Range::Limited, Affine::scale(0.5, 0.5), 1.0, Blend::Normal),
            layer(
                &still,
                ColorSpace::P3D65,
                Range::Full,
                Affine::motion(Vec2::new(200.0, 100.0), Vec2::new(0.8, 0.8), 12.0, Vec2::new(80.0, 45.0)),
                0.7,
                Blend::Normal,
            ),
            layer(&slog, ColorSpace::SLog3SGamut3Cine, Range::Limited, Affine::translate(100.0, 0.0), 0.8, Blend::Screen),
            layer(&pq, ColorSpace::Rec2100Pq, Range::Limited, Affine::scale(0.4, 0.4), 1.0, Blend::Normal),
        ],
    };
    let cpu = execute_cpu(&plan).over_black_rgba8();
    c.composite(&plan);
    let (_, _, gpu) = c.read_output().expect("readback");
    let mut diffs: Vec<u32> =
        cpu.chunks(4).zip(gpu.chunks(4)).map(|(a, b)| (0..3).map(|k| (a[k] as i32 - b[k] as i32).unsigned_abs()).max().unwrap_or(0)).collect();
    diffs.sort_unstable();
    let p99 = diffs[diffs.len() * 99 / 100];
    let mean = diffs.iter().sum::<u32>() as f64 / diffs.len() as f64;
    eprintln!("managed plan: p99 {p99}, mean {mean:.3}, max {}", diffs[diffs.len() - 1]);
    assert!(p99 <= 6 && mean < 1.5, "p99 {p99}, mean {mean}");
    // a paused frame converts nothing again and uploads nothing
    let before = c.uploaded_bytes;
    c.composite(&plan);
    assert_eq!(c.uploaded_bytes, before);
}

/// A colour-managed layer with effects: the effect stage starts from the converted picture
/// (decimated by 2, as playback at 1/2 does), as `effect_image_with` does on the CPU.
#[test]
fn managed_layer_with_effects_composites_like_the_cpu() {
    use assembly_project::{ParamValue, find_effect};
    use assembly_render::effects::FxCtx;
    use assembly_render::gpufx::FxOp;
    use assembly_render::plan::LayerFx;
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut c = GpuCompositor::new(&dev, &q);
    let cx = FxCtx {
        t: assembly_time::Tick::ZERO,
        px_scale: 0.5,
        seconds: 0.0,
        timecode: "",
        clip_name: "",
        project: None,
        env: None,
        working: WorkingSpace::Rec709,
        unclamped: false,
    };
    let mut tint = find_effect("tint").expect("tint").instance();
    if let Some(p) = tint.params.get_mut("amount") {
        p.value = ParamValue::Float(60.0);
    }
    let ops: Vec<FxOp> = FxOp::eval(&tint, &cx, 160, 90).into_iter().collect();
    assert!(!ops.is_empty());
    let hlg = yuv10(320, 180, Chroma::C420, info_of(ColorSpace::Rec2100Hlg));
    let lfx = LayerFx { size: (160, 90), decimation: 2, ops, unclamped: false, backdrop: false };
    let plan = FramePlan::Layers {
        width: 320,
        height: 180,
        layers: vec![PlanLayer {
            fx: Some(Arc::new(lfx)),
            color: Some(Arc::new(color(ColorSpace::Rec2100Hlg, Range::Limited, ColorPipeline::REC709, None))),
            ..PlanLayer::new(hlg, Affine::scale(2.0, 2.0), 1.0, Blend::Normal)
        }],
    };
    let cpu = execute_cpu(&plan).over_black_rgba8();
    c.composite(&plan);
    let (_, _, gpu) = c.read_output().expect("readback");
    // interior only: the magnified working image's outermost pixels differ on the plain path too
    // (p99 20 there for this frame; production plans grow the image so its edge falls outside)
    let mut diffs: Vec<u32> = cpu
        .chunks(4)
        .zip(gpu.chunks(4))
        .enumerate()
        .filter(|(i, _)| (2..318).contains(&(i % 320)) && (2..178).contains(&(i / 320)))
        .map(|(_, (a, b))| (0..3).map(|k| (a[k] as i32 - b[k] as i32).unsigned_abs()).max().unwrap_or(0))
        .collect();
    diffs.sort_unstable();
    let p99 = diffs[diffs.len() * 99 / 100];
    let mean = diffs.iter().sum::<u32>() as f64 / diffs.len() as f64;
    eprintln!("managed + fx: p99 {p99}, mean {mean:.3}, max {}", diffs[diffs.len() - 1]);
    assert!(p99 <= 6 && mean < 1.5, "p99 {p99}, mean {mean}");
}
