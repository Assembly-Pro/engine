//! GPU vs CPU (`plan_color::execute_managed`) for every non-plain sequence colour setting.

use std::sync::Arc;

use assembly_color::{ColorPipeline, WorkingSpace};
use assembly_frame::{Chroma, PixelData, VideoFrame};
use assembly_geom::Affine;
use assembly_render::Blend;
use assembly_render::plan::{FramePlan, PlanLayer};
use assembly_render::plan_color::{ManagedPlan, PlanOutput, execute_managed};

use crate::GpuCompositor;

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

/// A premultiplied float frame from a straight-colour function of (x, y).
fn float_frame(w: u32, h: u32, f: impl Fn(u32, u32) -> [f32; 4]) -> Arc<VideoFrame> {
    let px = (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).flat_map(|(x, y)| {
        let c = f(x, y);
        [c[0] * c[3], c[1] * c[3], c[2] * c[3], c[3]]
    });
    Arc::new(VideoFrame::rgba_f32(w, h, px.collect()))
}

const W: usize = 320;
const H: usize = 180;

/// An opaque picture with highlights far above reference white (up to 12), a saturated BT.2020
/// patch (outside BT.709) composited Multiply, a Dissolve layer and a half-transparent caption.
fn plan(color: ColorPipeline, linear: bool, output: PlanOutput, captions: bool) -> ManagedPlan {
    let hdr = float_frame(160, 90, |x, y| {
        let k = x as f32 / 159.0;
        [12.0 * k * k, 0.4 + 3.0 * k * (y as f32 / 89.0), 0.2 + 0.5 * (1.0 - k), 1.0]
    });
    let patch = float_frame(64, 48, |x, _| [0.05, 0.9, 0.1 + x as f32 / 128.0, 1.0]);
    let speck = float_frame(80, 60, |_, y| [0.9, 0.8, 0.1 + y as f32 / 60.0, 1.0]);
    let caption = float_frame(120, 30, |x, _| if x % 20 < 14 { [1.0, 1.0, 1.0, 0.85] } else { [0.0, 0.0, 0.0, 0.5] });
    let layers = vec![
        PlanLayer::new(yuv_frame(640, 360), Affine::scale(0.5, 0.5), 1.0, Blend::Normal),
        PlanLayer::new(hdr, Affine::translate(-4.0, -4.0).then_apply(&Affine::scale(2.1, 2.1)), 0.7, Blend::Normal),
        PlanLayer::new(patch, Affine::translate(30.0, 20.0), 0.8, Blend::Multiply),
        PlanLayer::new(speck, Affine::translate(200.0, 100.0), 0.5, Blend::Dissolve),
        PlanLayer::new(float_frame(100, 40, |_, _| [0.3, 0.6, 0.9, 0.6]), Affine::translate(150.0, 10.0), 0.9, Blend::Screen),
    ];
    let overlay = if captions { vec![PlanLayer::new(caption, Affine::translate(100.0, 140.0), 1.0, Blend::Normal)] } else { Vec::new() };
    ManagedPlan { width: W, height: H, layers, color, linear, output, overlay }
}

fn settings() -> Vec<(&'static str, ColorPipeline, bool)> {
    let p = |working, wide_gamut| ColorPipeline { working, wide_gamut, auto_tone_map: true };
    vec![
        ("rec2100-pq", p(WorkingSpace::Rec2100Pq, false), true),
        ("rec2100-hlg", p(WorkingSpace::Rec2100Hlg, false), true),
        ("rec709-wide", p(WorkingSpace::Rec709, true), true),
        ("rec709-gamma", ColorPipeline::REC709, false),
    ]
}

/// (99th percentile, max) of per-pixel errors.
fn stats(mut d: Vec<f32>) -> (f32, f32) {
    d.sort_by(f32::total_cmp);
    (d[d.len() * 99 / 100], d.last().copied().unwrap_or(0.0))
}

