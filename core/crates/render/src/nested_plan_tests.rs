//! Nested sequences in GPU plans (`plan::push_nested`): the plan draws a nested sequence's own
//! layers into an offscreen canvas, runs the clip's GPU effects on it and places it, and executing
//! that plan on the CPU matches the reference renderer.

use super::*;
use crate::plan::PlanLayer;
use assembly_media::generators::GeneratorSource;
use assembly_media::{DemoScene, Generator, MediaSource};
use assembly_project::{ClipId, Label, MediaClip, MediaRef, MulticamSel, SequenceSettings, TrackKind};
use assembly_time::{FrameRate, TICKS_PER_SECOND, TimeRange};

const R: FrameRate = FrameRate::FPS_24;

fn media(p: &mut Project, map: &mut SourceMap, g: GeneratorSource) -> ItemId {
    let info = g.info().clone();
    let generator = g.generator.clone();
    let clip = MediaClip {
        media: MediaRef::Generator(generator),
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
    map.0.insert(id, Arc::new(g) as SharedSource);
    id
}

fn place(p: &mut Project, seq: ItemId, track: usize, item: ItemId, start_f: i64, dur_f: i64) -> ClipId {
    let mut ti = p.make_track_item(item, TrackKind::Video, R.tick_of(start_f), TimeRange::new(Tick::ZERO, R.tick_of(dur_f)), R).unwrap();
    ti.scale_to_frame = true;
    let id = ti.id;
    let s = p.sequence_mut(seq).unwrap();
    s.video_tracks[track].items.push(ti);
    s.video_tracks[track].sort();
    id
}

fn set(p: &mut Project, seq: ItemId, clip: ClipId, effect: &str, param: &str, v: ParamValue) {
    let (_, it) = p.sequence_mut(seq).unwrap().find_item_mut(clip).unwrap();
    if it.effect(effect).is_none() {
        it.effects.push(assembly_project::find_effect(effect).unwrap().instance());
    }
    it.effect_mut(effect).unwrap().params.get_mut(param).unwrap().value = v;
}

/// An outer 320×180 sequence: ocean on V1, the nested clip on V2 (scaled, rotated, at 80 % in
/// Screen). The nested 256×144 sequence has ocean on V1 and a red matte (small, turned, 60 %) on V2.
struct Fixture {
    p: Project,
    map: SourceMap,
    outer: ItemId,
    inner: ItemId,
    nest: ClipId,
}

fn fixture() -> Fixture {
    let mut p = Project::new("nest");
    let mut map = SourceMap::default();
    let red = media(&mut p, &mut map, GeneratorSource::new(Generator::ColorMatte { color: [1.0, 0.1, 0.0, 1.0] }, 320, 180, R, Tick(10 * TICKS_PER_SECOND)));
    let ocean = media(&mut p, &mut map, GeneratorSource::demo(DemoScene::OceanSunset));
    let inner = p.new_sequence("inner", SequenceSettings { width: 256, height: 144, frame_rate: R, ..Default::default() }, 2, 0, None);
    place(&mut p, inner, 0, ocean, 0, 48);
    let top = place(&mut p, inner, 1, red, 0, 48);
    set(&mut p, inner, top, "motion", "scale", ParamValue::Float(40.0));
    set(&mut p, inner, top, "motion", "rotation", ParamValue::Float(20.0));
    set(&mut p, inner, top, "opacity", "opacity", ParamValue::Float(60.0));
    let outer = p.new_sequence("outer", SequenceSettings { width: 320, height: 180, frame_rate: R, ..Default::default() }, 2, 0, None);
    place(&mut p, outer, 0, ocean, 0, 48);
    let mut ti = p.make_track_item(inner, TrackKind::Video, Tick::ZERO, TimeRange::new(Tick::ZERO, R.tick_of(48)), R).unwrap();
    ti.scale_to_frame = false;
    let nest = ti.id;
    p.sequence_mut(outer).unwrap().video_tracks[1].items.push(ti);
    set(&mut p, outer, nest, "motion", "scale", ParamValue::Float(90.0));
    set(&mut p, outer, nest, "motion", "rotation", ParamValue::Float(7.0));
    set(&mut p, outer, nest, "opacity", "opacity", ParamValue::Float(80.0));
    set(&mut p, outer, nest, "opacity", "blend", ParamValue::Choice(Blend::Screen.index()));
    Fixture { p, map, outer, inner, nest }
}

/// The plan's top layer (the nested clip) and the CPU execution of the plan vs the reference.
fn check(f: &Fixture, frame: i64, scale: f32) -> PlanLayer {
    let opts = RenderOptions { scale, ..Default::default() };
    let t = R.tick_of(frame);
    let reference = render_sequence(&f.p, f.outer, t, opts, &f.map);
    let plan = plan::plan_frame(&f.p, f.outer, t, opts, &f.map);
    let plan::FramePlan::Layers { layers, .. } = &plan else { panic!("GPU-drawable") };
    let got = plan::execute_cpu(&plan);
    assert_eq!((got.w, got.h), (reference.w, reference.h));
    let mut d: Vec<f32> = got.px.iter().zip(&reference.px).map(|(a, b)| (a - b).abs()).collect();
    d.sort_unstable_by(f32::total_cmp);
    let (p99, max) = (d[d.len() * 99 / 100], d[d.len() - 1]);
    assert!(p99 < 0.01 && max < 0.05, "frame {frame} scale {scale}: p99 {p99}, max {max}");
    layers.last().cloned().unwrap()
}

#[test]
fn nested_sequence_is_planned_as_gpu_layers() {
    let f = fixture();
    for scale in [1.0, 0.5] {
        let top = check(&f, 10, scale);
        let mix = top.mix.as_ref().expect("nested sequence drawn by the GPU");
        assert!(top.fx.is_none());
        assert_eq!(mix.a.len(), 2, "the nested sequence's own two layers");
        assert!(mix.b.is_empty() && mix.a.iter().all(|l| l.mix.is_none() && l.frame.width > 1));
        assert_eq!(top.blend, Blend::Screen);
        assert!((top.opacity - 0.8).abs() < 1e-6);
        // drawn at the size the CPU renders it: 256×144 × the clip's 90 % × the output scale
        let want = 0.9 * scale;
        assert_eq!(mix.size, ((256.0 * want).round() as u32, (144.0 * want).round() as u32));
    }
}

#[test]
fn nested_sequence_effects_run_on_its_canvas() {
    let mut f = fixture();
    let (outer, nest) = (f.outer, f.nest);
    set(&mut f.p, outer, nest, "crop", "left", ParamValue::Float(12.0));
    set(&mut f.p, outer, nest, "gaussian_blur", "blurriness", ParamValue::Float(6.0));
    set(&mut f.p, outer, nest, "tint", "amount", ParamValue::Float(70.0));
    for scale in [1.0, 0.5] {
        let top = check(&f, 20, scale);
        assert!(top.mix.is_some());
        let fx = top.fx.as_ref().expect("the clip's effects on the GPU");
        assert_eq!(fx.ops.len(), 3);
        assert_eq!(fx.size, top.mix.as_ref().unwrap().size);
    }
    // with effects off the canvas is placed as it is
    let plan = plan::plan_frame(&f.p, outer, R.tick_of(20), RenderOptions { effects: false, ..Default::default() }, &f.map);
    let plan::FramePlan::Layers { layers, .. } = &plan else { panic!() };
    assert!(layers.last().unwrap().fx.is_none());
}

#[test]
fn effects_without_a_gpu_implementation_keep_the_nested_clip_on_the_cpu() {
    let mut f = fixture();
    let (outer, nest) = (f.outer, f.nest);
    // (Find Edges: no GPU op; Chroma Key has one since the ultrakey lane)
    set(&mut f.p, outer, nest, "find_edges", "blend", ParamValue::Float(30.0));
    let top = check(&f, 10, 1.0);
    assert!(top.mix.is_none(), "Find Edges has no GPU op: CPU image");
}

#[test]
fn multicam_clip_with_motion_crop_and_lumetri_draws_its_angle_on_the_gpu() {
    let mut f = fixture();
    let (outer, nest) = (f.outer, f.nest);
    // the real-world shape (ep12's 5 000 multicam clips): an angle of a multi-camera source,
    // repositioned, cropped and graded
    {
        let (_, it) = f.p.sequence_mut(outer).unwrap().find_item_mut(nest).unwrap();
        it.multicam = Some(MulticamSel { enabled: true, angle: 1 });
    }
    set(&mut f.p, outer, nest, "opacity", "blend", ParamValue::Choice(Blend::Normal.index()));
    set(&mut f.p, outer, nest, "crop", "right", ParamValue::Float(8.0));
    set(&mut f.p, outer, nest, "color_grade", "exposure", ParamValue::Float(0.5));
    set(&mut f.p, outer, nest, "color_grade", "blacks", ParamValue::Float(-17.0));
    for scale in [1.0, 0.5] {
        let top = check(&f, 10, scale);
        let mix = top.mix.as_ref().expect("multi-camera clip drawn by the GPU");
        assert_eq!(mix.a.len(), 1, "only the angle's track");
        assert!(top.fx.is_some());
    }
    // angle 0 (ocean, full frame) too
    {
        let (_, it) = f.p.sequence_mut(outer).unwrap().find_item_mut(nest).unwrap();
        it.multicam = Some(MulticamSel { enabled: true, angle: 0 });
    }
    check(&f, 10, 1.0);
}

#[test]
fn nested_sequences_nest_and_carry_their_transitions() {
    let mut f = fixture();
    let (inner, outer) = (f.inner, f.outer);
    // a Whip inside the inner sequence (between two halves of its V1 clip)…
    let a = f.p.sequence(inner).unwrap().video_tracks[0].items[0].id;
    {
        let s = f.p.sequence_mut(inner).unwrap();
        let it = s.video_tracks[0].items.get_mut(0).unwrap();
        it.duration = R.tick_of(12);
        let mut b = it.clone();
        b.id = ClipId(9_001);
        b.start = R.tick_of(12);
        b.duration = R.tick_of(36);
        b.source_in = R.tick_of(30);
        s.video_tracks[0].items.push(b);
        s.video_tracks[0].transitions.push(assembly_project::Transition {
            id: assembly_project::TransitionId(9_002),
            effect: assembly_project::find_effect("whip").unwrap().instance(),
            start: R.tick_of(6),
            duration: R.tick_of(12),
            from: Some(a),
            to: Some(ClipId(9_001)),
            align: Default::default(),
            reverse: false,
        });
    }
    let top = check(&f, 11, 1.0);
    let mix = top.mix.as_ref().unwrap();
    assert!(mix.a.iter().any(|l| l.mix.as_ref().is_some_and(|m| m.gpu.post.is_some())), "the Whip is a GPU mix inside the nested canvas");
    // …and the outer sequence nested once more
    let wrap = f.p.new_sequence("wrap", SequenceSettings { width: 320, height: 180, frame_rate: R, ..Default::default() }, 1, 0, None);
    let mut ti = f.p.make_track_item(outer, TrackKind::Video, Tick::ZERO, TimeRange::new(Tick::ZERO, R.tick_of(48)), R).unwrap();
    ti.scale_to_frame = false;
    let id = ti.id;
    f.p.sequence_mut(wrap).unwrap().video_tracks[0].items.push(ti);
    set(&mut f.p, wrap, id, "motion", "scale", ParamValue::Float(75.0));
    let f2 = Fixture { outer: wrap, nest: id, ..f };
    let top = check(&f2, 11, 1.0);
    let mix = top.mix.as_ref().unwrap();
    assert!(mix.a.last().is_some_and(|l| l.mix.is_some()), "a nested sequence inside a nested sequence");
}

/// A cross dissolve whose sides are below 100 % opacity (or don't cover the frame) is mixed
/// linearly like the CPU, A·(1−p) + B·p, not drawn as B over A (which differs by up to a third
/// near the end of the transition); an opaque full-frame incoming clip keeps the plain layers.
#[test]
fn cross_dissolve_with_semi_transparent_sides_matches_cpu() {
    let mut f = fixture();
    let outer = f.outer;
    let ocean = f.p.sequence(outer).unwrap().video_tracks[0].items[0].item;
    let red = f.p.sequence(f.inner).unwrap().video_tracks[1].items[0].item;
    let s = f.p.sequence_mut(outer).unwrap();
    s.video_tracks[1].items.clear();
    let a = s.video_tracks[0].items[0].id;
    s.video_tracks[0].items[0].duration = R.tick_of(24);
    let b = place(&mut f.p, outer, 0, red, 24, 24);
    f.p.sequence_mut(outer).unwrap().video_tracks[0].transitions.push(assembly_project::Transition {
        id: assembly_project::TransitionId(9_100),
        effect: assembly_project::find_effect("cross_dissolve").unwrap().instance(),
        start: R.tick_of(12),
        duration: R.tick_of(24),
        from: Some(a),
        to: Some(b),
        align: Default::default(),
        reverse: false,
    });
    let _ = ocean;
    for (oa, ob) in [(60.0, 100.0), (100.0, 50.0), (40.0, 70.0)] {
        set(&mut f.p, outer, a, "opacity", "opacity", ParamValue::Float(oa));
        set(&mut f.p, outer, b, "opacity", "opacity", ParamValue::Float(ob));
        for frame in [14, 24, 33] {
            let opts = RenderOptions::default();
            let t = R.tick_of(frame);
            let reference = render_sequence(&f.p, outer, t, opts, &f.map);
            let plan = plan::plan_frame(&f.p, outer, t, opts, &f.map);
            let got = plan::execute_cpu(&plan);
            let max = got.px.iter().zip(&reference.px).map(|(x, y)| (x - y).abs()).fold(0f32, f32::max);
            assert!(max < 0.01, "A {oa} % B {ob} % frame {frame}: max {max}");
            let plan::FramePlan::Layers { layers, .. } = &plan else { panic!() };
            assert!(layers.iter().any(|l| l.mix.is_some()), "a non-opaque incoming side is mixed");
        }
    }
}

/// gputransitions × gpucompose (integration): an adjustment layer inside a nested sequence is a
/// backdrop layer of the nested canvas, and the plan executes like the CPU render.
#[test]
fn adjustment_layer_inside_a_nested_sequence_runs_on_its_canvas() {
    let mut f = fixture();
    let a = f.p.add_item("Adjustment Layer", Label::Lavender, ItemKind::AdjustmentLayer { width: 256, height: 144, rate: R, duration: R.tick_of(48) }, None);
    f.p.sequence_mut(f.inner).unwrap().video_tracks.push(assembly_project::Track::new(assembly_project::TrackId(777), TrackKind::Video, "V3".into()));
    let adj = place(&mut f.p, f.inner, 2, a, 0, 48);
    set(&mut f.p, f.inner, adj, "tint", "amount", ParamValue::Float(80.0));
    for scale in [1.0, 0.5] {
        let top = check(&f, 10, scale);
        let mix = top.mix.as_ref().expect("nested sequence drawn by the GPU");
        assert_eq!(mix.a.iter().filter(|l| l.fx.as_ref().is_some_and(|x| x.backdrop)).count(), 1, "scale {scale}: a backdrop layer in the canvas");
    }
    // adjust2: the same adjustment layer moved by Motion (60 %, off-centre) with a masked tint,
    // still a backdrop layer of the nested canvas (region + mask ops)
    set(&mut f.p, f.inner, adj, "motion", "scale", ParamValue::Float(60.0));
    set(&mut f.p, f.inner, adj, "motion", "position", ParamValue::Vec2(assembly_geom::Vec2::new(100.0, 60.0)));
    {
        let (_, it) = f.p.sequence_mut(f.inner).unwrap().find_item_mut(adj).unwrap();
        let mut m =
            assembly_project::Mask::new("m", assembly_project::MaskPath::ellipse(assembly_geom::Vec2::new(128.0, 72.0), assembly_geom::Vec2::new(70.0, 40.0)));
        m.feather.value = ParamValue::Float(10.0);
        it.effect_mut("tint").unwrap().masks.push(m);
    }
    for scale in [1.0, 0.5] {
        let top = check(&f, 10, scale);
        let mix = top.mix.as_ref().expect("nested sequence drawn by the GPU");
        assert_eq!(mix.a.iter().filter(|l| l.fx.as_ref().is_some_and(|x| x.backdrop)).count(), 1, "moved + masked, scale {scale}: a backdrop layer");
    }
}

/// gputransitions × gpuseq (integration): a plain nested sequence inside a colour-managed outer
/// sequence (HDR working space, or Composite in Linear Color off) plans as a managed plan whose
/// CPU execution is the CPU render.
#[test]
fn nested_sequence_inside_a_managed_sequence_matches_the_cpu() {
    let hlg = assembly_color::ColorPipeline { working: assembly_color::WorkingSpace::Rec2100Hlg, wide_gamut: false, auto_tone_map: true };
    for (color, linear) in [(hlg, true), (assembly_color::ColorPipeline::REC709, false)] {
        let mut f = fixture();
        let st = &mut f.p.sequence_mut(f.outer).unwrap().settings;
        st.color = color;
        st.composite_linear = linear;
        for scale in [1.0f32, 0.5] {
            let opts = RenderOptions { scale, ..Default::default() };
            let t = R.tick_of(10);
            let plan = plan::plan_frame(&f.p, f.outer, t, opts, &f.map);
            assert!(matches!(plan, plan::FramePlan::Managed(_)), "{color:?} linear {linear}: managed plan");
            let got = plan::execute_cpu(&plan);
            let reference = render_sequence(&f.p, f.outer, t, opts, &f.map);
            let mut d: Vec<f32> = got.px.iter().zip(&reference.px).map(|(a, b)| (a - b).abs()).collect();
            d.sort_unstable_by(f32::total_cmp);
            let (p99, max) = (d[d.len() * 99 / 100], d[d.len() - 1]);
            assert!(p99 < 0.01 && max < 0.05, "{color:?} linear {linear} scale {scale}: p99 {p99}, max {max}");
        }
    }
}
