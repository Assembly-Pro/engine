//! Nested sequences on the GPU: a nested sequence planned as its own layers (`plan::push_nested`)
//! is drawn into an offscreen canvas, its clip's effects run on that canvas and it is placed with
//! the clip's Motion / opacity / blend mode, matching the CPU plan executor and the CPU renderer.

use super::*;
use assembly_media::generators::GeneratorSource;
use assembly_media::{DemoScene, Generator, MediaSource};
use assembly_project::{ClipId, ItemId, ItemKind, Label, MediaClip, MediaRef, MulticamSel, ParamValue, Project, SequenceSettings, TrackKind};
use assembly_render::plan::{execute_cpu, plan_frame};
use assembly_render::{RenderOptions, SourceMap, render_sequence};
use assembly_time::{FrameRate, TICKS_PER_SECOND, Tick, TimeRange};

const R: FrameRate = FrameRate::FPS_24;

fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).ok()?;
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()
}

fn media(p: &mut Project, map: &mut SourceMap, g: GeneratorSource) -> ItemId {
    let info = g.info().clone();
    let clip = MediaClip {
        media: MediaRef::Generator(g.generator.clone()),
        info: info.clone(),
        interpret: Default::default(),
        mark_in: None,
        mark_out: None,
        markers: vec![],
        offline: false,
        proxy: None,
        identity: None,
    };
    let id = p.add_item(&info.name, Label::Iris, ItemKind::Media(clip), None);
    map.0.insert(id, Arc::new(g) as assembly_media::SharedSource);
    id
}

fn place(p: &mut Project, seq: ItemId, track: usize, item: ItemId, scale_to_frame: bool) -> ClipId {
    let mut ti = p.make_track_item(item, TrackKind::Video, Tick::ZERO, TimeRange::new(Tick::ZERO, R.tick_of(48)), R).unwrap();
    ti.scale_to_frame = scale_to_frame;
    let id = ti.id;
    p.sequence_mut(seq).unwrap().video_tracks[track].items.push(ti);
    id
}

fn set(p: &mut Project, seq: ItemId, clip: ClipId, effect: &str, param: &str, v: ParamValue) {
    let (_, it) = p.sequence_mut(seq).unwrap().find_item_mut(clip).unwrap();
    if it.effect(effect).is_none() {
        it.effects.push(assembly_project::find_effect(effect).unwrap().instance());
    }
    it.effect_mut(effect).unwrap().params.get_mut(param).unwrap().value = v;
}

/// Outer 320×180: ocean on V1, the nested 256×144 sequence on V2 (90 %, turned 7°, 80 % Screen).
/// Inside: ocean on V1, a small turned red matte at 60 % in Multiply on V2.
fn fixture() -> (Project, SourceMap, ItemId, ClipId) {
    let mut p = Project::new("nest");
    let mut map = SourceMap::default();
    let red = media(&mut p, &mut map, GeneratorSource::new(Generator::ColorMatte { color: [1.0, 0.1, 0.0, 1.0] }, 320, 180, R, Tick(10 * TICKS_PER_SECOND)));
    let ocean = media(&mut p, &mut map, GeneratorSource::demo(DemoScene::OceanSunset));
    let inner = p.new_sequence("inner", SequenceSettings { width: 256, height: 144, frame_rate: R, ..Default::default() }, 2, 0, None);
    place(&mut p, inner, 0, ocean, true);
    let top = place(&mut p, inner, 1, red, true);
    set(&mut p, inner, top, "motion", "scale", ParamValue::Float(40.0));
    set(&mut p, inner, top, "motion", "rotation", ParamValue::Float(20.0));
    set(&mut p, inner, top, "opacity", "opacity", ParamValue::Float(60.0));
    set(&mut p, inner, top, "opacity", "blend", ParamValue::Choice(Blend::Multiply.index()));
    let outer = p.new_sequence("outer", SequenceSettings { width: 320, height: 180, frame_rate: R, ..Default::default() }, 2, 0, None);
    place(&mut p, outer, 0, ocean, true);
    let nest = place(&mut p, outer, 1, inner, false);
    set(&mut p, outer, nest, "motion", "scale", ParamValue::Float(90.0));
    set(&mut p, outer, nest, "motion", "rotation", ParamValue::Float(7.0));
    set(&mut p, outer, nest, "opacity", "opacity", ParamValue::Float(80.0));
    set(&mut p, outer, nest, "opacity", "blend", ParamValue::Choice(Blend::Screen.index()));
    (p, map, outer, nest)
}

