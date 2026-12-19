//! Adjustment layers (M5.6): effects apply to the composite of every track below, opacity and
//! blend mode mix the adjusted picture over the original, Motion and masks restrict the region,
//! and nesting scopes them to their own sequence.

use super::*;
use assembly_media::generators::GeneratorSource;
use assembly_media::{DemoScene, Generator, MediaSource};
use assembly_project::{ClipId, Label, Mask, MaskPath, MediaClip, MediaRef, SequenceSettings, TrackKind, find_effect};
use assembly_time::{FrameRate, TICKS_PER_SECOND, TimeRange};

const R: FrameRate = FrameRate::FPS_24;

struct Scene {
    p: Project,
    seq: ItemId,
    map: SourceMap,
}

fn media(p: &mut Project, map: &mut SourceMap, g: GeneratorSource) -> ItemId {
    let info = g.info().clone();
    let generator = g.generator.clone();
    let id = p.add_item(
        &info.name.clone(),
        Label::Iris,
        ItemKind::Media(MediaClip {
            media: MediaRef::Generator(generator),
            info,
            interpret: Default::default(),
            mark_in: None,
            mark_out: None,
            markers: vec![],
            offline: false,
            proxy: None,
            identity: None,
        }),
        None,
    );
    map.0.insert(id, Arc::new(g) as SharedSource);
    id
}

fn matte(p: &mut Project, map: &mut SourceMap, c: [f32; 4]) -> ItemId {
    media(p, map, GeneratorSource::new(Generator::ColorMatte { color: c }, 320, 180, R, Tick(10 * TICKS_PER_SECOND)))
}

fn place(p: &mut Project, seq: ItemId, track: usize, item: ItemId) -> ClipId {
    let ti = p.make_track_item(item, TrackKind::Video, Tick::ZERO, TimeRange::new(Tick::ZERO, R.tick_of(48)), R).unwrap();
    let id = ti.id;
    let mut ti = ti;
    ti.scale_to_frame = true;
    let s = p.sequence_mut(seq).unwrap();
    s.video_tracks[track].items.push(ti);
    s.video_tracks[track].sort();
    id
}

fn adjustment(p: &mut Project, seq: ItemId, track: usize) -> ClipId {
    let a = p.add_item("Adjustment Layer", Label::Lavender, ItemKind::AdjustmentLayer { width: 320, height: 180, rate: R, duration: R.tick_of(48) }, None);
    place(p, seq, track, a)
}

fn scene(tracks: usize) -> Scene {
    let mut p = Project::new("adj");
    let seq = p.new_sequence("s", SequenceSettings { width: 320, height: 180, frame_rate: R, ..Default::default() }, tracks, 0, None);
    Scene { p, seq, map: SourceMap::default() }
}

fn clip(s: &mut Scene, c: ClipId) -> &mut TrackItem {
    s.p.sequence_mut(s.seq).unwrap().find_item_mut(c).unwrap().1
}

fn fx(s: &mut Scene, c: ClipId, id: &str) {
    let e = find_effect(id).unwrap().instance();
    let it = clip(s, c);
    let pos = it.effects.iter().position(|e| e.def().is_some_and(|d| d.intrinsic)).unwrap_or(it.effects.len());
    it.effects.insert(pos, e);
}

fn render(s: &Scene) -> Image {
    render_sequence(&s.p, s.seq, R.tick_of(12), RenderOptions::default(), &s.map)
}

fn near(a: [f32; 4], b: [f32; 3], tol: f32) -> bool {
    (0..3).all(|k| (a[k] - b[k]).abs() < tol)
}

