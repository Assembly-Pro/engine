use super::*;
use assembly_media::generators::GeneratorSource;
use assembly_media::{DemoScene, Generator, MediaSource};
use assembly_project::{Label, MediaClip, MediaRef, SequenceSettings, TrackKind};
use assembly_time::{FrameRate, TICKS_PER_SECOND, TimeRange};

fn setup() -> (Project, ItemId, ItemId, ItemId, SourceMap) {
    let mut p = Project::new("r");
    let mut map = SourceMap::default();
    let mut add = |p: &mut Project, g: GeneratorSource| {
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
    };
    let red =
        add(&mut p, GeneratorSource::new(Generator::ColorMatte { color: [1.0, 0.0, 0.0, 1.0] }, 320, 180, FrameRate::FPS_24, Tick(10 * TICKS_PER_SECOND)));
    let ocean = add(&mut p, GeneratorSource::demo(DemoScene::OceanSunset));
    let seq = p.new_sequence("s", SequenceSettings { width: 320, height: 180, frame_rate: FrameRate::FPS_24, ..Default::default() }, 2, 2, None);
    (p, red, ocean, seq, map)
}

fn place(p: &mut Project, seq: ItemId, track: usize, item: ItemId, start_f: i64, dur_f: i64) -> assembly_project::ClipId {
    let r = FrameRate::FPS_24;
    let ti = p.make_track_item(item, TrackKind::Video, r.tick_of(start_f), TimeRange::new(Tick::ZERO, r.tick_of(dur_f)), r).unwrap();
    let id = ti.id;
    let mut ti = ti;
    ti.scale_to_frame = true;
    p.sequence_mut(seq).unwrap().video_tracks[track].items.push(ti);
    p.sequence_mut(seq).unwrap().video_tracks[track].sort();
    id
}

#[test]
fn composites_tracks_and_opacity() {
    let (mut p, red, ocean, seq, map) = setup();
    place(&mut p, seq, 0, ocean, 0, 48);
    let top = place(&mut p, seq, 1, red, 0, 48);
    let img = render_sequence(&p, seq, Tick(1000), RenderOptions::default(), &map);
    assert_eq!((img.w, img.h), (320, 180));
    let c = img.get(160, 90);
    assert!((c[0] - 1.0).abs() < 1e-4 && c[1] < 1e-4, "red on top: {c:?}");
    // 50% opacity shows the bottom layer through
    let s = p.sequence_mut(seq).unwrap();
    let (_, it) = s.find_item_mut(top).unwrap();
    it.effect_mut("opacity").unwrap().params.get_mut("opacity").unwrap().value = ParamValue::Float(50.0);
    let img = render_sequence(&p, seq, Tick(1000), RenderOptions::default(), &map);
    let c = img.get(160, 20);
    assert!(c[0] > 0.5 && c[0] < 1.0 && c[2] > 0.0, "{c:?}");
}

#[test]
fn half_resolution_matches_full_downsampled() {
    let (mut p, _red, ocean, seq, map) = setup();
    place(&mut p, seq, 0, ocean, 0, 48);
    let full = render_sequence(&p, seq, Tick(1000), RenderOptions::default(), &map);
    let half = render_sequence(&p, seq, Tick(1000), RenderOptions { scale: 0.5, ..Default::default() }, &map);
    assert_eq!((half.w, half.h), (160, 90));
    let a = full.get(200, 60);
    let b = half.get(100, 30);
    for k in 0..3 {
        assert!((a[k] - b[k]).abs() < 0.06, "{a:?} vs {b:?}");
    }
}

#[test]
fn motion_scale_and_position() {
    let (mut p, red, _o, seq, map) = setup();
    let id = place(&mut p, seq, 0, red, 0, 48);
    let s = p.sequence_mut(seq).unwrap();
    let (_, it) = s.find_item_mut(id).unwrap();
    let m = it.effect_mut("motion").unwrap();
    m.params.get_mut("scale").unwrap().value = ParamValue::Float(50.0);
    m.params.get_mut("position").unwrap().value = ParamValue::Vec2(assembly_geom::Vec2::new(80.0, 45.0));
    let img = render_sequence(&p, seq, Tick(0), RenderOptions::default(), &map);
    assert!(img.get(80, 45)[3] > 0.99);
    assert!(img.get(10, 10)[3] > 0.99, "top-left quadrant covered");
    assert_eq!(img.get(200, 120)[3], 0.0, "rest transparent");
}