/// p99 and mean of the per-pixel max channel difference.
fn diff(a: &[u8], b: &[u8]) -> (u32, f64) {
    let mut d: Vec<u32> = a.chunks(4).zip(b.chunks(4)).map(|(a, b)| (0..3).map(|k| (a[k] as i32 - b[k] as i32).unsigned_abs()).max().unwrap()).collect();
    d.sort_unstable();
    (d[d.len() * 99 / 100], d.iter().sum::<u32>() as f64 / d.len() as f64)
}

/// The GPU against the CPU plan executor and the CPU renderer. A nested picture is resampled
/// twice (its layers onto the canvas, the canvas onto the frame), and each GPU resampling is a few
/// levels off the CPU's at textured detail (`gpu_matches_cpu_plan`: p99 6; this inner sequence
/// alone at 0.45: p99 7), so the reduced-resolution nests allow p99 12. The mean stays low.
fn check(c: &mut GpuCompositor, p: &Project, map: &SourceMap, seq: ItemId, scale: f32, what: &str) {
    let opts = RenderOptions { scale, ..Default::default() };
    let t = R.tick_of(10);
    let plan = plan_frame(p, seq, t, opts, map);
    let FramePlan::Layers { layers, .. } = &plan else { panic!("{what}: GPU-drawable") };
    assert!(layers.last().is_some_and(|l| l.mix.is_some()), "{what}: nested canvas on the GPU");
    let planned = execute_cpu(&plan).over_black_rgba8();
    let reference = render_sequence(p, seq, t, opts, map).over_black_rgba8();
    c.composite(&plan);
    let (_, _, gpu) = c.read_output().unwrap();
    let (p99, mean) = diff(&planned, &gpu);
    eprintln!("{what} @{scale}: GPU vs CPU plan p99 {p99}, mean {mean:.3}");
    let tol = if scale < 1.0 { 12 } else { 6 };
    assert!(p99 <= tol && mean < 1.5, "{what} @{scale}: GPU vs CPU plan p99 {p99}, mean {mean}");
    let (p99, mean) = diff(&reference, &gpu);
    eprintln!("{what} @{scale}: GPU vs CPU render p99 {p99}, mean {mean:.3}");
    assert!(p99 <= tol && mean < 1.5, "{what} @{scale}: GPU vs CPU render p99 {p99}, mean {mean}");
}

#[test]
fn gpu_nested_sequences_match_cpu() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut c = GpuCompositor::new(&dev, &q);
    let (mut p, map, outer, nest) = fixture();
    for scale in [1.0, 0.5] {
        check(&mut c, &p, &map, outer, scale, "plain nest");
    }
    // the clip's effects on the nested canvas (crop, blur, colour grade)
    set(&mut p, outer, nest, "crop", "left", ParamValue::Float(12.0));
    set(&mut p, outer, nest, "gaussian_blur", "blurriness", ParamValue::Float(6.0));
    set(&mut p, outer, nest, "color_grade", "exposure", ParamValue::Float(0.5));
    for scale in [1.0, 0.5] {
        check(&mut c, &p, &map, outer, scale, "nest + effects");
    }
    // a multi-camera clip showing angle 1 (the red matte's track), effects kept
    p.sequence_mut(outer).unwrap().find_item_mut(nest).unwrap().1.multicam = Some(MulticamSel { enabled: true, angle: 1 });
    for scale in [1.0, 0.5] {
        check(&mut c, &p, &map, outer, scale, "multicam angle");
    }
    // the outer sequence nested once more (a nest inside a nest)
    let wrap = p.new_sequence("wrap", SequenceSettings { width: 320, height: 180, frame_rate: R, ..Default::default() }, 1, 0, None);
    let w = place(&mut p, wrap, 0, outer, false);
    set(&mut p, wrap, w, "motion", "scale", ParamValue::Float(75.0));
    set(&mut p, wrap, w, "motion", "position", ParamValue::Vec2(assembly_geom::Vec2::new(150.0, 100.0)));
    check(&mut c, &p, &map, wrap, 1.0, "nest in a nest");
}

