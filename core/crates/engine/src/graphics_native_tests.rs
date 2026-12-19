//! One kind of graphic (D1, B9, B10): every creation path makes a native graphic, the reference editor
//! graphics convert in place (Convert to Motion Graphic) and when an old project opens.
use assembly_motion_engine as ec;
use serde_json::{Value, json};

use crate::Session;
use assembly_geom::Vec2;
use assembly_project::{ClipId, ItemId, ItemKind, ParamValue};
use assembly_time::Tick;

fn demo() -> Session {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    s
}

/// The native layers of graphic `item`, front first.
fn native_layers(s: &Session, item: u64) -> Vec<ec::project::Layer> {
    let g = s.project.podcast_graphics.get(&ItemId(item)).expect("native graphic");
    let work = crate::podcast_graphics::load(g).unwrap();
    work.project.comp(ec::project::ItemId(g.comp)).unwrap().layers.clone()
}

fn clip(s: &Session, c: u64) -> assembly_project::TrackItem {
    s.active_sequence().unwrap().find_item(ClipId(c)).unwrap().1.clone()
}

fn kind(l: &ec::project::Layer) -> &'static str {
    match l.source {
        ec::project::LayerSource::Text => "text",
        ec::project::LayerSource::Shape => "shape",
        _ => "other",
    }
}

fn doc(l: &ec::project::Layer) -> ec::keyframe::TextDoc {
    match &l.props.prop("text/sourceText").unwrap().value {
        ec::keyframe::Value::Text(d) => (**d).clone(),
        v => panic!("not text: {v:?}"),
    }
}

#[test]
fn menu_and_shortcut_creation_makes_native_graphics_and_adds_to_the_selected_one() {
    let mut s = demo();
    let graphics_before = s.project.podcast_graphics.len();
    // Cmd+T / Graphics and Titles > New Layer > Text
    let r = s.execute("graphics.newText", json!({"text": "Night Drive"})).unwrap();
    assert_eq!(r["native"], true, "{r}");
    let item = r["item"].as_u64().unwrap();
    let c = r["clip"].as_u64().unwrap();
    assert_eq!(s.project.podcast_graphics.len(), graphics_before + 1);
    assert!(!matches!(s.project.item(clip(&s, c).item).unwrap().kind, ItemKind::Graphic { .. }), "not the Premiere kind");
    assert_eq!(clip(&s, c).name, "Night Drive", "named after its first text");
    assert_eq!(clip(&s, c).start, s.playhead().max(clip(&s, c).start));
    let l = native_layers(&s, item);
    assert_eq!((l.len(), kind(&l[0])), (1, "text"));
    assert_eq!(doc(&l[0]).text, "Night Drive");
    assert_eq!(r["layer"].as_u64(), Some(l[0].id.0));
    // Cmd+Alt+R / Cmd+Alt+E / Polygon / path go into the selected native graphic.
    s.execute("graphics.newRectangle", json!({"position": [300, 200], "size": [100, 60]})).unwrap();
    s.execute("graphics.newEllipse", json!({})).unwrap();
    s.execute("graphics.newPolygon", json!({"sides": 5})).unwrap();
    s.execute("graphics.newShape", json!({"shape": "path", "position": [500, 500], "points": [[0, 0], [50, 0], [0, 50]]})).unwrap();
    s.execute("graphics.newVerticalText", json!({"text": "TALL"})).unwrap();
    assert_eq!(s.project.podcast_graphics.len(), graphics_before + 1, "no second graphic");
    let l = native_layers(&s, item);
    assert_eq!(l.iter().map(kind).collect::<Vec<_>>(), ["text", "shape", "shape", "shape", "shape", "text"]);
    assert!(doc(&l[0]).vertical);
    let points = l[2].props.prop("contents/group/contents/star/points").unwrap().value.clone();
    assert_eq!(points, ec::keyframe::Value::Scalar(5.0), "polygon side count");
    // One undo step per creation.
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(native_layers(&s, item).len(), 5);
    // newClip forces a new graphic; a shape-first graphic is named Motion Graphic.
    let r2 = s.execute("graphics.newRectangle", json!({"newClip": true, "seconds": 2})).unwrap();
    assert_ne!(r2["item"], r["item"]);
    let c2 = clip(&s, r2["clip"].as_u64().unwrap());
    assert_eq!(c2.name, "Motion Graphic");
    let rate = s.active_sequence().unwrap().settings.frame_rate;
    assert_eq!(c2.duration, rate.snap_nearest(Tick::from_seconds_f64(2.0)));
}