#[test]
fn applies_to_everything_below_but_not_above() {
    let mut s = scene(3);
    let red = matte(&mut s.p, &mut s.map, [1.0, 0.0, 0.0, 1.0]);
    let blue = matte(&mut s.p, &mut s.map, [0.0, 0.0, 1.0, 1.0]);
    place(&mut s.p, s.seq, 0, red);
    let adj = adjustment(&mut s.p, s.seq, 1);
    fx(&mut s, adj, "invert");
    let img = render(&s);
    assert!(near(img.get(160, 90), [0.0, 1.0, 1.0], 1e-4), "red inverted to cyan: {:?}", img.get(160, 90));
    // a small blue layer above the adjustment layer is untouched
    let top = place(&mut s.p, s.seq, 2, blue);
    clip(&mut s, top).effect_mut("motion").unwrap().params.get_mut("scale").unwrap().value = ParamValue::Float(25.0);
    let img = render(&s);
    assert!(near(img.get(160, 90), [0.0, 0.0, 1.0], 1e-4), "{:?}", img.get(160, 90));
    assert!(near(img.get(10, 10), [0.0, 1.0, 1.0], 1e-4));
}

#[test]
fn opacity_and_blend_mode_mix_over_the_original() {
    let mut s = scene(2);
    let red = matte(&mut s.p, &mut s.map, [1.0, 0.0, 0.0, 1.0]);
    place(&mut s.p, s.seq, 0, red);
    let adj = adjustment(&mut s.p, s.seq, 1);
    fx(&mut s, adj, "invert");
    clip(&mut s, adj).effect_mut("opacity").unwrap().params.get_mut("opacity").unwrap().value = ParamValue::Float(25.0);
    let c = render(&s).get(100, 100);
    assert!(near(c, [0.75, 0.25, 0.25], 1e-3), "{c:?}");
    // Multiply: red × cyan = black at 100 %
    let op = clip(&mut s, adj).effect_mut("opacity").unwrap();
    op.params.get_mut("opacity").unwrap().value = ParamValue::Float(100.0);
    op.params.get_mut("blend").unwrap().value = ParamValue::Choice(assembly_project::effect::BLEND_MODES.iter().position(|b| *b == "Multiply").unwrap() as u32);
    let c = render(&s).get(100, 100);
    assert!(near(c, [0.0, 0.0, 0.0], 1e-3), "{c:?}");
}

#[test]
fn motion_and_masks_restrict_the_region() {
    let mut s = scene(2);
    let red = matte(&mut s.p, &mut s.map, [1.0, 0.0, 0.0, 1.0]);
    place(&mut s.p, s.seq, 0, red);
    let adj = adjustment(&mut s.p, s.seq, 1);
    fx(&mut s, adj, "invert");
    // Motion: scaled to 50 % around the centre → only the middle is inverted
    clip(&mut s, adj).effect_mut("motion").unwrap().params.get_mut("scale").unwrap().value = ParamValue::Float(50.0);
    let img = render(&s);
    assert!(near(img.get(160, 90), [0.0, 1.0, 1.0], 1e-4), "{:?}", img.get(160, 90));
    assert!(near(img.get(10, 10), [1.0, 0.0, 0.0], 1e-4), "{:?}", img.get(10, 10));
    clip(&mut s, adj).effect_mut("motion").unwrap().params.get_mut("scale").unwrap().value = ParamValue::Float(100.0);
    // a mask on the adjustment layer's effect (sequence pixels): left half
    let inv = clip(&mut s, adj).effects.iter_mut().find(|e| e.effect == "invert").unwrap();
    let mut m = Mask::new("m", MaskPath::rect(0.0, 0.0, 160.0, 180.0));
    m.feather.value = ParamValue::Float(0.0);
    inv.masks.push(m);
    let img = render(&s);
    assert!(near(img.get(40, 90), [0.0, 1.0, 1.0], 1e-4));
    assert!(near(img.get(280, 90), [1.0, 0.0, 0.0], 1e-4));
    // the same at half resolution (mask in sequence pixels scales with the output)
    let half = render_sequence(&s.p, s.seq, R.tick_of(12), RenderOptions { scale: 0.5, ..Default::default() }, &s.map);
    assert!(near(half.get(20, 45), [0.0, 1.0, 1.0], 1e-4));
    assert!(near(half.get(140, 45), [1.0, 0.0, 0.0], 1e-4));
    // an opacity mask on the adjustment layer: right half only (with the effect mask → nothing)
    let op = clip(&mut s, adj).effect_mut("opacity").unwrap();
    let mut m = Mask::new("o", MaskPath::rect(160.0, 0.0, 320.0, 180.0));
    m.feather.value = ParamValue::Float(0.0);
    op.masks.push(m);
    let img = render(&s);
    assert!(near(img.get(40, 90), [1.0, 0.0, 0.0], 1e-4), "{:?}", img.get(40, 90));
    assert!(near(img.get(280, 90), [1.0, 0.0, 0.0], 1e-4));
}