/// A paused frame composited again reuses the nested canvas instead of drawing it again; a
/// changed frame draws it.
#[test]
fn unchanged_nested_canvas_is_reused() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut c = GpuCompositor::new(&dev, &q);
    let (p, map, outer, _) = fixture();
    let plan = plan_frame(&p, outer, R.tick_of(10), RenderOptions::default(), &map);
    c.composite(&plan);
    let first = c.read_output().unwrap().2;
    let drawn = c.mixes_drawn;
    c.composite(&plan);
    assert_eq!(c.mixes_drawn, drawn, "same plan: the canvas is reused");
    assert_eq!(c.read_output().unwrap().2, first);
    let later = plan_frame(&p, outer, R.tick_of(30), RenderOptions::default(), &map);
    c.composite(&later);
    assert_eq!(c.mixes_drawn, drawn + 1, "a different frame draws the canvas again");
}

/// A cross dissolve between clips below 100 % opacity: the GPU mixes the sides like the CPU.
#[test]
fn gpu_cross_dissolve_with_semi_transparent_sides_matches_cpu() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut c = GpuCompositor::new(&dev, &q);
    let mut p = Project::new("dissolve");
    let mut map = SourceMap::default();
    let red = media(&mut p, &mut map, GeneratorSource::new(Generator::ColorMatte { color: [1.0, 0.1, 0.0, 1.0] }, 320, 180, R, Tick(10 * TICKS_PER_SECOND)));
    let ocean = media(&mut p, &mut map, GeneratorSource::demo(DemoScene::OceanSunset));
    let seq = p.new_sequence("s", SequenceSettings { width: 320, height: 180, frame_rate: R, ..Default::default() }, 2, 0, None);
    place(&mut p, seq, 0, red, true);
    let a = place(&mut p, seq, 1, ocean, true);
    let mut ti = p.make_track_item(red, TrackKind::Video, R.tick_of(24), TimeRange::new(Tick::ZERO, R.tick_of(24)), R).unwrap();
    ti.scale_to_frame = true;
    let b = ti.id;
    let s = p.sequence_mut(seq).unwrap();
    s.video_tracks[1].items[0].duration = R.tick_of(24);
    s.video_tracks[1].items.push(ti);
    s.video_tracks[1].transitions.push(assembly_project::Transition {
        id: assembly_project::TransitionId(9_100),
        effect: assembly_project::find_effect("cross_dissolve").unwrap().instance(),
        start: R.tick_of(12),
        duration: R.tick_of(24),
        from: Some(a),
        to: Some(b),
        align: Default::default(),
        reverse: false,
    });
    set(&mut p, seq, a, "opacity", "opacity", ParamValue::Float(60.0));
    set(&mut p, seq, b, "opacity", "opacity", ParamValue::Float(40.0));
    set(&mut p, seq, b, "motion", "scale", ParamValue::Float(70.0));
    for frame in [14, 24, 33] {
        let t = R.tick_of(frame);
        let plan = plan_frame(&p, seq, t, RenderOptions::default(), &map);
        let reference = render_sequence(&p, seq, t, RenderOptions::default(), &map).over_black_rgba8();
        c.composite(&plan);
        let (_, _, gpu) = c.read_output().unwrap();
        let (p99, mean) = diff(&reference, &gpu);
        eprintln!("semi-transparent dissolve frame {frame}: p99 {p99}, mean {mean:.3}");
        assert!(p99 <= 2 && mean < 1.0, "frame {frame}: p99 {p99}, mean {mean}");
    }
}