/// An old the reference editor graphic clip holding `layers` (the kind can no longer be made; old projects
/// still have them until they open), placed like the removed creation did (`p`: time, 5 s).
fn old_graphic(s: &mut Session, name: &str, p: Value, layers: Vec<assembly_project::EffectInstance>) -> u64 {
    let five = s.active_sequence().unwrap().settings.frame_rate.snap_nearest(Tick::from_seconds_f64(5.0));
    crate::graphics::place_video_clip(s, name, &p, "Old graphic", layers, move |pr, (w, h, rate)| (crate::graphics::graphic_source(pr, w, h, rate), five))
        .unwrap()
        .0
}

fn set(e: &mut assembly_project::EffectInstance, k: &str, v: ParamValue) {
    e.params.insert(k.into(), assembly_project::Param::new(v));
}

/// The reference editor graphic with a styled text layer (fill, stroke, shadow, background, centre
/// alignment) and a shape whose position and opacity are keyframed, plus a clip effect.
fn premiere_graphic(s: &mut Session) -> u64 {
    use assembly_project::graphic::{new_shape_layer, new_text_layer};
    let mut text = new_text_layer("Hello", Vec2::new(400.0, 300.0), 80.0);
    for (k, v) in [
        ("font", ParamValue::Text("Inter".into())),
        ("font_style", ParamValue::Text("Bold".into())),
        ("fill_color", ParamValue::Color([1.0, 0.0, 0.0, 1.0])),
        ("align", ParamValue::Choice(1)),
        ("stroke", ParamValue::Bool(true)),
        ("stroke_color", ParamValue::Color([0.0, 0.0, 1.0, 1.0])),
        ("stroke_width", ParamValue::Float(3.0)),
        ("shadow", ParamValue::Bool(true)),
        ("background", ParamValue::Bool(true)),
        ("background_size", ParamValue::Float(10.0)),
    ] {
        set(&mut text, k, v);
    }
    let rect = new_shape_layer(0, Vec2::new(200.0, 200.0), Vec2::new(100.0, 50.0), vec![]);
    let c = old_graphic(s, "Hello", json!({}), vec![text, rect]);
    let it = clip(s, c);
    let t0 = it.source_in;
    let t1 = t0 + Tick::from_seconds_f64(1.0);
    let sp = s.history.undo.len();
    s.edit_sequence("keys", |q, _, _| {
        let (_, it) = q.find_item_mut(ClipId(c)).unwrap();
        let e = it.effects.iter_mut().rev().find(|e| e.effect == "graphic_shape").unwrap();
        let p = e.params.get_mut("position").unwrap();
        p.toggle_animation(t0);
        p.set_at(t1, assembly_project::ParamValue::Vec2(assembly_geom::Vec2::new(600.0, 400.0)));
        p.keyframes[0].interp = assembly_project::Interpolation::Bezier;
        let o = e.params.entry("opacity".into()).or_insert_with(|| assembly_project::Param::new(assembly_project::ParamValue::Float(100.0)));
        o.toggle_animation(t0);
        o.set_at(t1, assembly_project::ParamValue::Float(20.0));
        o.keyframes[0].interp = assembly_project::Interpolation::Hold;
        let size = e.params.get_mut("size").unwrap();
        size.toggle_animation(t0);
        Ok(())
    })
    .unwrap();
    assert!(s.history.undo.len() > sp);
    s.execute("effects.apply", json!({"effect": "gaussian_blur", "clips": [c]})).unwrap();
    c
}