#[test]
fn gpu_matches_cpu_for_every_sequence_colour_setting() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut c = GpuCompositor::new(&dev, &q);
    for (name, color, linear) in settings() {
        let outputs: &[PlanOutput] =
            if color.is_plain() { &[PlanOutput::Display, PlanOutput::Working] } else { &[PlanOutput::Display, PlanOutput::Working, PlanOutput::Encoded] };
        for &output in outputs {
            for captions in [false, true] {
                let m = plan(color, linear, output, captions);
                let cpu = execute_managed(&m);
                let fp = FramePlan::Managed(Box::new(m));
                let prepared = crate::prepare(&fp);
                c.composite_prepared(&fp, Some(&prepared));
                let what = format!("{name} {output:?} captions {captions}");
                if output == PlanOutput::Display {
                    let (gw, gh, gpu) = c.read_output().expect("readback");
                    assert_eq!((gw as usize, gh as usize), (W, H));
                    // the output is premultiplied sRGB: the colour over black, alpha kept
                    let want = cpu.over_black_rgba8();
                    let d: Vec<f32> = want
                        .chunks(4)
                        .zip(gpu.chunks(4))
                        .zip(cpu.px.chunks(4))
                        .map(|((a, b), p)| (0..3).map(|k| (a[k] as f32 - b[k] as f32).abs()).fold((p[3] * 255.0 - b[3] as f32).abs(), f32::max))
                        .collect();
                    let (p99, max) = stats(d);
                    eprintln!("{what}: 8-bit p99 {p99} max {max}");
                    assert!(p99 <= 1.0 && max <= 4.0, "{what}: 8-bit p99 {p99}, max {max}");
                } else {
                    let (gw, gh, gpu) = c.read_output_f32().expect("float readback");
                    assert_eq!((gw as usize, gh as usize), (W, H));
                    // relative to the value (the accumulator is half float), absolute near black
                    let d: Vec<f32> = cpu
                        .px
                        .chunks(4)
                        .zip(gpu.chunks(4))
                        .map(|(a, b)| (0..4).map(|k| (a[k] - b[k]).abs() / a[k].abs().max(1.0)).fold(0.0, f32::max))
                        .collect();
                    let (p99, max) = stats(d);
                    eprintln!("{what}: float p99 {p99} max {max}");
                    assert!(p99 <= 0.005 && max <= 0.01, "{what}: p99 {p99}, max {max}");
                }
            }
        }
    }
}

/// A Display plan's output is the texture the UI shows; it does not touch the float output.
#[test]
fn display_output_is_the_rgba8_texture() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut c = GpuCompositor::new(&dev, &q);
    let (_, color, _) = settings()[0];
    let (view, size) = c.composite(&FramePlan::Managed(Box::new(plan(color, true, PlanOutput::Display, true))));
    assert_eq!(view.texture().format(), crate::OUTPUT_FORMAT);
    assert_eq!(size, (W as u32, H as u32));
    assert!(c.read_output_f32().is_none());
    let (view, _) = c.composite(&FramePlan::Managed(Box::new(plan(color, true, PlanOutput::Encoded, false))));
    assert_eq!(view.texture().format(), crate::seqcolor::HDR_OUTPUT_FORMAT);
}

#[test]
fn half_floats_decode() {
    for v in [0.0f32, 1.0, 0.5, 0.123, 65504.0, -2.0, 1e-5, 12.75] {
        let back = crate::seqcolor::f16_to_f32(crate::f32_to_f16(v));
        assert!((back - v).abs() <= v.abs() * 1e-3 + 1e-6, "{v} → {back}");
    }
}