/// Timing (release, `--ignored --nocapture`): a 1080p multi-camera clip (angle repositioned,
/// cropped, colour grade-graded) over a background. Before: the plan rendered the clip on the CPU
/// (`render_clip` = `item_layer`), converted it to half floats and uploaded it. Now: the angle's
/// frame is a GPU layer inside the canvas and Crop + colour grade run on the effect stage.
#[test]
#[ignore]
fn bench_nested_multicam_1080p() {
    let Some((dev, q)) = device() else { return };
    let mut c = GpuCompositor::new(&dev, &q);
    let mut p = Project::new("bench");
    let mut map = SourceMap::default();
    let src = |g| GeneratorSource::new(g, 1920, 1080, R, Tick(10 * TICKS_PER_SECOND));
    let ocean = media(&mut p, &mut map, src(Generator::Demo(DemoScene::OceanSunset)));
    let bars = media(&mut p, &mut map, src(Generator::BarsAndTone));
    let cams = p.new_sequence("cams", SequenceSettings { width: 1920, height: 1080, frame_rate: R, ..Default::default() }, 2, 0, None);
    place(&mut p, cams, 0, bars, true);
    place(&mut p, cams, 1, ocean, true);
    let edit = p.new_sequence("edit", SequenceSettings { width: 1920, height: 1080, frame_rate: R, ..Default::default() }, 2, 0, None);
    place(&mut p, edit, 0, bars, true);
    let clip = place(&mut p, edit, 1, cams, false);
    p.sequence_mut(edit).unwrap().find_item_mut(clip).unwrap().1.multicam = Some(MulticamSel { enabled: true, angle: 1 });
    set(&mut p, edit, clip, "motion", "position", ParamValue::Vec2(assembly_geom::Vec2::new(625.0, 540.0)));
    set(&mut p, edit, clip, "crop", "left", ParamValue::Float(6.25));
    set(&mut p, edit, clip, "crop", "right", ParamValue::Float(8.0));
    set(&mut p, edit, clip, "color_grade", "blacks", ParamValue::Float(-17.0));
    set(&mut p, edit, clip, "color_grade", "exposure", ParamValue::Float(0.3));
    let opts = RenderOptions::default();
    let n = 20;
    let time = |f: &mut dyn FnMut(i64)| {
        f(0);
        let t0 = std::time::Instant::now();
        for i in 1..=n {
            f(i);
        }
        t0.elapsed().as_secs_f64() * 1000.0 / n as f64
    };
    let tick = |i: i64| R.tick_of(i % 40);
    let before = time(&mut |i| {
        let img = assembly_render::render_clip(&p, edit, clip, tick(i), opts, &map).unwrap();
        let frame = Arc::new(VideoFrame::rgba_f32(img.w as u32, img.h as u32, img.px));
        let prep = prepare_frame(&frame);
        let bottom = plan_frame(&p, edit, tick(i), opts, &map);
        let FramePlan::Layers { width, height, mut layers } = bottom else { panic!() };
        layers.truncate(1);
        layers.push(PlanLayer::new(frame, assembly_geom::Affine::IDENTITY, 1.0, Blend::Normal));
        let plan = FramePlan::Layers { width, height, layers };
        let mut pp = prepare(&plan);
        if let Some(slot) = pp.layers.get_mut(1) {
            *slot = prep;
        }
        c.composite_prepared(&plan, Some(&pp));
        let _ = dev.poll(wgpu::PollType::wait_indefinitely());
    });
    let after = time(&mut |i| {
        let plan = plan_frame(&p, edit, tick(i), opts, &map);
        let pp = prepare(&plan);
        c.composite_prepared(&plan, Some(&pp));
        let _ = dev.poll(wgpu::PollType::wait_indefinitely());
    });
    // the decode share of both (planning the background + angle frames alone)
    let decode = time(&mut |i| {
        let _ = plan_frame(&p, cams, tick(i), RenderOptions::default(), &map);
    });
    eprintln!("1080p multicam clip (crop + Color Grade): before {before:.1} ms/frame, after {after:.1} ms/frame (decoding both sources alone {decode:.1} ms)");
}