#[test]
fn convert_to_motion_graphic_replaces_the_clip_in_place() {
    let mut s = demo();
    let c = premiere_graphic(&mut s);
    let before = clip(&s, c);
    let other_effects: Vec<String> = before.effects.iter().filter(|e| !assembly_project::graphic::is_layer(e)).map(|e| e.effect.clone()).collect();
    let track_of = |s: &Session| s.active_sequence().unwrap().find_item(ClipId(c)).unwrap().0;
    let track = track_of(&s);
    let undo_n = s.history.undo.len();
    assert!(s.is_enabled("graphics.convertToMotionGraphic"));
    let r = s.execute("graphics.convertToMotionGraphic", json!({"clip": c})).unwrap();
    assert_eq!(s.history.undo.len(), undo_n + 1, "one undo step");
    assert_eq!(s.history.undo.last().unwrap().0, "Convert to Motion Graphic");
    let after = clip(&s, c);
    assert_eq!((after.start, after.duration, after.source_in, track_of(&s)), (before.start, before.duration, before.source_in, track));
    assert_eq!(after.effects.iter().map(|e| e.effect.clone()).collect::<Vec<_>>(), other_effects, "Motion, Opacity and clip effects kept");
    assert_eq!(r["item"].as_u64(), Some(after.item.0));
    // Unmapped: the size keyframes (nothing else in this graphic lacks a native equivalent).
    let unmapped: Vec<String> = serde_json::from_value(r["unmapped"].clone()).unwrap();
    assert_eq!(unmapped.len(), 1, "{unmapped:?}");
    assert!(unmapped[0].contains("Size keyframes"), "{unmapped:?}");
    assert!(r["message"].as_str().unwrap().contains("Not converted"), "{r}");
    let l = native_layers(&s, after.item.0);
    // front first: rectangle, text, the text's background box
    assert_eq!(l.iter().map(kind).collect::<Vec<_>>(), ["shape", "text", "shape"], "{:?}", l.iter().map(|l| &l.name).collect::<Vec<_>>());
    let (rect, text, bx) = (&l[0], &l[1], &l[2]);
    assert_eq!(bx.parent, Some(text.id), "the background box follows the text");
    let d = doc(text);
    assert_eq!((d.text.as_str(), d.font.as_str(), d.style.as_str(), d.size), ("Hello", "Inter", "Bold", 80.0));
    assert_eq!(d.justify, ec::keyframe::text_doc::Justify::Center);
    assert_eq!(d.fill[..3], [1.0, 0.0, 0.0]);
    assert!(d.apply_stroke && !d.stroke_over_fill && (d.stroke_width - 6.0).abs() < 1e-9, "outer 3 px stroke = 6 px behind the fill");
    assert_eq!(text.props.prop("transform/position").unwrap().value, ec::keyframe::Value::Vec3([400.0, 300.0, 0.0]));
    assert!(bx.props.prop("effects/#1/distance").is_some(), "shadow → Drop Shadow on the box (Premiere shadows text and box)");
    let pos = rect.props.prop("transform/position").unwrap();
    assert_eq!(pos.keys.len(), 2);
    assert_eq!(pos.keys[1].value, ec::keyframe::Value::Vec3([600.0, 400.0, 0.0]));
    assert_eq!(pos.keys[0].out_interp, ec::keyframe::Interp::Bezier, "Premiere Bezier → eased Bezier");
    assert_eq!(pos.keys[1].in_interp, ec::keyframe::Interp::Bezier);
    assert_eq!(pos.keys[0].out_ease[0].speed, 0.0);
    let op = rect.props.prop("transform/opacity").unwrap();
    assert_eq!(op.keys[0].out_interp, ec::keyframe::Interp::Hold);
    assert_eq!(op.keys[1].value, ec::keyframe::Value::Scalar(20.0));
    // Same picture: the native graphic renders the rectangle where the reference editor one did.
    let at = op.value_at(ec::time::Tick(before.source_in.0));
    assert_eq!(at, ec::keyframe::Value::Scalar(100.0));
    // Undo restores the reference editor graphic.
    s.execute("edit.undo", json!({})).unwrap();
    assert!(matches!(s.project.item(clip(&s, c).item).unwrap().kind, ItemKind::Graphic { .. }));
    assert_eq!(assembly_project::graphic::layer_indices(&clip(&s, c).effects).len(), 2);
}