#[test]
fn nested_adjustment_layers_stay_in_their_sequence() {
    let mut s = scene(2);
    let red = matte(&mut s.p, &mut s.map, [1.0, 0.0, 0.0, 1.0]);
    let ocean = media(&mut s.p, &mut s.map, GeneratorSource::demo(DemoScene::OceanSunset));
    // inner sequence: red + adjustment (invert) → cyan
    let inner = s.p.new_sequence("inner", SequenceSettings { width: 320, height: 180, frame_rate: R, ..Default::default() }, 2, 0, None);
    place(&mut s.p, inner, 0, red);
    let a = s.p.add_item("Adjustment Layer", Label::Lavender, ItemKind::AdjustmentLayer { width: 320, height: 180, rate: R, duration: R.tick_of(48) }, None);
    let ac = place(&mut s.p, inner, 1, a);
    {
        let it = s.p.sequence_mut(inner).unwrap().find_item_mut(ac).unwrap().1;
        it.effects.insert(0, find_effect("invert").unwrap().instance());
    }
    // outer: ocean on V1, the nested sequence (scaled to 50 %) on V2
    place(&mut s.p, s.seq, 0, ocean);
    let nest = place(&mut s.p, s.seq, 1, inner);
    clip(&mut s, nest).effect_mut("motion").unwrap().params.get_mut("scale").unwrap().value = ParamValue::Float(50.0);
    let img = render(&s);
    assert!(near(img.get(160, 90), [0.0, 1.0, 1.0], 1e-4), "inner adjusted: {:?}", img.get(160, 90));
    // the outer V1 (outside the nest) is untouched
    let plain = {
        let mut p2 = s.p.clone();
        p2.sequence_mut(s.seq).unwrap().video_tracks[1].items.clear();
        render_sequence(&p2, s.seq, R.tick_of(12), RenderOptions::default(), &s.map)
    };
    assert_eq!(img.get(5, 5), plain.get(5, 5));
}

/// The plan of `s` at the test time and its CPU execution (`execute_cpu`, the GPU's oracle).
fn planned(s: &Scene, opts: RenderOptions) -> (plan::FramePlan, Image) {
    let p = plan::plan_frame(&s.p, s.seq, R.tick_of(12), opts, &s.map);
    let img = plan::execute_cpu(&p);
    (p, img)
}

fn backdrop_layers(p: &plan::FramePlan) -> Option<usize> {
    match p {
        plan::FramePlan::Layers { layers, .. } => Some(layers.iter().filter(|l| l.fx.as_ref().is_some_and(|f| f.backdrop)).count()),
        plan::FramePlan::Managed(m) => Some(m.layers.iter().filter(|l| l.fx.as_ref().is_some_and(|f| f.backdrop)).count()),
        plan::FramePlan::Image(_) => None,
    }
}

fn max_diff(a: &Image, b: &Image) -> f32 {
    assert_eq!((a.w, a.h), (b.w, b.h));
    a.px.iter().zip(&b.px).map(|(x, y)| (x - y).abs()).fold(0.0, f32::max)
}

fn set(s: &mut Scene, c: ClipId, effect: &str, param: &str, v: ParamValue) {
    clip(s, c).effects.iter_mut().find(|e| e.effect == effect).unwrap().params.get_mut(param).unwrap().value = v;
}