#[test]
fn cross_dissolve_midpoint() {
    let (mut p, red, _o, seq, map) = setup();
    let a = place(&mut p, seq, 0, red, 0, 24);
    let blue_src = GeneratorSource::new(Generator::ColorMatte { color: [0.0, 0.0, 1.0, 1.0] }, 320, 180, FrameRate::FPS_24, Tick(10 * TICKS_PER_SECOND));
    let info = blue_src.info().clone();
    let blue = p.add_item(
        "blue",
        Label::Iris,
        ItemKind::Media(MediaClip {
            media: MediaRef::Generator(blue_src.generator.clone()),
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
    let mut map = map;
    map.0.insert(blue, Arc::new(blue_src));
    let b = place(&mut p, seq, 0, blue, 24, 24);
    let r = FrameRate::FPS_24;
    let tr = assembly_project::Transition {
        id: assembly_project::TransitionId(999),
        effect: assembly_project::find_effect("cross_dissolve").unwrap().instance(),
        start: r.tick_of(18),
        duration: r.tick_of(12),
        from: Some(a),
        to: Some(b),
        align: Default::default(),
        reverse: false,
    };
    p.sequence_mut(seq).unwrap().video_tracks[0].transitions.push(tr);
    let img = render_sequence(&p, seq, r.tick_of(24), RenderOptions::default(), &map);
    let c = img.get(10, 10);
    assert!((c[0] - 0.5).abs() < 0.05 && (c[2] - 0.5).abs() < 0.05, "{c:?}");
    // EXP-057: Composite in Linear Color off mixes display values: half of each in display terms
    // is 0.5 encoded, about 0.214 in linear light.
    p.sequence_mut(seq).unwrap().settings.composite_linear = false;
    let img = render_sequence(&p, seq, r.tick_of(24), RenderOptions::default(), &map);
    let c = img.get(10, 10);
    let half = assembly_color::srgb_to_linear(0.5);
    assert!((c[0] - half).abs() < 0.02 && (c[2] - half).abs() < 0.02, "gamma dissolve {c:?}");
    p.sequence_mut(seq).unwrap().settings.composite_linear = true;
    // Iris Round at 50 %: B opens in the centre; reversed, A closes into the centre instead.
    for reverse in [false, true] {
        let trs = &mut p.sequence_mut(seq).unwrap().video_tracks[0].transitions;
        trs[0].effect = assembly_project::find_effect("iris_round").unwrap().instance();
        trs[0].reverse = reverse;
        let opts = RenderOptions { scale: 0.25, ..RenderOptions::default() };
        let img = render_sequence(&p, seq, r.tick_of(24), opts, &map);
        let (mid, corner) = (img.get(img.w / 2, img.h / 2), img.get(2, 2));
        let (centre_is_b, corner_is_b) = (mid[2] > 0.9 && mid[0] < 0.1, corner[2] > 0.9 && corner[0] < 0.1);
        assert_eq!((centre_is_b, corner_is_b), (!reverse, reverse), "reverse={reverse}: {mid:?} {corner:?}");
    }
}

#[test]
fn audio_mix_bars_tone() {
    let mut p = Project::new("a");
    let g = GeneratorSource::new(Generator::BarsAndTone, 64, 36, FrameRate::FPS_24, Tick(5 * TICKS_PER_SECOND));
    let info = g.info().clone();
    let id = p.add_item(
        "bars",
        Label::Iris,
        ItemKind::Media(MediaClip {
            media: MediaRef::Generator(Generator::BarsAndTone),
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
    let mut map = SourceMap::default();
    map.0.insert(id, Arc::new(g));
    let seq = p.new_sequence("s", SequenceSettings::default(), 1, 1, None);
    let r = FrameRate::FPS_23_976;
    let mut ti = p.make_track_item(id, TrackKind::Audio, Tick::ZERO, TimeRange::new(Tick::ZERO, Tick(TICKS_PER_SECOND)), r).unwrap();
    ti.effect_mut("volume").unwrap().params.get_mut("level").unwrap().value = ParamValue::Float(-6.0);
    p.sequence_mut(seq).unwrap().audio_tracks[0].items.push(ti);
    let s = p.sequence(seq).unwrap();
    let buf = audio::mix_sequence(&p, s, 0, 4800, &map);
    let peak = buf.peaks()[0];
    let expect = 10f32.powf(-26.0 / 20.0);
    assert!((peak - expect).abs() < 0.01, "{peak} vs {expect}");
}

#[test]
fn plan_matches_reference_renderer() {
    let (mut p, red, ocean, seq, map) = setup();
    place(&mut p, seq, 0, ocean, 0, 48);
    let top = place(&mut p, seq, 1, red, 10, 20);
    {
        let s = p.sequence_mut(seq).unwrap();
        let (_, it) = s.find_item_mut(top).unwrap();
        let m = it.effect_mut("motion").unwrap();
        m.params.get_mut("scale").unwrap().value = ParamValue::Float(40.0);
        m.params.get_mut("rotation").unwrap().value = ParamValue::Float(15.0);
        it.effect_mut("opacity").unwrap().params.get_mut("opacity").unwrap().value = ParamValue::Float(70.0);
    }
    let r = FrameRate::FPS_24;
    for f in [0, 12, 20, 40] {
        let opts = RenderOptions { scale: 0.5, ..Default::default() };
        let reference = render_sequence(&p, seq, r.tick_of(f), opts, &map);
        let plan = plan::plan_frame(&p, seq, r.tick_of(f), opts, &map);
        assert!(matches!(plan, plan::FramePlan::Layers { .. }), "simple frame should be GPU-drawable");
        let got = plan::execute_cpu(&plan);
        assert_eq!((got.w, got.h), (reference.w, reference.h));
        let max = got.px.iter().zip(&reference.px).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max);
        assert!(max < 0.02, "frame {f}: max diff {max}");
    }
}

/// A project with a 4 s bars-and-tone clip (1 kHz at −20 dBFS) on A1, with extra audio effects.
fn tone_with(effects: &[(&str, &[(&str, f64)])]) -> (Project, ItemId, SourceMap) {
    let mut p = Project::new("fx");
    let g = GeneratorSource::new(Generator::BarsAndTone, 64, 36, FrameRate::FPS_24, Tick(10 * TICKS_PER_SECOND));
    let info = g.info().clone();
    let id = p.add_item(
        "bars",
        Label::Iris,
        ItemKind::Media(MediaClip {
            media: MediaRef::Generator(Generator::BarsAndTone),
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
    let mut map = SourceMap::default();
    map.0.insert(id, Arc::new(g));
    let seq = p.new_sequence("s", SequenceSettings::default(), 1, 1, None);
    let r = FrameRate::FPS_23_976;
    let mut ti = p.make_track_item(id, TrackKind::Audio, Tick::ZERO, TimeRange::new(Tick::ZERO, Tick(4 * TICKS_PER_SECOND)), r).unwrap();
    for (fx, params) in effects {
        let mut e = assembly_project::find_effect(fx).expect("effect").instance();
        for (k, v) in *params {
            e.param_mut(k).expect("param").value = ParamValue::Float(*v);
        }
        ti.effects.push(e);
    }
    p.sequence_mut(seq).unwrap().audio_tracks[0].items.push(ti);
    (p, seq, map)
}

fn mix(p: &Project, seq: ItemId, map: &SourceMap, start: i64, n: usize) -> Vec<f32> {
    audio::mix_sequence(p, p.sequence(seq).unwrap(), start, n, map).channels[0].clone()
}

#[test]
fn audio_fx_limiter_holds_ceiling() {
    // +30 dB boost via Amplify (tone at +10 dBFS), then a −6 dB hard limiter.
    let (p, seq, map) = tone_with(&[("amplify", &[("gain", 30.0)]), ("hard_limiter", &[("max", -6.0)])]);
    let out = mix(&p, seq, &map, 24_000, 48_000);
    let peak = out.iter().fold(0f32, |m, s| m.max(s.abs()));
    let ceiling = 10f32.powf(-6.0 / 20.0);
    assert!(peak <= ceiling * 1.01 && peak > ceiling * 0.7, "peak {peak} vs ceiling {ceiling}");
}

#[test]
fn audio_fx_chain_is_continuous_and_random_access_matches() {
    let (p, seq, map) = tone_with(&[("delay", &[("delay", 0.05), ("feedback", 50.0), ("mix", 50.0)])]);
    let start = 48_000;
    // one long call (fresh chain with pre-roll)
    let whole = mix(&p, seq, &map, start, 9_600);
    // the same range in consecutive blocks from a different position (continues a cached chain)
    let (p2, seq2, map2) = tone_with(&[("delay", &[("delay", 0.05), ("feedback", 50.0), ("mix", 50.0)])]);
    let mut parts = Vec::new();
    let mut s = start - 4_800;
    let _ = mix(&p2, seq2, &map2, s, 4_800);
    s += 4_800;
    while s < start + 9_600 {
        parts.extend(mix(&p2, seq2, &map2, s, 1_200));
        s += 1_200;
    }
    let max = whole.iter().zip(&parts).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max);
    assert!(max < 1e-4, "sequential blocks differ from one call by {max}");
    // the delay changes the signal (wet echoes mixed in)
    let dry = mix(&tone_with(&[]).0, tone_with(&[]).1, &tone_with(&[]).2, start, 9_600);
    let diff = whole.iter().zip(&dry).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max);
    assert!(diff > 1e-3, "delay had no effect");
}

#[test]
fn offline_slate_is_deterministic_and_marked() {
    use crate::offline::{FIELD, OfflineReason, slate_rgba8};
    let a = slate_rgba8(640, 360, "A001_C002.mov", OfflineReason::Missing);
    assert_eq!(a, slate_rgba8(640, 360, "A001_C002.mov", OfflineReason::Missing));
    assert_ne!(a, slate_rgba8(640, 360, "A001_C002.mov", OfflineReason::MadeOffline), "the headline names the reason");
    // corners are the red field / stripes, opaque
    let px = |x: usize, y: usize| &a[(y * 640 + x) * 4..(y * 640 + x) * 4 + 4];
    assert_eq!(px(0, 359)[3], 255);
    assert!(px(0, 359)[0] >= FIELD[0] && px(0, 359)[1] <= 0x20, "{:?}", px(0, 359));
    // tiny sizes work (thumbnails)
    assert_eq!(slate_rgba8(8, 4, "x", OfflineReason::Unreadable).len(), 8 * 4 * 4);
    if let Some(p) = std::env::var_os("ASSEMBLY_SLATE_PNG").or_else(|| std::env::var_os("FILMCRAFT_SLATE_PNG")) {
        ::image::save_buffer(p, &a, 640, 360, ::image::ExtendedColorType::Rgba8).unwrap();
    }
}

/// A 320×180 4:2:0 source with smooth gradients (what decoders hand the renderer).
struct YuvSource(GeneratorSource);

impl MediaSource for YuvSource {
    fn info(&self) -> &assembly_media::MediaInfo {
        self.0.info()
    }
    fn video_frame(&self, _req: FrameRequest) -> assembly_media::Result<Arc<assembly_frame::VideoFrame>> {
        let (w, h) = (320usize, 180usize);
        let y = (0..w * h).map(|i| (16 + (i % w) * 200 / w + (i / w) * 20 / h) as u8).collect();
        let u = (0..w * h / 4).map(|i| (90 + (i % (w / 2)) * 60 / (w / 2)) as u8).collect();
        let v = (0..w * h / 4).map(|i| (100 + (i / (w / 2)) * 50 / (h / 2)) as u8).collect();
        Ok(Arc::new(assembly_frame::VideoFrame {
            width: w as u32,
            height: h as u32,
            data: assembly_frame::PixelData::Yuv8 { planes: [Arc::new(y), Arc::new(u), Arc::new(v)], chroma: assembly_frame::Chroma::C420, alpha: None },
            color: assembly_color::ColorInfo::REC709,
            par: (1, 1),
            pts: Tick::ZERO,
        }))
    }
    fn audio(&self, start: i64, frames: usize, sample_rate: u32) -> assembly_media::Result<assembly_frame::AudioBuffer> {
        self.0.audio(start, frames, sample_rate)
    }
}

#[test]
fn draft_reduced_resolution_plans_carry_decimated_yuv() {
    let (mut p, red, _ocean, seq, mut map) = setup();
    let matte = GeneratorSource::new(Generator::ColorMatte { color: [0.0, 0.0, 0.0, 1.0] }, 320, 180, FrameRate::FPS_24, Tick(10 * TICKS_PER_SECOND));
    map.0.insert(red, Arc::new(YuvSource(matte)) as SharedSource);
    place(&mut p, seq, 0, red, 0, 48);
    let t = FrameRate::FPS_24.tick_of(3);
    for draft in [false, true] {
        for (scale, small_w) in [(1.0f32, 320u32), (0.5, 160), (0.25, 80)] {
            let opts = RenderOptions { scale, ..Default::default() };
            let plan = assembly_media::cancel::with_draft(draft, || plan::plan_frame(&p, seq, t, opts, &map));
            let plan::FramePlan::Layers { layers, .. } = &plan else { panic!("GPU-drawable") };
            // exact playback hands over the decoded picture; draft playback planes at the drawn size
            assert_eq!(layers[0].frame.width, if draft { small_w } else { 320 }, "scale {scale}, draft {draft}");
            assert!(matches!(layers[0].frame.data, assembly_frame::PixelData::Yuv8 { .. }));
            let got = plan::execute_cpu(&plan);
            let reference = render_sequence(&p, seq, t, opts, &map);
            assert_eq!((got.w, got.h), (reference.w, reference.h));
            let max = got.px.iter().zip(&reference.px).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max);
            // the Y'CbCr-code mean differs from a linear-light mean by a little on gradients
            assert!(max < if draft { 0.03 } else { 1e-5 }, "scale {scale}, draft {draft}: max diff {max}");
        }
    }
}

/// A 24 fps source whose grey level encodes the frame index it was asked for (Y = 16 + 2·index).
struct FrameIndexSource(GeneratorSource);

impl MediaSource for FrameIndexSource {
    fn info(&self) -> &assembly_media::MediaInfo {
        self.0.info()
    }
    fn video_frame(&self, req: FrameRequest) -> assembly_media::Result<Arc<assembly_frame::VideoFrame>> {
        let (w, h) = (320usize, 180usize);
        let idx = FrameRate::FPS_24.frame_at(req.time).clamp(0, 100) as usize;
        let y = vec![(16 + 2 * idx) as u8; w * h];
        let c = vec![128u8; w * h / 4];
        Ok(Arc::new(assembly_frame::VideoFrame {
            width: w as u32,
            height: h as u32,
            data: assembly_frame::PixelData::Yuv8 {
                planes: [Arc::new(y), Arc::new(c.clone()), Arc::new(c)],
                chroma: assembly_frame::Chroma::C420,
                alpha: None,
            },
            color: assembly_color::ColorInfo::REC709,
            par: (1, 1),
            pts: req.time,
        }))
    }
    fn audio(&self, start: i64, frames: usize, sample_rate: u32) -> assembly_media::Result<assembly_frame::AudioBuffer> {
        self.0.audio(start, frames, sample_rate)
    }
}

#[test]
fn time_remapping_speed_keyframes_pick_the_rendered_frame() {
    let (mut p, red, _o, seq, mut map) = setup();
    map.0.insert(
        red,
        Arc::new(FrameIndexSource(GeneratorSource::new(
            Generator::ColorMatte { color: [1.0, 0.0, 0.0, 1.0] },
            320,
            180,
            FrameRate::FPS_24,
            Tick(10 * TICKS_PER_SECOND),
        ))) as SharedSource,
    );
    let id = place(&mut p, seq, 0, red, 0, 120);
    let r = FrameRate::FPS_24;
    let grey = |p: &Project, f: i64| render_sequence(p, seq, r.tick_of(f), RenderOptions::default(), &map).get(160, 90)[1];
    let linear = p.clone();
    assert_ne!(grey(&linear, 24), grey(&linear, 36), "the source frames differ");
    // ramp 100 % -> 300 % over the first 48 frames (keyed at clip media time)
    let s = p.sequence_mut(seq).unwrap();
    let (_, it) = s.find_item_mut(id).unwrap();
    let base = it.source_in;
    it.effect_mut("time_remap").unwrap().params.get_mut("speed").unwrap().keyframes =
        vec![assembly_project::Keyframe::new(base, ParamValue::Float(100.0)), assembly_project::Keyframe::new(base + r.tick_of(48), ParamValue::Float(300.0))];
    // ∫ (1 + 2u/48) du: frame 24 shows source frame 36, frame 48 shows 96, then 300 %
    assert_eq!(grey(&p, 24), grey(&linear, 36), "partway up the ramp");
    assert_eq!(grey(&p, 48), grey(&linear, 96), "end of the ramp");
    assert_eq!(grey(&p, 50), grey(&linear, 102), "holds 300 % after the last keyframe");
    assert_eq!(grey(&p, 0), grey(&linear, 0));
}

/// A 24-frame 24 fps movie whose grey level encodes the frame index. `strict`: like a real
/// decoder, there is no picture outside the media (error); otherwise the index is clamped.
struct ShortMovie {
    g: GeneratorSource,
    info: assembly_media::MediaInfo,
    strict: bool,
}

impl ShortMovie {
    fn new(strict: bool) -> Self {
        let g = GeneratorSource::new(Generator::ColorMatte { color: [0.0, 0.0, 0.0, 1.0] }, 320, 180, FrameRate::FPS_24, FrameRate::FPS_24.tick_of(24));
        let mut info = g.info().clone();
        info.kind = if strict { assembly_media::MediaKind::Movie } else { assembly_media::MediaKind::Synthetic };
        ShortMovie { g, info, strict }
    }
}

impl MediaSource for ShortMovie {
    fn info(&self) -> &assembly_media::MediaInfo {
        &self.info
    }
    fn video_frame(&self, req: FrameRequest) -> assembly_media::Result<Arc<assembly_frame::VideoFrame>> {
        let idx = FrameRate::FPS_24.frame_at(req.time);
        if self.strict && !(0..24).contains(&idx) {
            return Err(assembly_media::MediaError::Unsupported("past the end of the media".into()));
        }
        let (w, h) = (320usize, 180usize);
        let y = vec![(40 + 6 * idx.clamp(0, 23)) as u8; w * h];
        let c = vec![128u8; w * h / 4];
        Ok(Arc::new(assembly_frame::VideoFrame {
            width: w as u32,
            height: h as u32,
            data: assembly_frame::PixelData::Yuv8 {
                planes: [Arc::new(y), Arc::new(c.clone()), Arc::new(c)],
                chroma: assembly_frame::Chroma::C420,
                alpha: None,
            },
            color: assembly_color::ColorInfo::REC709,
            par: (1, 1),
            pts: req.time,
        }))
    }
    fn audio(&self, start: i64, frames: usize, sample_rate: u32) -> assembly_media::Result<assembly_frame::AudioBuffer> {
        self.g.audio(start, frames, sample_rate)
    }
}

#[test]
fn a_transition_past_the_handles_holds_the_first_and_last_media_frames() {
    let r = FrameRate::FPS_24;
    let render = |strict: bool, f: i64| {
        let (mut p, red, ocean, seq, mut map) = setup();
        // A uses all 24 frames (no tail handle), B starts at its first frame (no head handle)
        map.0.insert(red, Arc::new(ShortMovie::new(strict)) as SharedSource);
        map.0.insert(ocean, Arc::new(ShortMovie::new(strict)) as SharedSource);
        let a = place(&mut p, seq, 0, red, 0, 24);
        let b = place(&mut p, seq, 0, ocean, 24, 24);
        let tr = assembly_project::Transition {
            id: assembly_project::TransitionId(999),
            effect: assembly_project::find_effect("cross_dissolve").unwrap().instance(),
            start: r.tick_of(18),
            duration: r.tick_of(12),
            from: Some(a),
            to: Some(b),
            align: Default::default(),
            reverse: false,
        };
        p.sequence_mut(seq).unwrap().video_tracks[0].transitions.push(tr);
        render_sequence(&p, seq, r.tick_of(f), RenderOptions::default(), &map).get(160, 90)
    };
    // frame 20: B is 4 frames before its media (first frame held); frame 28: A is past its last
    for f in [20, 28] {
        let (got, held) = (render(true, f), render(false, f));
        assert!((0..4).all(|k| (got[k] - held[k]).abs() < 1e-5), "frame {f}: {got:?} vs held {held:?}");
        assert!(got[1] > 0.05, "frame {f}: both sides have a picture, not black: {got:?}");
    }
}

#[test]
fn transition_start_and_end_sliders_set_the_progress_range() {
    let (mut p, red, ocean, seq, map) = setup();
    let a = place(&mut p, seq, 0, red, 0, 24);
    let b = place(&mut p, seq, 0, ocean, 24, 24);
    let r = FrameRate::FPS_24;
    let mut tr = assembly_project::Transition {
        id: assembly_project::TransitionId(999),
        effect: assembly_project::find_effect("cross_dissolve").unwrap().instance(),
        start: r.tick_of(18),
        duration: r.tick_of(12),
        from: Some(a),
        to: Some(b),
        align: Default::default(),
        reverse: false,
    };
    let set = |tr: &mut assembly_project::Transition, id: &str, v: f64| tr.effect.params.get_mut(id).unwrap().value = ParamValue::Float(v);
    let at = |p: &Project, f: i64| render_sequence(p, seq, r.tick_of(f), RenderOptions::default(), &map).get(160, 90);
    let mid = |p: &Project| at(p, 24);
    let pure_a = at(&p, 12);
    // End at 0 %: the effect never starts, the middle frame is still all A
    set(&mut tr, assembly_project::vtransition::END_PERCENT, 0.0);
    p.sequence_mut(seq).unwrap().video_tracks[0].transitions = vec![tr.clone()];
    assert_eq!(tr.progress(r.tick_of(24)), 0.0);
    let got = mid(&p);
    assert!((0..3).all(|k| (got[k] - pure_a[k]).abs() < 1e-4), "{got:?} vs A {pure_a:?}");
    // Start 40 %, End 60 %: halfway = 50 %, start = 40 %
    set(&mut tr, assembly_project::vtransition::START_PERCENT, 40.0);
    set(&mut tr, assembly_project::vtransition::END_PERCENT, 60.0);
    assert!((tr.progress(r.tick_of(24)) - 0.5).abs() < 1e-9 && (tr.progress(r.tick_of(18)) - 0.4).abs() < 1e-9);
    // hostile values from a project file stay within 0..1
    set(&mut tr, assembly_project::vtransition::END_PERCENT, f64::NAN);
    set(&mut tr, assembly_project::vtransition::START_PERCENT, 500.0);
    assert_eq!(tr.progress(r.tick_of(24)), 1.0);
}

/// FX-067: master clip effects render ahead of the clip's own effects, on the CPU and in the GPU
/// plan, on every use of the media, and they change the clip's preview hash.
#[test]
fn master_clip_effects_apply_to_every_use_ahead_of_clip_effects() {
    let fx = |id: &str, prm: &str, v: f64| {
        let mut e = assembly_project::find_effect(id).unwrap().instance();
        e.params.get_mut(prm).unwrap().value = ParamValue::Float(v);
        e
    };
    let (mut p, _red, ocean, seq, map) = setup();
    let c1 = place(&mut p, seq, 0, ocean, 0, 24);
    place(&mut p, seq, 0, ocean, 24, 24);
    // the same chain as clip effects on a copy: blur (master) then brightness (clip)
    let mut want = p.clone();
    for (i, it) in want.sequence_mut(seq).unwrap().video_tracks[0].items.iter_mut().enumerate() {
        it.effects.insert(0, fx("gaussian_blur", "blurriness", 8.0));
        if i == 0 {
            it.effects.insert(1, fx("brightness_contrast", "brightness", 30.0));
        }
    }
    let before = preview::video_segments(&p, seq);
    p.item_mut(ocean).unwrap().effects.push(fx("gaussian_blur", "blurriness", 8.0));
    p.sequence_mut(seq).unwrap().find_item_mut(c1).unwrap().1.effects.insert(0, fx("brightness_contrast", "brightness", 30.0));
    let after = preview::video_segments(&p, seq);
    assert!(before.iter().zip(&after).all(|(a, b)| a.hash != b.hash), "every use of the media gets a new preview hash");
    let r = FrameRate::FPS_24;
    for f in [6, 30] {
        let opts = RenderOptions::default();
        let got = render_sequence(&p, seq, r.tick_of(f), opts, &map);
        let exp = render_sequence(&want, seq, r.tick_of(f), opts, &map);
        assert_eq!(got.px, exp.px, "frame {f}: CPU render");
        let plan = plan::plan_frame(&p, seq, r.tick_of(f), opts, &map);
        let plan::FramePlan::Layers { layers, .. } = &plan else { panic!("GPU plan") };
        assert!(layers[0].fx.as_ref().is_some_and(|fx| !fx.ops.is_empty()), "frame {f}: the master blur runs on the GPU effect stage");
        let got = plan::execute_cpu(&plan);
        let exp = plan::execute_cpu(&plan::plan_frame(&want, seq, r.tick_of(f), opts, &map));
        assert_eq!(got.px, exp.px, "frame {f}: plan");
    }
    // master effects off or an empty list change nothing
    p.item_mut(ocean).unwrap().effects[0].enabled = false;
    let got = render_sequence(&p, seq, r.tick_of(30), RenderOptions::default(), &map);
    let mut plain = want.clone();
    plain.sequence_mut(seq).unwrap().video_tracks[0].items[1].effects.remove(0);
    assert_eq!(got.px, render_sequence(&plain, seq, r.tick_of(30), RenderOptions::default(), &map).px);
}

/// CLR-045: the Source monitor's picture (`render_item`) shows the media's master clip effects
/// (a master colour grade here), evaluated at the source time; disabled master effects change nothing.
#[test]
fn source_frames_show_master_clip_effects() {
    let (mut p, _red, ocean, _seq, map) = setup();
    let t = FrameRate::FPS_24.tick_of(6);
    let plain = render_item(&p, ocean, t, 1.0, &map).unwrap();
    let mut lum = assembly_project::find_effect("color_grade").unwrap().instance();
    lum.params.get_mut("exposure").unwrap().value = ParamValue::Float(2.0);
    p.item_mut(ocean).unwrap().effects.push(lum);
    let graded = render_item(&p, ocean, t, 1.0, &map).unwrap();
    assert_eq!((graded.w, graded.h), (plain.w, plain.h));
    let sum = |i: &Image| i.px.as_chunks::<4>().0.iter().map(|c| (c[0] + c[1] + c[2]) as f64).sum::<f64>();
    assert!(sum(&graded) > sum(&plain) * 1.2, "+2 stops brightens the Source picture");
    p.item_mut(ocean).unwrap().effects[0].enabled = false;
    assert_eq!(render_item(&p, ocean, t, 1.0, &map).unwrap().px, plain.px, "a disabled master effect changes nothing");
}

/// FX-097: Motion ▸ Anti-flicker Filter softens vertically: alternating 1-px rows (the worst
/// interlace twitter) blend to an even grey at 1, part-way at 0.5, untouched at 0; horizontal
/// detail is kept. A clip with it renders differently on the CPU and plans as a GPU effect layer
/// whose CPU execution matches.
#[test]
fn anti_flicker_filter_softens_rows() {
    let mut img = Image::new(8, 8);
    for y in 0..8 {
        for x in 0..8 {
            let v = if y % 2 == 0 { 1.0 } else { 0.0 };
            img.px[(y * 8 + x) * 4..(y * 8 + x) * 4 + 4].copy_from_slice(&[v, v * (x % 2) as f32, v, 1.0]);
        }
    }
    let run = |v: f32| {
        let mut i = img.clone();
        if let Some(op) = anti_flicker_op(v) {
            op.apply(&mut i);
        }
        i
    };
    assert_eq!(run(0.0).px, img.px);
    let full = run(1.0);
    assert!((full.get(3, 4)[0] - 0.5).abs() < 1e-5 && (full.get(3, 5)[0] - 0.5).abs() < 1e-5, "{:?} {:?}", full.get(3, 4), full.get(3, 5));
    assert!((full.get(3, 4)[1] - 0.5).abs() < 1e-5 && full.get(2, 4)[1].abs() < 1e-5, "columns stay apart");
    assert!((run(0.5).get(3, 4)[0] - 0.75).abs() < 1e-5);
    // alpha softens too: a one-row line on transparent spreads ¼ above and below (FX-097 gap)
    let mut line = Image::new(4, 5);
    for x in 0..4 {
        line.px[(2 * 4 + x) * 4..(2 * 4 + x) * 4 + 4].copy_from_slice(&[1.0, 1.0, 1.0, 1.0]);
    }
    if let Some(op) = anti_flicker_op(1.0) {
        op.apply(&mut line);
    }
    let a = |y| line.get(1, y)[3];
    assert!((a(1) - 0.25).abs() < 1e-5 && (a(2) - 0.5).abs() < 1e-5 && (a(3) - 0.25).abs() < 1e-5 && a(0) == 0.0, "{} {} {}", a(1), a(2), a(3));

    let (mut p, _red, ocean, seq, map) = setup();
    let id = place(&mut p, seq, 0, ocean, 0, 48);
    let before = render_sequence(&p, seq, Tick(1000), RenderOptions::default(), &map);
    let (_, it) = p.sequence_mut(seq).unwrap().find_item_mut(id).unwrap();
    it.effect_mut("motion").unwrap().params.get_mut("anti_flicker").unwrap().value = ParamValue::Float(1.0);
    assert_eq!(anti_flicker(it, Tick::ZERO), 1.0);
    let after = render_sequence(&p, seq, Tick(1000), RenderOptions::default(), &map);
    assert!(before.px.iter().zip(&after.px).any(|(a, b)| (a - b).abs() > 1e-3), "the filter changes the picture");
    let plan = plan::plan_frame(&p, seq, Tick(1000), RenderOptions::default(), &map);
    let plan::FramePlan::Layers { layers, .. } = &plan else { panic!("GPU-drawable") };
    assert!(layers[0].fx.as_ref().is_some_and(|f| matches!(f.ops.as_slice(), [gpufx::FxOp::DirectionalBlur { .. }])));
    let got = plan::execute_cpu(&plan);
    let max = got.px.iter().zip(&after.px).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max);
    assert!(max < 0.02, "plan matches the reference: {max}");
}

/// EXP-057: Composite in Linear Color off blends a Normal layer's opacity on display-encoded values
/// (and so does the frame plan the GPU draws).
#[test]
fn composite_in_linear_color_off_blends_display_values() {
    let (mut p, red, ocean, seq, map) = setup();
    place(&mut p, seq, 0, ocean, 0, 48);
    let top = place(&mut p, seq, 1, red, 0, 48);
    let set_op = |p: &mut Project, v: f64| {
        let (_, it) = p.sequence_mut(seq).unwrap().find_item_mut(top).unwrap();
        it.effect_mut("opacity").unwrap().params.get_mut("opacity").unwrap().value = ParamValue::Float(v);
    };
    set_op(&mut p, 0.0);
    let under = render_sequence(&p, seq, Tick(1000), RenderOptions::default(), &map).get(160, 20);
    set_op(&mut p, 50.0);
    let lin = render_sequence(&p, seq, Tick(1000), RenderOptions::default(), &map).get(160, 20);
    assert!(matches!(plan::plan_frame(&p, seq, Tick(1000), RenderOptions::default(), &map), plan::FramePlan::Layers { .. }));
    p.sequence_mut(seq).unwrap().settings.composite_linear = false;
    let gam = render_sequence(&p, seq, Tick(1000), RenderOptions::default(), &map).get(160, 20);
    let (enc, dec) = (assembly_color::linear_to_srgb, assembly_color::srgb_to_linear);
    let red_px = [1.0, 0.0, 0.0];
    for c in 0..3 {
        assert!((lin[c] - (0.5 * red_px[c] + 0.5 * under[c])).abs() < 0.01, "linear {lin:?} under {under:?}");
        let want = dec(0.5 * enc(red_px[c]) + 0.5 * enc(under[c]));
        assert!((gam[c] - want).abs() < 0.01, "channel {c}: gamma {gam:?} want {want} (under {under:?})");
    }
    assert!((lin[0] - gam[0]).abs() > 0.1, "the two modes differ visibly: {lin:?} vs {gam:?}");
    // the frame plan composites the same way (`plan_color`), so the GPU path gives the same picture
    let plan = plan::plan_frame(&p, seq, Tick(1000), RenderOptions::default(), &map);
    assert!(matches!(&plan, plan::FramePlan::Managed(m) if !m.linear), "gamma-compositing plan");
    let got = plan::execute_cpu(&plan).get(160, 20);
    assert!((0..3).all(|c| (got[c] - gam[c]).abs() < 1e-3), "plan {got:?} vs render {gam:?}");
    // old projects (no field) read as linear
    let mut v = serde_json::to_value(&p.sequence(seq).unwrap().settings).unwrap();
    v.as_object_mut().unwrap().remove("composite_linear");
    let st: SequenceSettings = serde_json::from_value(v).unwrap();
    assert!(st.composite_linear);
}

#[test]
fn media_layers_draw_their_picture_inside_the_graphic() {
    // GFX-056: a media layer shows its item's picture at the layer's size and transform, plays a
    // video with the graphic, is cut by a mask layer above it, and plans for the GPU like the CPU
    use assembly_geom::Vec2;
    use assembly_project::graphic::{new_media_layer, new_shape_layer};
    let (mut p, red, ocean, seq, map) = setup();
    let rate = FrameRate::FPS_24;
    let g = p.add_item("G", Label::Rose, ItemKind::Graphic { width: 320, height: 180, rate }, None);
    let mut it = p.make_track_item(g, TrackKind::Video, Tick::ZERO, TimeRange::new(Tick::ZERO, rate.tick_of(48)), rate).unwrap();
    let mut layer = new_media_layer(red, (320, 180), Vec2::new(100.0, 60.0));
    layer.params.get_mut("scale").unwrap().value = ParamValue::Float(25.0);
    it.effects.push(layer);
    let clip = it.id;
    p.sequence_mut(seq).unwrap().video_tracks[0].items.push(it);
    let img = render_sequence(&p, seq, Tick::ZERO, RenderOptions::default(), &map);
    let c = img.get(100, 60);
    assert!(c[0] > 0.99 && c[1] < 1e-3 && c[3] > 0.99, "the red picture at the layer position: {c:?}");
    // 25 % of 320×180 = 80×45 around (100, 60)
    assert!(img.get(62, 60)[3] > 0.99 && img.get(138, 60)[3] > 0.99 && img.get(100, 39)[3] > 0.99);
    assert!(img.get(57, 60)[3] < 1e-3 && img.get(143, 60)[3] < 1e-3 && img.get(100, 85)[3] < 1e-3 && img.get(200, 150)[3] < 1e-3);
    // the GPU plan (graphic rasterised into a tight layer) matches the CPU render
    let plan = plan::plan_frame(&p, seq, Tick::ZERO, RenderOptions::default(), &map);
    let diff = |a: &Image, b: &Image| a.px.iter().zip(&b.px).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max);
    assert!(diff(&plan::execute_cpu(&plan), &img) < 1e-3, "plan matches the CPU render");
    let (base, slots) = plan::plan_frame_with_graphics(&p, seq, Tick::ZERO, RenderOptions::default(), &map);
    assert!(plan::refresh_graphic(&p, seq, Tick::ZERO, RenderOptions::default(), clip, &base, &slots).is_none(), "media needs a full plan");
    // a mask shape above keeps the picture only inside it (left half of the picture)
    let mut mask = new_shape_layer(0, Vec2::new(80.0, 60.0), Vec2::new(40.0, 100.0), vec![]);
    mask.params.get_mut("mask").unwrap().value = ParamValue::Bool(true);
    p.sequence_mut(seq).unwrap().find_item_mut(clip).unwrap().1.effects.push(mask);
    let img = render_sequence(&p, seq, Tick::ZERO, RenderOptions::default(), &map);
    assert!(img.get(80, 60)[3] > 0.99 && img.get(120, 60)[3] < 1e-3, "masked to the shape");
    // a video layer plays with the graphic
    let (_, it) = p.sequence_mut(seq).unwrap().find_item_mut(clip).unwrap();
    it.effects.truncate(it.effects.len() - 2);
    it.effects.push(new_media_layer(ocean, (320, 180), Vec2::new(160.0, 90.0)));
    let a = render_sequence(&p, seq, Tick::ZERO, RenderOptions::default(), &map);
    let b = render_sequence(&p, seq, rate.tick_of(40), RenderOptions::default(), &map);
    assert!(a.get(160, 90)[3] > 0.99 && diff(&a, &b) > 0.01, "the video moves");
    // without media access (template thumbnails) the layer draws nothing
    let mut none = Image::new(320, 180);
    let it = p.sequence(seq).unwrap().find_item(clip).unwrap().1.clone();
    graphic_clip::render_graphic(&it, Tick::ZERO, (320, 180), &assembly_geom::Affine::IDENTITY, &mut none);
    assert!(none.px.iter().all(|v| *v == 0.0));
}

#[test]
fn source_monitor_shows_a_source_graphic() {
    // GFX-070: render_item of a source graphic draws its shared layers (nothing for a plain graphic)
    use assembly_geom::Vec2;
    use assembly_project::graphic::new_shape_layer;
    let (mut p, _red, _ocean, _seq, map) = setup();
    let g = p.add_item("G", Label::Rose, ItemKind::Graphic { width: 320, height: 180, rate: FrameRate::FPS_24 }, None);
    assert!(render_item(&p, g, Tick::ZERO, 1.0, &map).is_none());
    let layers = vec![new_shape_layer(0, Vec2::new(160.0, 90.0), Vec2::new(100.0, 50.0), vec![])];
    p.source_graphics.insert(g, assembly_project::graphic_design::SourceGraphic { layers, meta: None });
    let img = render_item(&p, g, Tick::ZERO, 0.5, &map).unwrap();
    assert_eq!((img.w, img.h), (160, 90));
    assert!(img.get(80, 45)[3] > 0.99 && img.get(10, 10)[3] == 0.0);
}

/// CLR-076: a float SDR sequence (new projects) keeps super-whites between effects, like
/// The reference editor's 32-bit pipeline: brightening past white and darkening back gives the original grey;
/// an old project (saved without `unclamped_sdr`) still clips at white in between, exactly as
/// before. Checked on the CPU renderer and the GPU plan's CPU reference, for Brightness &
/// Contrast, Proc Amp and colour grade Exposure.
#[test]
fn float_sdr_keeps_super_whites_between_effects_and_old_projects_clip() {
    let mut p = Project::new("f");
    let mut map = SourceMap::default();
    let g = GeneratorSource::new(Generator::ColorMatte { color: [0.8, 0.8, 0.8, 1.0] }, 64, 36, FrameRate::FPS_24, Tick(10 * TICKS_PER_SECOND));
    let info = g.info().clone();
    let media = MediaClip {
        media: MediaRef::Generator(g.generator.clone()),
        info,
        interpret: Default::default(),
        mark_in: None,
        mark_out: None,
        markers: vec![],
        offline: false,
        proxy: None,
        identity: None,
    };
    let grey = p.add_item("grey", Label::Iris, ItemKind::Media(media), None);
    map.0.insert(grey, Arc::new(g) as SharedSource);
    let seq = p.new_sequence("s", SequenceSettings { width: 64, height: 36, frame_rate: FrameRate::FPS_24, ..Default::default() }, 1, 0, None);
    assert!(p.sequence(seq).unwrap().settings.unclamped_sdr, "new sequences are float SDR");
    let clip = place(&mut p, seq, 0, grey, 0, 48);
    // the same project saved before the field existed (its sequence settings without it)
    let old = |p: &Project| {
        let mut v = serde_json::to_value(&p.sequence(seq).unwrap().settings).unwrap();
        assert_eq!(v.as_object_mut().unwrap().remove("unclamped_sdr"), Some(serde_json::json!(true)));
        let mut o = p.clone();
        o.sequence_mut(seq).unwrap().settings = serde_json::from_value(v).unwrap();
        assert!(!o.sequence(seq).unwrap().settings.unclamped_sdr, "missing field = clipped");
        o
    };
    let up_down = |p: &mut Project, effect: &str, id: &str, up: f64, down: f64| {
        let (_, it) = p.sequence_mut(seq).unwrap().find_item_mut(clip).unwrap();
        it.effects.retain(|e| e.def().is_some_and(|d| d.intrinsic));
        for v in [up, down] {
            let mut e = assembly_project::find_effect(effect).unwrap().instance();
            e.params.get_mut(id).unwrap().value = ParamValue::Float(v);
            it.effects.push(e);
        }
    };
    let enc = assembly_color::linear_to_srgb;
    let px = |p: &Project| render_sequence(p, seq, Tick(1000), RenderOptions::default(), &map).get(32, 18)[1];
    let plan_px = |p: &Project| match plan::plan_frame(p, seq, Tick(1000), RenderOptions::default(), &map) {
        plan::FramePlan::Layers { layers, .. } => {
            assert!(layers.iter().any(|l| l.fx.is_some()), "GPU effect stage");
            plan::execute_cpu(&plan::plan_frame(p, seq, Tick(1000), RenderOptions::default(), &map)).get(32, 18)[1]
        }
        plan::FramePlan::Image(_) | plan::FramePlan::Managed(_) => panic!("expected a GPU plan"),
    };
    // Brightness & Contrast / Proc Amp: +0.4 then −0.4 in display units (0.8 → 1.2 → 0.8)
    for effect in ["brightness_contrast", "proc_amp"] {
        up_down(&mut p, effect, "brightness", 100.0, -100.0);
        let (new, new_plan) = (enc(px(&p)), enc(plan_px(&p)));
        assert!((new - 0.8).abs() < 0.01 && (new_plan - 0.8).abs() < 0.01, "{effect}: float keeps the super-white: {new} / {new_plan}");
        let o = old(&p);
        let (was, was_plan) = (enc(px(&o)), enc(plan_px(&o)));
        assert!((was - 0.6).abs() < 0.01 && (was_plan - 0.6).abs() < 0.01, "{effect}: old project clips at white: {was} / {was_plan}");
    }
    // Colour grade Exposure +1 then −1 stop (linear 0.6 → 1.2 → 0.6)
    up_down(&mut p, "color_grade", "exposure", 1.0, -1.0);
    let lin = assembly_color::srgb_to_linear(0.8);
    let (new, new_plan) = (px(&p), plan_px(&p));
    assert!((new - lin).abs() < 0.01 && (new_plan - lin).abs() < 0.01, "lumetri keeps the super-white: {new} / {new_plan}");
    let o = old(&p);
    let (was, was_plan) = (px(&o), plan_px(&o));
    assert!((was - 0.5).abs() < 0.01 && (was_plan - 0.5).abs() < 0.01, "old lumetri clips at white: {was} / {was_plan}");
    // the display still clips: a lone +100 brightness shows white either way
    up_down(&mut p, "brightness_contrast", "brightness", 100.0, 0.0);
    let shown = render_sequence(&p, seq, Tick(1000), RenderOptions::default(), &map).to_rgba8();
    assert_eq!(&shown[..3], &[255, 255, 255]);
}

/// P4: a Color Matte with an unanimated Gradient Ramp is the same picture on every frame, so the
/// plan hands over the same frame (no re-render, and the GPU keeps its texture). The picture is the
/// one a fresh render gives; a keyed gradient, or another colour, is rendered again.
#[test]
fn a_static_gradient_matte_is_reused_across_frames_and_a_keyed_one_is_not() {
    let (mut p, red, _, seq, map) = setup();
    let clip = place(&mut p, seq, 0, red, 0, 48);
    let mut ramp = assembly_project::find_effect("gradient").unwrap().instance();
    ramp.params.get_mut("start").unwrap().value = ParamValue::Vec2(assembly_geom::Vec2::new(160.0, 180.0));
    ramp.params.get_mut("end").unwrap().value = ParamValue::Vec2(assembly_geom::Vec2::new(160.0, 0.0));
    ramp.params.get_mut("end_color").unwrap().value = ParamValue::Color([0.2, 0.9, 0.4, 1.0]);
    p.sequence_mut(seq).unwrap().find_item_mut(clip).unwrap().1.effects.push(ramp);
    let r = FrameRate::FPS_24;
    let layer = |p: &Project, f: i64| {
        let plan::FramePlan::Layers { layers, .. } = plan::plan_frame(p, seq, r.tick_of(f), RenderOptions::default(), &map) else { panic!("GPU-drawable") };
        layers[0].frame.clone()
    };
    let (a, b) = (layer(&p, 3), layer(&p, 30));
    assert!(Arc::ptr_eq(&a, &b), "the static layer is rendered once");
    let fresh = render_sequence(&p, seq, r.tick_of(30), RenderOptions::default(), &map);
    let got = plan::execute_cpu(&plan::plan_frame(&p, seq, r.tick_of(30), RenderOptions::default(), &map));
    assert!(got.px.iter().zip(&fresh.px).all(|(x, y)| (x - y).abs() < 1e-6), "reused layer matches a fresh render");
    // another end colour: a new picture
    let set_end = |p: &mut Project, c: [f32; 4]| {
        let it = p.sequence_mut(seq).unwrap().find_item_mut(clip).unwrap().1;
        it.effect_mut("gradient").unwrap().params.get_mut("end_color").unwrap().value = ParamValue::Color(c);
    };
    set_end(&mut p, [0.9, 0.1, 0.1, 1.0]);
    let c = layer(&p, 30);
    assert!(!Arc::ptr_eq(&a, &c) && c.to_rgba8() != a.to_rgba8());
    // keyed end colour: rendered per frame, and the frames differ
    {
        let it = p.sequence_mut(seq).unwrap().find_item_mut(clip).unwrap().1;
        let param = it.effect_mut("gradient").unwrap().params.get_mut("end_color").unwrap();
        param.keyframes = vec![
            assembly_project::Keyframe::new(Tick::ZERO, ParamValue::Color([0.0, 0.0, 1.0, 1.0])),
            assembly_project::Keyframe::new(r.tick_of(40), ParamValue::Color([1.0, 1.0, 0.0, 1.0])),
        ];
    }
    let (k1, k2) = (layer(&p, 5), layer(&p, 35));
    assert!(!Arc::ptr_eq(&k1, &k2) && k1.to_rgba8() != k2.to_rgba8());
}

/// A heavily blurred background (a vertical short's: the 16:9 source at 88.9 % filling a 9:16
/// frame, Gaussian Blur 80) is blurred at half the size in preview plans; the picture stays
/// within two 8-bit levels of the reference renderer (what export draws).
#[test]
fn heavy_blur_preview_matches_the_full_size_blur() {
    let (mut p, _red, ocean, _seq, map) = setup();
    let seq = p.new_sequence("v", SequenceSettings { width: 540, height: 960, frame_rate: FrameRate::FPS_24, ..Default::default() }, 1, 1, None);
    let id = place(&mut p, seq, 0, ocean, 0, 24);
    {
        let (_, it) = p.sequence_mut(seq).unwrap().find_item_mut(id).unwrap();
        it.scale_to_frame = false;
        it.effect_mut("motion").unwrap().params.get_mut("scale").unwrap().value = ParamValue::Float(88.9);
        let mut blur = assembly_project::find_effect("gaussian_blur").unwrap().instance();
        blur.params.get_mut("blurriness").unwrap().value = ParamValue::Float(80.0);
        blur.params.get_mut("repeat_edge").unwrap().value = ParamValue::Bool(true);
        it.effects.insert(0, blur);
    }
    let t = FrameRate::FPS_24.tick_of(6);
    let opts = RenderOptions::default();
    let plan = plan::plan_frame(&p, seq, t, opts, &map);
    let plan::FramePlan::Layers { layers, .. } = &plan else { panic!("GPU plan") };
    assert_eq!(layers[0].fx.as_ref().map(|fx| fx.decimation), Some(2), "blurred at half the size");
    let got = plan::execute_cpu(&plan).over_black_rgba8();
    let want = render_sequence(&p, seq, t, opts, &map).over_black_rgba8();
    let mut d: Vec<u8> = got.iter().zip(&want).map(|(a, b)| a.abs_diff(*b)).collect();
    d.sort_unstable();
    let (p99, max) = (d[d.len() * 99 / 100], d[d.len() - 1]);
    eprintln!("heavy blur preview vs reference: 8-bit p99 {p99}, max {max}");
    assert!(p99 <= 1 && max <= 2, "p99 {p99}, max {max}");
}

/// Playing through a caption lays it out once: later frames of the same caption get the same
/// overlay frame (the GPU keeps its upload), with the pixels a fresh render gives.
#[test]
fn caption_overlay_is_rendered_once_per_caption() {
    let (mut p, _red, ocean, seq, map) = setup();
    place(&mut p, seq, 0, ocean, 0, 48);
    let r = FrameRate::FPS_24;
    let mut track = assembly_project::CaptionTrack::new(assembly_project::TrackId(900), "Captions".into(), assembly_project::CaptionFormat::Subtitle);
    for (k, text) in ["once per caption", "the next one"].into_iter().enumerate() {
        track.captions.push(assembly_project::Caption {
            id: assembly_project::ClipId(901 + k as u64),
            start: r.tick_of(24 * k as i64),
            duration: r.tick_of(24),
            text: text.into(),
            speaker: None,
            cue_id: None,
            settings: String::new(),
            media: Vec::new(),
            style: Default::default(),
            words: Vec::new(),
            untimed: false,
        });
    }
    p.sequence_mut(seq).unwrap().caption_tracks.push(track.clone());
    let caption = |f: i64| {
        let plan::FramePlan::Layers { layers, .. } = plan::plan_frame(&p, seq, r.tick_of(f), RenderOptions { captions: true, ..Default::default() }, &map)
        else {
            panic!("GPU plan")
        };
        layers.last().unwrap().frame.clone()
    };
    let (a, b, next) = (caption(2), caption(20), caption(30));
    assert!(Arc::ptr_eq(&a, &b), "same caption: same frame");
    assert!(!Arc::ptr_eq(&a, &next), "next caption: its own frame");
    let fresh = assembly_captions::burn::track_overlay(&track, r.tick_of(30), 320, 180).unwrap();
    let assembly_frame::PixelData::RgbaF32(px) = &next.data else { panic!("float overlay") };
    assert_eq!((next.width as usize, next.height as usize, &px[..]), (fresh.w, fresh.h, &fresh.px[..]));
}

/// A caption that lights its words (no animation) renders once per lit word: frames while the
/// same word is lit get the same overlay frame, the next word its own, each with the pixels a
/// fresh render at that frame gives.
#[test]
fn lit_word_caption_renders_once_per_word() {
    let (mut p, _red, ocean, seq, map) = setup();
    place(&mut p, seq, 0, ocean, 0, 48);
    let r = FrameRate::FPS_24;
    let mut track = assembly_project::CaptionTrack::new(assembly_project::TrackId(910), "Captions".into(), assembly_project::CaptionFormat::Subtitle);
    track.style.highlight = Some([255, 212, 0, 255]);
    track.captions.push(assembly_project::Caption {
        id: assembly_project::ClipId(911),
        start: Tick::ZERO,
        duration: r.tick_of(48),
        text: "lit word".into(),
        speaker: None,
        cue_id: None,
        settings: String::new(),
        media: Vec::new(),
        style: Default::default(),
        words: vec![
            assembly_project::CaptionWord::new("lit", Tick::ZERO, r.tick_of(20)),
            assembly_project::CaptionWord::new("word", r.tick_of(24), r.tick_of(44)),
        ],
        untimed: false,
    });
    p.sequence_mut(seq).unwrap().caption_tracks.push(track.clone());
    let caption = |f: i64| {
        let plan::FramePlan::Layers { layers, .. } = plan::plan_frame(&p, seq, r.tick_of(f), RenderOptions { captions: true, ..Default::default() }, &map)
        else {
            panic!("GPU plan")
        };
        layers.last().unwrap().frame.clone()
    };
    let (a, b, next) = (caption(2), caption(20), caption(30));
    assert!(Arc::ptr_eq(&a, &b), "same lit word: same frame");
    assert!(!Arc::ptr_eq(&a, &next), "next word: its own frame");
    for (frame, f) in [(&b, 20), (&next, 30)] {
        let fresh = assembly_captions::burn::track_overlay(&track, r.tick_of(f), 320, 180).unwrap();
        let assembly_frame::PixelData::RgbaF32(px) = &frame.data else { panic!("float overlay") };
        assert_eq!((frame.width as usize, frame.height as usize, &px[..]), (fresh.w, fresh.h, &fresh.px[..]), "frame {f}");
    }
}

/// Anamorphic footage (DVD 16:9: 720×480 with 32:27 pixels) shows at its display shape: in a
/// square-pixel sequence it is 853 sequence pixels wide (it used to be squeezed to 720); in a
/// sequence with the same pixels it is used pixel for pixel (no resampling).
#[test]
fn anamorphic_footage_shows_at_its_pixel_aspect() {
    let (mut p, _red, _ocean, _seq, mut map) = setup();
    let g = GeneratorSource::new(Generator::ColorMatte { color: [1.0, 0.0, 0.0, 1.0] }, 720, 480, FrameRate::FPS_24, Tick(10 * TICKS_PER_SECOND));
    let mut info = g.info().clone();
    info.video.as_mut().unwrap().par = (32, 27);
    let dvd = p.add_item(
        "dvd",
        Label::Iris,
        ItemKind::Media(MediaClip {
            media: MediaRef::Generator(g.generator.clone()),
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
    map.0.insert(dvd, Arc::new(g) as SharedSource);
    let square = p.new_sequence("sq", SequenceSettings { width: 1000, height: 480, frame_rate: FrameRate::FPS_24, ..Default::default() }, 1, 1, None);
    let mut c = place(&mut p, square, 0, dvd, 0, 48);
    p.sequence_mut(square).unwrap().find_item_mut(c).unwrap().1.scale_to_frame = false;
    assert_eq!(crate::layer_size(&p, p.sequence(square).unwrap(), dvd), Some((853, 480)));
    for opts in [RenderOptions::default(), RenderOptions { scale: 0.5, ..Default::default() }] {
        let img = render_sequence(&p, square, Tick(1000), opts, &map);
        let s = opts.scale;
        let red = |x: f32| img.get((x * s) as usize, (240.0 * s) as usize)[0] > 0.5;
        // 853 wide, centred: x 73.5 .. 926.5 (720 wide would end at 140 / 860)
        assert!(red(100.0) && red(900.0), "the picture is stretched to 16:9 (scale {s})");
        assert!(!red(60.0) && !red(940.0), "and no wider (scale {s})");
        // the GPU plan (CPU-rendered layer for the stretch) agrees
        let plan = plan::plan_frame(&p, square, Tick(1000), opts, &map);
        let got = plan::execute_cpu(&plan);
        assert!(got.get((100.0 * s) as usize, (240.0 * s) as usize)[0] > 0.5);
    }
    // the same footage in a DVD widescreen sequence: pixel for pixel
    let dvd_seq =
        p.new_sequence("dvd", SequenceSettings { width: 720, height: 480, par: (32, 27), frame_rate: FrameRate::FPS_24, ..Default::default() }, 1, 1, None);
    c = place(&mut p, dvd_seq, 0, dvd, 0, 48);
    p.sequence_mut(dvd_seq).unwrap().find_item_mut(c).unwrap().1.scale_to_frame = false;
    assert_eq!(crate::layer_size(&p, p.sequence(dvd_seq).unwrap(), dvd), Some((720, 480)));
    assert_eq!(crate::par_stretch(&p, p.sequence(dvd_seq).unwrap(), dvd), None);
    let img = render_sequence(&p, dvd_seq, Tick(1000), RenderOptions::default(), &map);
    assert!(img.get(0, 240)[0] > 0.99 && img.get(719, 240)[0] > 0.99, "fills the frame edge to edge");
}

/// Interlaced footage: alternate rows black / white (combing).
struct CombSource(GeneratorSource, assembly_media::MediaInfo);

impl MediaSource for CombSource {
    fn info(&self) -> &assembly_media::MediaInfo {
        &self.1
    }
    fn video_frame(&self, _req: FrameRequest) -> assembly_media::Result<Arc<assembly_frame::VideoFrame>> {
        let (w, h) = (320usize, 180usize);
        let px: Vec<u8> = (0..w * h).flat_map(|i| if (i / w) % 2 == 0 { [0, 0, 0, 255] } else { [255, 255, 255, 255] }).collect();
        Ok(Arc::new(assembly_frame::VideoFrame::rgba8(w as u32, h as u32, px)))
    }
    fn audio(&self, start: i64, frames: usize, sample_rate: u32) -> assembly_media::Result<assembly_frame::AudioBuffer> {
        self.0.audio(start, frames, sample_rate)
    }
}

/// Media already in a project keep the output they had: interlaced footage is deinterlaced in a
/// progressive sequence only when its media has `deinterlace` on (media added from 2026-11-18),
/// and footage with a non-square file pixel aspect is not stretched unless its Interpret Footage
/// pixel aspect says so (set when media are added now).
#[test]
fn existing_media_keep_their_fields_and_pixel_aspect() {
    let (mut p, red, _ocean, seq, mut map) = setup();
    let g = GeneratorSource::new(Generator::ColorMatte { color: [0.0, 0.0, 0.0, 1.0] }, 320, 180, FrameRate::FPS_24, Tick(10 * TICKS_PER_SECOND));
    let mut info = g.info().clone();
    if let Some(v) = info.video.as_mut() {
        v.pixel_format = "RGBA 8-bit, interlaced (upper field first)".into();
        v.par = (32, 27);
    }
    map.0.insert(red, Arc::new(CombSource(g, info.clone())) as SharedSource);
    if let Some(m) = p.item_mut(red).and_then(|i| i.as_media_mut()) {
        m.info = info.clone();
        m.interpret = Default::default(); // as saved by an older version
    }
    place(&mut p, seq, 0, red, 0, 48);
    let rows = |p: &Project| {
        let img = render_sequence(p, seq, Tick(1000), RenderOptions::default(), &map);
        (img.get(160, 90)[0], img.get(160, 91)[0])
    };
    let (a, b) = rows(&p);
    assert!((a - b).abs() > 0.5, "existing media: woven fields as before ({a}, {b})");
    assert_eq!(crate::layer_size(&p, p.sequence(seq).unwrap(), red), Some((320, 180)), "and square pixels");
    // the same file added now
    if let Some(m) = p.item_mut(red).and_then(|i| i.as_media_mut()) {
        m.interpret.adopt_file(&info);
    }
    let (a, b) = rows(&p);
    assert!((a - b).abs() < 1e-3, "media added now: deinterlaced ({a}, {b})");
    assert_eq!(crate::layer_size(&p, p.sequence(seq).unwrap(), red), Some((379, 180)));
}

#[test]
fn colour_managed_media_plans_as_gpu_layers() {
    // HLG / P3 / log media (here the demo clip interpreted as each) is a GPU layer carrying its
    // input transform, and the plan executes like the CPU render
    use assembly_color::ColorSpace;
    for cs in [ColorSpace::Rec2100Hlg, ColorSpace::Rec2100Pq, ColorSpace::P3D65, ColorSpace::SLog3SGamut3Cine, ColorSpace::AppleLog] {
        let (mut p, _, ocean, seq, map) = setup();
        if let Some(ItemKind::Media(m)) = p.item_mut(ocean).map(|i| &mut i.kind) {
            m.interpret.color_space = Some(cs);
        }
        place(&mut p, seq, 0, ocean, 0, 48);
        let plan = plan::plan_frame(&p, seq, Tick(1000), RenderOptions::default(), &map);
        let plan::FramePlan::Layers { layers, .. } = &plan else { panic!("{cs:?}: a CPU image") };
        assert!(layers.len() == 1 && layers[0].color.is_some() && layers[0].fx.is_none(), "{cs:?}");
        let img = render_sequence(&p, seq, Tick(1000), RenderOptions::default(), &map);
        let diff = plan::execute_cpu(&plan).px.iter().zip(&img.px).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max);
        assert!(diff < 1e-3, "{cs:?}: {diff}");
        // with a GPU effect: the effect stage decodes through the same transform
        let clip = p.sequence(seq).unwrap().video_tracks[0].items[0].id;
        p.sequence_mut(seq).unwrap().find_item_mut(clip).unwrap().1.effects.push(assembly_project::find_effect("tint").unwrap().instance());
        let plan = plan::plan_frame(&p, seq, Tick(1000), RenderOptions::default(), &map);
        let plan::FramePlan::Layers { layers, .. } = &plan else { panic!("{cs:?}: a CPU image") };
        assert!(layers.len() == 1 && layers[0].color.is_some() && layers[0].fx.is_some(), "{cs:?} with an effect");
        let img = render_sequence(&p, seq, Tick(1000), RenderOptions::default(), &map);
        let diff = plan::execute_cpu(&plan).px.iter().zip(&img.px).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max);
        assert!(diff < 1e-3, "{cs:?} with an effect: {diff}");
    }
}

/// Frame Blending on a speed-changed Y'CbCr clip plans as two GPU layers (no CPU blend), and the
/// plan composites to the CPU renderer's picture at any opacity and at a
/// reduced playback scale.
#[test]
fn frame_blended_clips_plan_as_two_gpu_layers() {
    let (mut p, red, ocean, seq, mut map) = setup();
    let src =
        FrameIndexSource(GeneratorSource::new(Generator::ColorMatte { color: [1.0, 0.0, 0.0, 1.0] }, 320, 180, FrameRate::FPS_24, Tick(10 * TICKS_PER_SECOND)));
    map.0.insert(red, Arc::new(src) as SharedSource);
    place(&mut p, seq, 0, ocean, 0, 96);
    let id = place(&mut p, seq, 1, red, 0, 96);
    {
        let (_, it) = p.sequence_mut(seq).unwrap().find_item_mut(id).unwrap();
        it.speed = 0.4;
        it.time_interpolation = assembly_project::TimeInterpolation::FrameBlending;
    }
    let r = FrameRate::FPS_24;
    for (opacity, scale, f) in [(100.0, 1.0f32, 7i64), (70.0, 1.0, 8), (45.0, 0.5, 11)] {
        p.sequence_mut(seq).unwrap().find_item_mut(id).unwrap().1.effect_mut("opacity").unwrap().params.get_mut("opacity").unwrap().value =
            ParamValue::Float(opacity);
        let t = r.tick_of(f);
        let it = p.sequence(seq).unwrap().find_item(id).unwrap().1.clone();
        assert!(interpolation_blend(&it, t, r).is_some_and(|(_, w)| w > 0.05 && w < 0.95), "frame {f} blends");
        let opts = RenderOptions { scale, ..Default::default() };
        let plan = plan::plan_frame(&p, seq, t, opts, &map);
        let plan::FramePlan::Layers { layers, .. } = &plan else { panic!("GPU-drawable") };
        let yuv = layers.iter().filter(|l| matches!(l.frame.data, assembly_frame::PixelData::Yuv8 { .. })).count();
        assert_eq!(yuv, 2, "both source frames are GPU layers");
        let got = plan::execute_cpu(&plan);
        let reference = render_sequence(&p, seq, t, opts, &map);
        let max = got.px.iter().zip(&reference.px).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max);
        assert!(max < 1e-4, "opacity {opacity}, scale {scale}: max diff {max}");
    }
}

/// Chroma Key has a GPU op: a keyed clip plans as a GPU effect layer (not a CPU-rendered canvas),
/// and the plan's CPU execution matches the CPU render.
#[test]
fn ultra_key_clip_plans_as_gpu_effect_layer() {
    let (mut p, red, ocean, seq, map) = setup();
    place(&mut p, seq, 0, ocean, 0, 48);
    let top = place(&mut p, seq, 1, red, 0, 48);
    let before = render_sequence(&p, seq, Tick(1000), RenderOptions::default(), &map);
    let (_, it) = p.sequence_mut(seq).unwrap().find_item_mut(top).unwrap();
    let mut e = assembly_project::find_effect("chroma_key").unwrap().instance();
    e.params.get_mut("key_color").unwrap().value = ParamValue::Color([1.0, 0.0, 0.0, 1.0]);
    e.params.get_mut("soften").unwrap().value = ParamValue::Float(30.0);
    it.effects.push(e);
    let cpu = render_sequence(&p, seq, Tick(1000), RenderOptions::default(), &map);
    let (c, c0) = (cpu.get(160, 90), before.get(160, 90));
    assert!(c[2] > c0[2] + 0.05, "the red clip is keyed (partly), the ocean shows through: {c0:?} -> {c:?}");
    let plan = plan::plan_frame(&p, seq, Tick(1000), RenderOptions::default(), &map);
    let plan::FramePlan::Layers { layers, .. } = &plan else { panic!("GPU-drawable") };
    assert!(
        layers.iter().any(|l| l.fx.as_ref().is_some_and(|f| matches!(f.ops.as_slice(), [gpufx::FxOp::UltraKey(_)]))),
        "the keyed clip runs on the GPU effect stage"
    );
    let got = plan::execute_cpu(&plan);
    let max = got.px.iter().zip(&cpu.px).map(|(a, b)| (a - b).abs()).fold(0f32, f32::max);
    assert!(max < 0.02, "plan matches the reference: {max}");
}

/// Notes the frames asked of each source; `fail`: answers none (as an export's decode-ahead
/// probe does).
struct Noting<'a> {
    map: &'a SourceMap,
    asked: Arc<std::sync::Mutex<Vec<(ItemId, Tick)>>>,
    fail: bool,
}

impl SourceProvider for Noting<'_> {
    fn source(&self, item: ItemId) -> Option<SharedSource> {
        Some(Arc::new(NotingSource { item, inner: self.map.source(item)?, asked: self.asked.clone(), fail: self.fail }))
    }
}

struct NotingSource {
    item: ItemId,
    inner: SharedSource,
    asked: Arc<std::sync::Mutex<Vec<(ItemId, Tick)>>>,
    fail: bool,
}

impl MediaSource for NotingSource {
    fn info(&self) -> &assembly_media::MediaInfo {
        self.inner.info()
    }
    fn video_frame(&self, req: FrameRequest) -> assembly_media::Result<Arc<assembly_frame::VideoFrame>> {
        self.asked.lock().unwrap().push((self.item, req.time));
        if self.fail { Err(assembly_media::MediaError::Decode("noted".into())) } else { self.inner.video_frame(req) }
    }
    fn audio(&self, start: i64, frames: usize, sample_rate: u32) -> assembly_media::Result<assembly_frame::AudioBuffer> {
        self.inner.audio(start, frames, sample_rate)
    }
}

/// [`plan::request_frames`] (an export's decode-ahead probe) asks for exactly the footage frames
/// the frame's plan decodes: plain clips, both sides of a cross dissolve, the shown side of a dip.
#[test]
fn request_frames_asks_for_the_frames_the_plan_decodes() {
    let (mut p, red, ocean, seq, map) = setup();
    for id in [red, ocean] {
        if let Some(ItemKind::Media(m)) = p.item_mut(id).map(|i| &mut i.kind) {
            m.media = MediaRef::File { path: "clip.mov".into() };
        }
    }
    let r = FrameRate::FPS_24;
    let a = place(&mut p, seq, 0, red, 0, 24);
    let b = place(&mut p, seq, 0, ocean, 24, 24);
    let c = place(&mut p, seq, 0, red, 48, 24);
    let transition = |id: u64, effect: &str, start: i64, from, to| assembly_project::Transition {
        id: assembly_project::TransitionId(id),
        effect: assembly_project::find_effect(effect).unwrap().instance(),
        start: r.tick_of(start),
        duration: r.tick_of(12),
        from: Some(from),
        to: Some(to),
        align: Default::default(),
        reverse: false,
    };
    let tr = &mut p.sequence_mut(seq).unwrap().video_tracks[0];
    tr.transitions.push(transition(901, "cross_dissolve", 18, a, b));
    tr.transitions.push(transition(902, "dip_to_black", 42, b, c));
    place(&mut p, seq, 1, ocean, 10, 50);
    let asked = |f: i64, probe: bool| {
        let noting = Noting { map: &map, asked: Default::default(), fail: probe };
        if probe {
            plan::request_frames(&p, seq, r.tick_of(f), RenderOptions::default(), &noting);
        } else {
            drop(plan::plan_frame(&p, seq, r.tick_of(f), RenderOptions::default(), &noting));
        }
        let mut v = noting.asked.lock().unwrap().clone();
        v.sort_unstable_by_key(|(i, t)| (i.0, t.0));
        v.dedup();
        v
    };
    for f in 0..72 {
        let want = asked(f, false);
        assert!(!want.is_empty(), "frame {f}");
        assert_eq!(asked(f, true), want, "frame {f}");
    }
}