#[test]
fn convert_reports_what_has_no_native_equivalent() {
    let mut s = demo();
    let mut text = assembly_project::graphic::new_text_layer("Line", Vec2::new(960.0, 540.0), 100.0);
    for k in ["underline", "stroke", "stroke2"] {
        set(&mut text, k, ParamValue::Bool(true));
    }
    let c = old_graphic(&mut s, "Line", json!({}), vec![text]);
    // The command acts on the selected the reference editor graphic.
    s.execute("timeline.select", json!({"clips": [c]})).unwrap();
    let r = s.execute("graphics.convertToMotionGraphic", json!({})).unwrap();
    let msg = r["message"].as_str().unwrap();
    assert!(msg.contains("underline") && !msg.contains("stroke"), "{msg}");
    // the second stroke is an unfilled copy of the text behind it
    let item = clip(&s, c).item.0;
    assert_eq!(native_layers(&s, item).iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), ["Line", "Line Stroke 2"]);
    // A native graphic cannot be converted again.
    assert!(s.execute("graphics.convertToMotionGraphic", json!({"clip": c})).is_err());
    let _: Value = r;
}

/// Bounding box of pixels matching `f` in a program render.
fn ink(img: &assembly_render::Image, f: impl Fn(&[f32]) -> bool) -> Option<[usize; 4]> {
    let w = img.w;
    let mut b: Option<[usize; 4]> = None;
    for (i, p) in img.px.chunks(4).enumerate() {
        if f(p) {
            let (x, y) = (i % w, i / w);
            let o = b.get_or_insert([x, y, x, y]);
            *o = [o[0].min(x), o[1].min(y), o[2].max(x), o[3].max(y)];
        }
    }
    b
}

#[test]
fn converted_graphic_renders_where_the_premiere_one_did() {
    let mut s = demo();
    let mut text = assembly_project::graphic::new_text_layer("BIG", Vec2::new(100.0, 500.0), 300.0);
    set(&mut text, "fill_color", ParamValue::Color([1.0, 0.0, 0.0, 1.0]));
    let mut rect = assembly_project::graphic::new_shape_layer(0, Vec2::new(1400.0, 300.0), Vec2::new(300.0, 200.0), vec![]);
    for (k, v) in [("fill_color", ParamValue::Color([0.0, 1.0, 0.0, 1.0])), ("rotation", ParamValue::Float(30.0)), ("scale", ParamValue::Float(50.0))] {
        set(&mut rect, k, v);
    }
    let c = old_graphic(&mut s, "BIG", json!({}), vec![text, rect]);
    let red = |p: &[f32]| p[0] > 0.9 && p[1] < 0.1 && p[2] < 0.1;
    let green = |p: &[f32]| p[1] > 0.9 && p[0] < 0.1 && p[2] < 0.1;
    let before = s.render_program(0.25).unwrap();
    s.execute("graphics.convertToMotionGraphic", json!({"clip": c})).unwrap();
    let after = s.render_program(0.25).unwrap();
    for (what, f) in [("text", &red as &dyn Fn(&[f32]) -> bool), ("rectangle", &green)] {
        let (a, b) = (ink(&before, f).expect(what), ink(&after, f).expect(what));
        for k in 0..4 {
            assert!(a[k].abs_diff(b[k]) <= 3, "{what} edge {k}: Premiere {a:?} vs native {b:?}");
        }
    }
}

/// An old project (made by Assembly Pro Engine before the reference editor graphic kind was removed, 2026-11-03)
/// with the reference editor graphics: text, styled text (stroke, shadow, background), shapes with strokes,
/// gradients, Pen paths (open and curved), two built-in templates (pinned layers), two strokes,
/// a source graphic, Responsive Design - Time on a lengthened clip, rolling end credits and a
/// graphic with footage inside.
const OLD_PROJECT: &[u8] = include_bytes!("../tests/fixtures/premiere-graphics.assembly");