/// gputransitions × gpucompose (integration): an adjustment layer inside a nested sequence runs
/// on the nested canvas (its backdrop is the canvas, not the outer frame), matching the CPU.
#[test]
fn gpu_adjustment_layer_inside_a_nest_matches_cpu() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut c = GpuCompositor::new(&dev, &q);
    let (mut p, map, outer, nest) = fixture();
    let inner = p.sequence(outer).unwrap().find_item(nest).unwrap().1.item;
    let a = p.add_item("Adjustment Layer", Label::Lavender, ItemKind::AdjustmentLayer { width: 256, height: 144, rate: R, duration: R.tick_of(48) }, None);
    p.sequence_mut(inner).unwrap().video_tracks.push(assembly_project::Track::new(assembly_project::TrackId(777), TrackKind::Video, "V3".into()));
    let adj = place(&mut p, inner, 2, a, true);
    set(&mut p, inner, adj, "tint", "amount", ParamValue::Float(80.0));
    set(&mut p, inner, adj, "brightness_contrast", "contrast", ParamValue::Float(30.0));
    for scale in [1.0, 0.5] {
        check(&mut c, &p, &map, outer, scale, "adjustment layer in a nest");
    }
}

/// gputransitions × ultrakey (integration): a multi-camera clip and a nested sequence carrying
/// Crop + colour grade + Chroma Key (the ep12 interview shape) plan fully on the GPU — a nested canvas
/// with all three effects as GPU ops, no CPU image — and match the CPU plan and the CPU render.
#[test]
fn gpu_multicam_with_crop_lumetri_and_ultra_key_matches_cpu() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut c = GpuCompositor::new(&dev, &q);
    let (mut p, map, outer, nest) = fixture();
    set(&mut p, outer, nest, "crop", "left", ParamValue::Float(12.0));
    set(&mut p, outer, nest, "color_grade", "exposure", ParamValue::Float(0.5));
    set(&mut p, outer, nest, "chroma_key", "choke", ParamValue::Float(20.0));
    // key the ocean's blue so the key visibly cuts the nested picture
    set(&mut p, outer, nest, "chroma_key", "key_color", ParamValue::Color([0.1, 0.35, 0.6, 1.0]));
    for multicam in [false, true] {
        p.sequence_mut(outer).unwrap().find_item_mut(nest).unwrap().1.multicam = multicam.then_some(MulticamSel { enabled: true, angle: 0 });
        let what = if multicam { "multicam angle + crop + Color Grade + Chroma Key" } else { "nest + crop + Color Grade + Chroma Key" };
        for scale in [1.0, 0.5] {
            let plan = plan_frame(&p, outer, R.tick_of(10), RenderOptions { scale, ..Default::default() }, &map);
            let FramePlan::Layers { layers, .. } = &plan else { panic!("{what}: GPU-drawable") };
            let top = layers.last().unwrap();
            let fx = top.fx.as_ref().unwrap_or_else(|| panic!("{what}: effects on the GPU canvas"));
            assert!(fx.ops.iter().any(|o| matches!(o, assembly_render::gpufx::FxOp::UltraKey(_))), "{what}: Chroma Key as a GPU op");
            assert_eq!(fx.ops.len(), 3, "{what}: crop, Color Grade, Chroma Key");
            assert!(top.mix.is_some(), "{what}: a GPU canvas, not a CPU-rendered image");
            check(&mut c, &p, &map, outer, scale, what);
        }
    }
}
