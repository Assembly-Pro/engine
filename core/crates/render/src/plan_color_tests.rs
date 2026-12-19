use std::sync::Arc;

use assembly_color::{ColorPipeline, ColorSpace, WorkingSpace};
use assembly_media::generators::GeneratorSource;
use assembly_media::{DemoScene, Generator, MediaSource, SharedSource};
use assembly_project::{ItemId, ItemKind, Label, MediaClip, MediaRef, ParamValue, Project, SequenceSettings, TrackKind};
use assembly_time::{FrameRate, TICKS_PER_SECOND, Tick, TimeRange};

use super::*;
use crate::plan::{FramePlan, plan_frame};
use crate::{SourceMap, render_sequence};

const R: FrameRate = FrameRate::FPS_24;

/// Every non-plain colour setting a sequence can have.
pub(crate) fn settings() -> Vec<(&'static str, ColorPipeline, bool)> {
    let p = |working, wide_gamut| ColorPipeline { working, wide_gamut, auto_tone_map: true };
    vec![
        ("rec2100-pq", p(WorkingSpace::Rec2100Pq, false), true),
        ("rec2100-hlg", p(WorkingSpace::Rec2100Hlg, false), true),
        ("rec709-wide", p(WorkingSpace::Rec709, true), true),
        ("rec709-gamma", ColorPipeline::REC709, false),
    ]
}