/// End to end: a project's HDR media (read as PQ and HLG) in every non-plain sequence setting is
/// planned as GPU layers (no CPU-converted images) and the GPU picture is the CPU render's.
#[test]
fn hdr_media_in_non_plain_sequences_renders_on_the_gpu_like_the_cpu() {
    use assembly_color::ColorSpace;
    use assembly_media::generators::GeneratorSource;
    use assembly_media::{DemoScene, MediaSource, SharedSource};
    use assembly_project::{ItemKind, Label, MediaClip, MediaRef, ParamValue, Project, SequenceSettings, TrackKind};
    use assembly_render::{RenderOptions, SourceMap};
    use assembly_time::{FrameRate, Tick, TimeRange};

    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut c = GpuCompositor::new(&dev, &q);
    let r = FrameRate::FPS_24;
    for (name, color, linear) in settings() {
        let mut p = Project::new("e2e");
        let mut map = SourceMap::default();
        let mut add = |p: &mut Project, scene: DemoScene, cs: ColorSpace| {
            let g = GeneratorSource::demo(scene);
            let info = g.info().clone();
            let interpret = assembly_project::Interpretation { color_space: Some(cs), ..Default::default() };
            let clip = MediaClip {
                media: MediaRef::Generator(g.generator.clone()),
                info: info.clone(),
                interpret,
                mark_in: None,
                mark_out: None,
                markers: vec![],
                offline: false,
                proxy: None,
                identity: None,
            };
            let id = p.add_item(&info.name, Label::Iris, ItemKind::Media(clip), None);
            map.0.insert(id, Arc::new(g) as SharedSource);
            id
        };
        let ocean = add(&mut p, DemoScene::OceanSunset, ColorSpace::Rec2100Pq);
        let city = add(&mut p, DemoScene::CityNight, ColorSpace::Rec2100Hlg);
        let st = SequenceSettings { width: 320, height: 180, frame_rate: r, color, composite_linear: linear, ..Default::default() };
        let seq = p.new_sequence("s", st, 2, 0, None);
        for (track, item, opacity) in [(0, ocean, 100.0), (1, city, 55.0)] {
            let mut ti = p.make_track_item(item, TrackKind::Video, Tick::ZERO, TimeRange::new(Tick::ZERO, r.tick_of(48)), r).expect("track item");
            ti.scale_to_frame = true;
            ti.effect_mut("opacity").expect("opacity").params.get_mut("opacity").expect("param").value = ParamValue::Float(opacity);
            p.sequence_mut(seq).expect("seq").video_tracks[track].items.push(ti);
        }
        for working_output in [false, true] {
            let opts = RenderOptions { working_output, ..Default::default() };
            let plan = assembly_render::plan::plan_frame(&p, seq, r.tick_of(5), opts, &map);
            let FramePlan::Managed(m) = &plan else { panic!("{name}: managed plan") };
            assert!(m.layers.iter().all(|l| !matches!(l.frame.data, PixelData::RgbaF32(_))), "{name}: every layer decoded on the GPU");
            let cpu = assembly_render::render_sequence(&p, seq, r.tick_of(5), opts, &map);
            c.composite(&plan);
            let d: Vec<f32> = if working_output {
                let (_, _, gpu) = c.read_output_f32().expect("float readback");
                cpu.px.chunks(4).zip(gpu.chunks(4)).map(|(a, b)| (0..4).map(|k| (a[k] - b[k]).abs() / a[k].abs().max(1.0)).fold(0.0, f32::max)).collect()
            } else {
                let (_, _, gpu) = c.read_output().expect("readback");
                cpu.over_black_rgba8()
                    .chunks(4)
                    .zip(gpu.chunks(4))
                    .map(|(a, b)| (0..3).map(|k| (a[k] as f32 - b[k] as f32).abs()).fold(0.0, f32::max))
                    .collect()
            };
            let (p99, max) = stats(d);
            eprintln!("{name} working {working_output}: p99 {p99} max {max}");
            if working_output {
                assert!(p99 <= 0.01, "{name}: p99 {p99}, max {max}");
            } else {
                assert!(p99 <= 1.0 && max <= 3.0, "{name}: 8-bit p99 {p99}, max {max}");
            }
        }
    }
}