/// A graded edit: footage, a smaller clip, an adjustment layer (GPU effects) and a clip above.
fn graded() -> (Scene, ClipId) {
    let mut s = scene(4);
    let ocean = media(&mut s.p, &mut s.map, GeneratorSource::demo(DemoScene::OceanSunset));
    let red = matte(&mut s.p, &mut s.map, [0.9, 0.2, 0.1, 1.0]);
    let blue = matte(&mut s.p, &mut s.map, [0.1, 0.3, 0.9, 1.0]);
    place(&mut s.p, s.seq, 0, ocean);
    let mid = place(&mut s.p, s.seq, 1, red);
    clip(&mut s, mid).effect_mut("motion").unwrap().params.get_mut("scale").unwrap().value = ParamValue::Float(40.0);
    let adj = adjustment(&mut s.p, s.seq, 2);
    for id in ["brightness_contrast", "gaussian_blur", "tint"] {
        fx(&mut s, adj, id);
    }
    set(&mut s, adj, "brightness_contrast", "contrast", ParamValue::Float(30.0));
    set(&mut s, adj, "gaussian_blur", "blurriness", ParamValue::Float(4.0));
    set(&mut s, adj, "tint", "amount", ParamValue::Float(35.0));
    let top = place(&mut s.p, s.seq, 3, blue);
    clip(&mut s, top).effect_mut("motion").unwrap().params.get_mut("scale").unwrap().value = ParamValue::Float(20.0);
    (s, adj)
}

/// GPU-capable adjustment layers no longer send the whole frame to the CPU: the plan carries
/// them as backdrop layers, and executing the plan gives the CPU renderer's picture, with any
/// opacity and blend mode and at a reduced playback scale.
#[test]
fn gpu_capable_adjustment_layers_plan_as_layers() {
    let (mut s, adj) = graded();
    let screen = assembly_project::effect::BLEND_MODES.iter().position(|b| *b == "Screen").unwrap() as u32;
    for (opacity, blend, scale) in [(100.0, 0, 1.0), (60.0, 0, 1.0), (75.0, screen, 1.0), (100.0, 0, 0.5)] {
        let op = clip(&mut s, adj).effect_mut("opacity").unwrap();
        op.params.get_mut("opacity").unwrap().value = ParamValue::Float(opacity);
        op.params.get_mut("blend").unwrap().value = ParamValue::Choice(blend);
        let opts = RenderOptions { scale, ..Default::default() };
        let (p, img) = planned(&s, opts);
        assert_eq!(backdrop_layers(&p), Some(1), "opacity {opacity} blend {blend} scale {scale}");
        let cpu = render_sequence(&s.p, s.seq, R.tick_of(12), opts, &s.map);
        let d = max_diff(&img, &cpu);
        assert!(d < 2e-3, "opacity {opacity} blend {blend} scale {scale}: max diff {d}");
    }
}

/// An adjustment layer with nothing under it, with its effects off, or with effects the GPU
/// doesn't run: each plans as the CPU renders it.
#[test]
fn adjustment_layer_fallbacks_match_the_cpu() {
    // nothing under it: its effects on a transparent canvas
    let mut s = scene(2);
    let adj = adjustment(&mut s.p, s.seq, 1);
    fx(&mut s, adj, "invert");
    let (p, img) = planned(&s, RenderOptions::default());
    assert_eq!(backdrop_layers(&p), Some(1));
    assert!(max_diff(&img, &render(&s)) < 1e-5);
    // effects off: no layer
    let (mut s, adj) = graded();
    let off = RenderOptions { effects: false, ..Default::default() };
    let (p, img) = planned(&s, off);
    assert_eq!(backdrop_layers(&p), Some(0));
    assert!(max_diff(&img, &render_sequence(&s.p, s.seq, R.tick_of(12), off, &s.map)) < 2e-3);
    // whole-frame CPU fallback: an effect without a GPU implementation
    let mut c = Scene { p: s.p.clone(), seq: s.seq, map: SourceMap(s.map.0.clone()) };
    fx(&mut c, adj, "twirl");
    let (p, _) = planned(&c, RenderOptions::default());
    assert!(matches!(p, plan::FramePlan::Image(_)), "a non-GPU effect renders the whole frame on the CPU");
    // a disabled adjustment layer draws nothing
    clip(&mut s, adj).enabled = false;
    let (p, img) = planned(&s, RenderOptions::default());
    assert_eq!(backdrop_layers(&p), Some(0));
    assert!(max_diff(&img, &render(&s)) < 2e-3);
}

fn hard_mask(name: &str, path: MaskPath, feather: f64) -> Mask {
    let mut m = Mask::new(name, path);
    m.feather.value = ParamValue::Float(feather);
    m
}