/// The fixture as it was: loaded without the conversion on open.
fn old_as_it_was() -> Session {
    let loaded = assembly_format::decode(OLD_PROJECT).unwrap();
    let mut s = Session::default();
    let seq = loaded.project.sequences().next().unwrap().id;
    s.project = std::sync::Arc::new(loaded.project);
    s.state.active_sequence = Some(seq);
    s
}

fn opened() -> Session {
    let mut s = Session::default();
    crate::commands::open_project_bytes(&mut s, "/tmp/old.assembly", OLD_PROJECT).unwrap();
    s
}

fn premiere_clips(s: &Session) -> Vec<String> {
    let q = s.active_sequence().unwrap();
    q.video_tracks
        .iter()
        .flat_map(|t| &t.items)
        .filter(|it| matches!(s.project.item(it.item).unwrap().kind, ItemKind::Graphic { .. }))
        .map(|it| it.name.clone())
        .collect()
}

#[test]
fn opening_an_old_project_converts_its_premiere_graphics_once() {
    let before = old_as_it_was();
    assert_eq!(premiere_clips(&before).len(), 12, "{:?}", premiere_clips(&before));
    assert_eq!(before.project.source_graphics.len(), 1);
    let mut s = opened();
    // Everything is native now (the graphic with footage inside too), with no prompt.
    assert!(premiere_clips(&s).is_empty(), "{:?}", premiere_clips(&s));
    assert!(s.project.source_graphics.is_empty(), "the bin's source graphic is native too");
    assert_eq!(s.project.podcast_graphics.len(), 13, "12 clips and the source graphic");
    let toasts: Vec<String> = s
        .drain_events()
        .into_iter()
        .filter_map(|e| match e {
            crate::Event::Toast { message, .. } => Some(message),
            _ => None,
        })
        .collect();
    assert!(toasts.iter().any(|t| t.contains("Converted 13 old titles")), "{toasts:?}");
    assert!(!toasts.iter().any(|t| t.contains("Footage graphic")), "{toasts:?}");
    assert_eq!(s.history.undo.len(), 0, "part of opening, not an edit");
    // Deterministic: opening again gives the same project; a saved, converted project opens as is.
    assert_eq!(assembly_format::encode(&opened().project, false).unwrap(), assembly_format::encode(&s.project, false).unwrap());
    let saved = assembly_format::encode(&s.project, false).unwrap();
    let mut again = Session::default();
    crate::commands::open_project_bytes(&mut again, "/tmp/again.assembly", &saved).unwrap();
    assert_eq!(assembly_format::encode(&again.project, false).unwrap(), saved);
}

#[test]
fn converted_old_graphics_look_the_same() {
    let (mut a, mut b) = (old_as_it_was(), opened());
    // one graphic per second; responsive time at 14 s (intro move, stretched middle, outro fade),
    // the credits roll from 20 s, footage at 40 s
    for t in [0.5, 1.5, 2.5, 3.5, 4.5, 5.5, 7.5, 8.5, 11.5, 14.2, 15.5, 16.85, 21.5, 25.5, 29.5, 40.5] {
        a.set_playhead(Tick::from_seconds_f64(t));
        b.set_playhead(Tick::from_seconds_f64(t));
        let (x, y) = (a.render_program(0.25).unwrap(), b.render_program(0.25).unwrap());
        let n = x.px.len() / 4;
        let ink = x.px.chunks(4).filter(|p| p[..3].iter().any(|c| *c > 0.2)).count();
        assert!(ink > n / 400, "{t} s: nothing to compare");
        let (mut sum, mut off) = (0.0f64, 0usize);
        for (p, q) in x.px.chunks(4).zip(y.px.chunks(4)) {
            let d = (0..3).map(|c| (p[c] - q[c]).abs()).fold(0.0f32, f32::max);
            sum += d as f64;
            off += usize::from(d > 0.25);
        }
        let (mean, share) = (sum / n as f64, off as f64 / n as f64);
        assert!(mean < 0.01 && share < 0.015, "{t} s: mean difference {mean:.4}, {:.2}% of pixels differ", share * 100.0);
    }
}