/// Timing (release: `cargo test --release -p assembly-gpu hdr_sequence_timing -- --ignored
/// --nocapture`): a 1080p HLG sequence frame (PQ + HLG media, two tracks), the CPU render vs
/// planning + GPU compositing.
#[test]
#[ignore = "timing: run in release"]
fn hdr_sequence_timing() {
    use assembly_color::ColorSpace;
    use assembly_media::generators::GeneratorSource;
    use assembly_media::{DemoScene, MediaSource, SharedSource};
    use assembly_project::{ItemKind, Label, MediaClip, MediaRef, ParamValue, Project, SequenceSettings, TrackKind};
    use assembly_render::{RenderOptions, SourceMap};
    use assembly_time::{FrameRate, Tick, TimeRange};

    let Some((dev, q)) = device() else { return };
    let mut c = GpuCompositor::new(&dev, &q);
    let r = FrameRate::FPS_24;
    let mut p = Project::new("timing");
    let mut map = SourceMap::default();
    let mut add = |p: &mut Project, scene: DemoScene, cs: ColorSpace| {
        let g = GeneratorSource::demo(scene);
        let info = g.info().clone();
        let interpret = assembly_project::Interpretation { color_space: Some(cs), ..Default::default() };
        let clip = MediaClip {
            media: MediaRef::Generator(g.generator.clone()),
            info: info.clone(),
            interpret,
            mark_in: None,
            mark_out: None,
            markers: vec![],
            offline: false,
            proxy: None,
            identity: None,
        };
        let id = p.add_item(&info.name, Label::Iris, ItemKind::Media(clip), None);
        map.0.insert(id, Arc::new(g) as SharedSource);
        id
    };
    let ocean = add(&mut p, DemoScene::OceanSunset, ColorSpace::Rec2100Pq);
    let city = add(&mut p, DemoScene::CityNight, ColorSpace::Rec2100Hlg);
    let color = ColorPipeline { working: WorkingSpace::Rec2100Hlg, wide_gamut: false, auto_tone_map: true };
    let st = SequenceSettings { width: 1920, height: 1080, frame_rate: r, color, ..Default::default() };
    let seq = p.new_sequence("s", st, 2, 0, None);
    for (track, item, opacity) in [(0, ocean, 100.0), (1, city, 55.0)] {
        let mut ti = p.make_track_item(item, TrackKind::Video, Tick::ZERO, TimeRange::new(Tick::ZERO, r.tick_of(48)), r).expect("track item");
        ti.scale_to_frame = true;
        ti.effect_mut("opacity").expect("opacity").params.get_mut("opacity").expect("param").value = ParamValue::Float(opacity);
        p.sequence_mut(seq).expect("seq").video_tracks[track].items.push(ti);
    }
    let opts = RenderOptions::default();
    let n = 20;
    for f in 0..3 {
        let _ = assembly_render::render_sequence(&p, seq, r.tick_of(f), opts, &map);
        c.composite(&assembly_render::plan::plan_frame(&p, seq, r.tick_of(f), opts, &map));
        let _ = c.read_output();
    }
    let t0 = std::time::Instant::now();
    for f in 0..n {
        let _ = assembly_render::render_sequence(&p, seq, r.tick_of(f % 40), opts, &map);
    }
    let cpu = t0.elapsed().as_secs_f64() * 1000.0 / n as f64;
    let t0 = std::time::Instant::now();
    for f in 0..n {
        let plan = assembly_render::plan::plan_frame(&p, seq, r.tick_of(f % 40), opts, &map);
        c.composite(&plan);
        let _ = c.read_output();
    }
    let gpu = t0.elapsed().as_secs_f64() * 1000.0 / n as f64;
    println!("1080p HLG sequence, 2 HDR tracks: CPU render {cpu:.1} ms/frame, plan + GPU composite + readback {gpu:.1} ms/frame");
}