fn motion(s: &mut Scene, c: ClipId, param: &str, v: ParamValue) {
    clip(s, c).effect_mut("motion").unwrap().params.get_mut(param).unwrap().value = v;
}

/// The adjustment-layer variants that used to render the whole frame on the CPU (adjust2 lane):
/// masked effects, opacity masks, Motion that moves / scales / rotates the layer's frame, a
/// frame smaller than the sequence, and all of them together.
fn region_cases(adj: ClipId) -> Vec<(&'static str, Box<dyn Fn(&mut Scene)>)> {
    let screen = assembly_project::effect::BLEND_MODES.iter().position(|b| *b == "Screen").unwrap() as u32;
    vec![
        (
            "masked effect",
            Box::new(move |s: &mut Scene| {
                let tint = clip(s, adj).effects.iter_mut().find(|e| e.effect == "tint").unwrap();
                tint.masks.push(hard_mask("m", MaskPath::ellipse(assembly_geom::Vec2::new(120.0, 75.0), assembly_geom::Vec2::new(80.0, 45.0)), 12.0));
            }),
        ),
        (
            "two masked effects (hard, inverted)",
            Box::new(move |s: &mut Scene| {
                let it = clip(s, adj);
                it.effects.iter_mut().find(|e| e.effect == "tint").unwrap().masks.push(hard_mask("m", MaskPath::rect(0.0, 0.0, 160.0, 180.0), 0.0));
                let mut m = hard_mask("b", MaskPath::rect(100.0, 40.0, 300.0, 150.0), 4.0);
                m.inverted = true;
                it.effects.iter_mut().find(|e| e.effect == "gaussian_blur").unwrap().masks.push(m);
            }),
        ),
        (
            "opacity mask",
            Box::new(move |s: &mut Scene| clip(s, adj).effect_mut("opacity").unwrap().masks.push(hard_mask("o", MaskPath::rect(0.0, 0.0, 160.0, 180.0), 20.0))),
        ),
        ("scaled 50 %", Box::new(move |s: &mut Scene| motion(s, adj, "scale", ParamValue::Float(50.0)))),
        ("scaled 20 % (mip path)", Box::new(move |s: &mut Scene| motion(s, adj, "scale", ParamValue::Float(20.0)))),
        ("scaled 130 %", Box::new(move |s: &mut Scene| motion(s, adj, "scale", ParamValue::Float(130.0)))),
        (
            "moved + rotated",
            Box::new(move |s: &mut Scene| {
                motion(s, adj, "position", ParamValue::Vec2(assembly_geom::Vec2::new(200.5, 70.25)));
                motion(s, adj, "rotation", ParamValue::Float(17.0));
                motion(s, adj, "scale", ParamValue::Float(60.0));
            }),
        ),
        (
            "everything, Screen 70 %",
            Box::new(move |s: &mut Scene| {
                motion(s, adj, "scale", ParamValue::Float(75.0));
                motion(s, adj, "rotation", ParamValue::Float(-8.0));
                clip(s, adj).effects.iter_mut().find(|e| e.effect == "brightness_contrast").unwrap().masks.push(hard_mask(
                    "m",
                    MaskPath::ellipse(assembly_geom::Vec2::new(120.0, 80.0), assembly_geom::Vec2::new(60.0, 60.0)),
                    6.0,
                ));
                let op = clip(s, adj).effect_mut("opacity").unwrap();
                op.masks.push(hard_mask("o", MaskPath::rect(20.0, 10.0, 260.0, 170.0), 0.0));
                op.params.get_mut("opacity").unwrap().value = ParamValue::Float(70.0);
                op.params.get_mut("blend").unwrap().value = ParamValue::Choice(screen);
            }),
        ),
    ]
}