/// An old graphic holding a movie (stretched over its layer box, moved off its centre, scaled,
/// rotated) under a Mask with Shape converts to a footage layer track-matted by the shape: the
/// program shows the same frames before and after.
#[test]
fn old_footage_under_a_mask_converts_to_a_matted_footage_layer() {
    use crate::media_test_util::{frame_rgba, make_movie, psnr, session_with, tmp_dir};
    use assembly_project::graphic;
    let movie = tmp_dir("old-footage-mask").join("plasma.mov");
    make_movie(&movie, assembly_media::DemoScene::Plasma, 64, 36, 24);
    let (mut s, items, _) = session_with(&[&movie]);
    let mut media = graphic::new_media_layer(items[0], (48, 30), Vec2::new(30.0, 20.0));
    set(&mut media, "anchor", ParamValue::Vec2(Vec2::new(4.0, 2.0)));
    set(&mut media, "scale", ParamValue::Float(80.0));
    set(&mut media, "rotation", ParamValue::Float(10.0));
    let mut mask = graphic::new_shape_layer(0, Vec2::new(34.0, 18.0), Vec2::new(30.0, 20.0), vec![]);
    set(&mut mask, "mask", ParamValue::Bool(true));
    old_graphic(&mut s, "Old", json!({"time": 0}), vec![media, mask]);
    let before: Vec<_> = [3, 17].iter().map(|f| frame_rgba(&mut s, *f, 1.0).2).collect();
    let (n, kept) = crate::podcast_graphics::convert::convert_project(std::sync::Arc::make_mut(&mut s.project));
    assert_eq!((n, kept.len()), (1, 0), "{kept:?}");
    let g = s.project.podcast_graphics.values().next().unwrap();
    let work = crate::podcast_graphics::load(g).unwrap();
    let comp = work.project.comp(ec::project::ItemId(g.comp)).unwrap();
    let footage = comp.layers.iter().find(|l| matches!(l.source, ec::project::LayerSource::Footage { .. })).unwrap();
    let matte = footage.track_matte.unwrap();
    assert!(!comp.layer(matte.layer).unwrap().switches.video, "the mask layer only mattes");
    for (f, want) in [3, 17].iter().zip(&before) {
        let got = frame_rgba(&mut s, *f, 1.0).2;
        assert!(psnr(&got, want) > 30.0, "frame {f}: {}", psnr(&got, want));
    }
    // the check is not trivially true: the frames differ, and the mask cut some of the movie away
    assert!(psnr(&before[0], &before[1]) < 30.0);
}

/// LYR-019 / LYR-020: Create Shapes / Masks from Text inside a graphic; the file-reading
/// conversions stay out.
#[test]
fn create_shapes_and_masks_from_text_inside_a_graphic() {
    let mut s = demo();
    let r = s.execute("graphics.newText", json!({"text": "Hi"})).unwrap();
    let item = r["item"].as_u64().unwrap();
    let text = r["layer"].as_u64().unwrap();
    let run = |s: &mut Session, op: &str| {
        s.execute("podcast.graphic.command", json!({"item": item, "commands": [{"id": "layer.create", "params": {"op": op, "layers": [text]}}]}))
    };
    run(&mut s, "shapesFromText").unwrap();
    let l = native_layers(&s, item);
    assert_eq!(l.len(), 2);
    assert_eq!(kind(&l[0]), "shape", "outlines above the text");
    assert!(l[0].props.sub("contents").is_some_and(|c| c.groups().count() >= 2), "one group per character");
    assert!(run(&mut s, "shapesFromVector").is_err());
    assert!(run(&mut s, "editableText").is_err());
    run(&mut s, "masksFromText").unwrap();
    assert_eq!(native_layers(&s, item).len(), 3, "a solid with the character masks");
}