fn add(p: &mut Project, map: &mut SourceMap, g: GeneratorSource, cs: Option<ColorSpace>) -> ItemId {
    let info = g.info().clone();
    let generator = g.generator.clone();
    let interpret = assembly_project::Interpretation { color_space: cs, ..Default::default() };
    let clip = MediaClip {
        media: MediaRef::Generator(generator),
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
}

/// Ocean (read as PQ: highlights far above reference white) under a half-transparent red matte, a
/// Multiply layer cross-dissolving into an opaque matte on the top track, and a caption. (The
/// sides of a planned dissolve are opaque: the plan draws B over A, which is the CPU's mix only
/// when A and B are opaque — true of plain sequences' plans as well.)
fn fixture(color: ColorPipeline, linear: bool) -> (Project, ItemId, SourceMap) {
    let mut p = Project::new("seq-color");
    let mut map = SourceMap::default();
    let ocean = add(&mut p, &mut map, GeneratorSource::demo(DemoScene::OceanSunset), Some(ColorSpace::Rec2100Pq));
    let city = add(&mut p, &mut map, GeneratorSource::demo(DemoScene::CityNight), None);
    let len = Tick(10 * TICKS_PER_SECOND);
    let red = add(&mut p, &mut map, GeneratorSource::new(Generator::ColorMatte { color: [0.9, 0.1, 0.05, 1.0] }, 320, 180, R, len), None);
    let mut st = SequenceSettings { width: 320, height: 180, frame_rate: R, ..Default::default() };
    st.color = color;
    st.composite_linear = linear;
    let seq = p.new_sequence("s", st, 3, 0, None);
    let put = |p: &mut Project, track: usize, item: ItemId, start: i64, dur: i64, opacity: f64, blend: u32| {
        let mut ti = p.make_track_item(item, TrackKind::Video, R.tick_of(start), TimeRange::new(Tick::ZERO, R.tick_of(dur)), R).unwrap();
        ti.scale_to_frame = true;
        let e = ti.effect_mut("opacity").unwrap();
        e.params.get_mut("opacity").unwrap().value = ParamValue::Float(opacity);
        if let Some(b) = e.params.get_mut("blend") {
            b.value = ParamValue::Choice(blend);
        }
        let id = ti.id;
        let q = p.sequence_mut(seq).unwrap();
        q.video_tracks[track].items.push(ti);
        q.video_tracks[track].sort();
        id
    };
    put(&mut p, 0, ocean, 0, 48, 100.0, 0);
    put(&mut p, 1, red, 0, 48, 50.0, 0);
    let a = put(&mut p, 2, city, 0, 24, 100.0, crate::Blend::Multiply.index());
    let b = put(&mut p, 2, red, 24, 24, 100.0, 0);
    p.sequence_mut(seq).unwrap().video_tracks[2].transitions.push(assembly_project::Transition {
        id: assembly_project::TransitionId(77),
        effect: assembly_project::find_effect("cross_dissolve").unwrap().instance(),
        start: R.tick_of(18),
        duration: R.tick_of(12),
        from: Some(a),
        to: Some(b),
        align: Default::default(),
        reverse: false,
    });
    let mut track = assembly_project::CaptionTrack::new(assembly_project::TrackId(900), "Captions".into(), assembly_project::CaptionFormat::Subtitle);
    track.captions.push(assembly_project::Caption {
        id: assembly_project::ClipId(901),
        start: Tick::ZERO,
        duration: R.tick_of(48),
        text: "managed".into(),
        speaker: None,
        cue_id: None,
        settings: String::new(),
        media: Vec::new(),
        style: Default::default(),
        words: Vec::new(),
        untimed: false,
    });
    p.sequence_mut(seq).unwrap().caption_tracks.push(track);
    (p, seq, map)
}

fn max_diff(a: &Image, b: &Image) -> f32 {
    assert_eq!((a.w, a.h), (b.w, b.h));
    a.px.iter().zip(&b.px).map(|(x, y)| (x - y).abs()).fold(0.0, f32::max)
}

/// Every non-plain colour setting gets a managed plan (no whole-frame CPU image) whose CPU
/// execution is the sequence's CPU render, for the monitor and the working-space output, inside
/// and outside a transition, with and without captions.
#[test]
fn managed_plans_match_the_cpu_render_for_every_colour_setting() {
    for (name, color, linear) in settings() {
        let (p, seq, map) = fixture(color, linear);
        for working_output in [false, true] {
            for captions in [false, true] {
                for f in [6, 24] {
                    let opts = RenderOptions { captions, working_output, ..Default::default() };
                    let plan = plan_frame(&p, seq, R.tick_of(f), opts, &map);
                    let FramePlan::Managed(m) = &plan else { panic!("{name}: managed plan expected") };
                    assert_eq!(m.linear, linear);
                    assert_eq!(m.output, if working_output { PlanOutput::Working } else { PlanOutput::Display });
                    assert_eq!(m.overlay.is_empty(), !captions, "{name}: captions are the overlay");
                    let want = render_sequence(&p, seq, R.tick_of(f), opts, &map);
                    let got = execute_cpu(&plan);
                    let d = max_diff(&got, &want);
                    assert!(d < 2e-3, "{name} frame {f} working {working_output} captions {captions}: max diff {d}");
                }
            }
        }
    }
}

/// The encoded output is the exporter's encode of the working-space render.
#[test]
fn encoded_output_is_the_export_signal() {
    for (name, color, linear) in settings().into_iter().filter(|s| !s.1.is_plain()) {
        let (p, seq, map) = fixture(color, linear);
        let opts = RenderOptions { working_output: true, ..Default::default() };
        let FramePlan::Managed(mut m) = plan_frame(&p, seq, R.tick_of(6), opts, &map) else { panic!("managed") };
        m.output = PlanOutput::Encoded;
        let got = execute_managed(&m);
        let work = render_sequence(&p, seq, R.tick_of(6), opts, &map);
        let tf = encode_transform(&color);
        for (g, w) in got.px.chunks_exact(4).zip(work.px.chunks_exact(4)) {
            let e = tf.encode([w[0], w[1], w[2]]);
            assert!((0..3).all(|k| (g[k] - e[k]).abs() < 2e-3), "{name}: {g:?} vs {e:?}");
        }
    }
}

/// Plain sequences keep their ordinary plan.
#[test]
fn plain_sequences_keep_layer_plans() {
    let (p, seq, map) = fixture(ColorPipeline::REC709, true);
    assert!(matches!(plan_frame(&p, seq, R.tick_of(6), RenderOptions::default(), &map), FramePlan::Layers { .. }));
}

/// gpumasks × gpuseq (integration): a colour-managed clip with a masked effect and opacity
/// masks in every managed sequence setting still plans its masks on the GPU effect stage inside
/// the managed plan, and the plan's CPU execution is the sequence's CPU render.
#[test]
fn masked_clips_in_managed_sequences_match_the_cpu_render() {
    use assembly_geom::Vec2;
    use assembly_project::{Mask, MaskMode, MaskPath};
    for (name, color, linear) in settings() {
        let (mut p, seq, map) = fixture(color, linear);
        let it = &mut p.sequence_mut(seq).unwrap().video_tracks[0].items[0];
        let mut tint = assembly_project::find_effect("tint").unwrap().instance();
        tint.params.get_mut("amount").unwrap().value = ParamValue::Float(100.0);
        let mut m = Mask::new("m", MaskPath::ellipse(Vec2::new(160.0, 90.0), Vec2::new(90.0, 60.0)));
        m.feather.value = ParamValue::Float(12.0);
        tint.masks.push(m);
        it.effects.push(tint);
        let mut hole = Mask::new("hole", MaskPath::ellipse(Vec2::new(250.0, 50.0), Vec2::new(30.0, 30.0)));
        hole.mode = MaskMode::Subtract;
        let op = it.effect_mut("opacity").unwrap();
        op.masks.push(Mask::new("o", MaskPath::rect(20.0, 10.0, 280.0, 160.0)));
        op.masks.push(hole);
        for f in [6, 24] {
            let opts = RenderOptions::default();
            let plan = plan_frame(&p, seq, R.tick_of(f), opts, &map);
            let FramePlan::Managed(m) = &plan else { panic!("{name}: managed plan expected") };
            let fx = m.layers[0].fx.as_ref().unwrap_or_else(|| panic!("{name}: GPU effect layer expected"));
            assert!(fx.ops.iter().any(|o| matches!(o, crate::gpufx::FxOp::Masked { .. })), "{name}: masked op");
            assert!(fx.ops.iter().any(|o| matches!(o, crate::gpufx::FxOp::OpacityMasks { .. })), "{name}: opacity masks op");
            let d = max_diff(&execute_cpu(&plan), &render_sequence(&p, seq, R.tick_of(f), opts, &map));
            assert!(d < 2e-3, "{name} frame {f}: max diff {d}");
        }
    }
}