/// Masked / Motion-moved adjustment layers plan as backdrop layers (no whole-frame CPU image),
/// and executing the plan gives the CPU renderer's picture, at full and half scale.
#[test]
fn masked_and_moved_adjustment_layers_plan_as_layers() {
    let (s, adj) = graded();
    for (name, case) in region_cases(adj) {
        let mut c = Scene { p: s.p.clone(), seq: s.seq, map: SourceMap(s.map.0.clone()) };
        case(&mut c);
        for scale in [1.0, 0.5] {
            let opts = RenderOptions { scale, ..Default::default() };
            let (p, img) = planned(&c, opts);
            assert_eq!(backdrop_layers(&p), Some(1), "{name} at {scale}");
            let cpu = render_sequence(&c.p, c.seq, R.tick_of(12), opts, &c.map);
            let d = max_diff(&img, &cpu);
            assert!(d < 2e-3, "{name} at {scale}: max diff {d}");
        }
    }
    // an adjustment layer whose frame is smaller than the sequence covers only its frame
    let mut c = Scene { p: s.p.clone(), seq: s.seq, map: SourceMap(s.map.0.clone()) };
    let small =
        c.p.add_item("Small Adjustment", Label::Lavender, ItemKind::AdjustmentLayer { width: 200, height: 100, rate: R, duration: R.tick_of(48) }, None);
    c.p.sequence_mut(c.seq).unwrap().video_tracks[2].items.clear();
    let a = place(&mut c.p, c.seq, 2, small);
    fx(&mut c, a, "invert");
    clip(&mut c, a).scale_to_frame = false;
    let (p, img) = planned(&c, RenderOptions::default());
    assert_eq!(backdrop_layers(&p), Some(1));
    let d = max_diff(&img, &render(&c));
    assert!(d < 2e-3, "small frame: max diff {d}");
}

/// An adjustment layer in a colour-managed sequence (HDR / wide gamut, Composite in Linear Color
/// off) plans as a backdrop layer of the managed plan, and `execute_managed` gives the CPU render:
/// the layer works in linear light whatever the compositing setting.
#[test]
fn adjustment_layers_in_managed_sequences_plan_as_layers() {
    let (s, adj) = graded();
    let hlg = assembly_color::ColorPipeline { working: assembly_color::WorkingSpace::Rec2100Hlg, wide_gamut: false, auto_tone_map: true };
    let pq = assembly_color::ColorPipeline { working: assembly_color::WorkingSpace::Rec2100Pq, wide_gamut: false, auto_tone_map: true };
    let multiply = assembly_project::effect::BLEND_MODES.iter().position(|b| *b == "Multiply").unwrap() as u32;
    let mut variants: Vec<(&str, Box<dyn Fn(&mut Scene)>)> = vec![
        ("plain", Box::new(|_: &mut Scene| {})),
        ("60 %", Box::new(move |s: &mut Scene| clip(s, adj).effect_mut("opacity").unwrap().params.get_mut("opacity").unwrap().value = ParamValue::Float(60.0))),
        (
            "Multiply",
            Box::new(move |s: &mut Scene| clip(s, adj).effect_mut("opacity").unwrap().params.get_mut("blend").unwrap().value = ParamValue::Choice(multiply)),
        ),
    ];
    variants.extend(region_cases(adj).into_iter().filter(|(n, _)| matches!(*n, "masked effect" | "moved + rotated" | "everything, Screen 70 %")));
    for (color, linear) in [(hlg, true), (pq, true), (assembly_color::ColorPipeline::REC709, false), (hlg, false)] {
        for (name, case) in &variants {
            let mut c = Scene { p: s.p.clone(), seq: s.seq, map: SourceMap(s.map.0.clone()) };
            case(&mut c);
            let st = &mut c.p.sequence_mut(c.seq).unwrap().settings;
            st.color = color;
            st.composite_linear = linear;
            for working_output in [false, true] {
                let opts = RenderOptions { working_output, ..Default::default() };
                let (p, img) = planned(&c, opts);
                assert!(matches!(p, plan::FramePlan::Managed(_)), "{name} {color:?} linear {linear}");
                assert_eq!(backdrop_layers(&p), Some(1), "{name} {color:?} linear {linear}");
                let d = max_diff(&img, &render_sequence(&c.p, c.seq, R.tick_of(12), opts, &c.map));
                assert!(d < 2e-3, "{name} {color:?} linear {linear} working {working_output}: max diff {d}");
            }
        }
    }
}
