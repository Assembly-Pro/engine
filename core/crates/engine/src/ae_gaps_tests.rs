//! The native graphic covers the removed the reference editor graphic's abilities, the reference motion graphics app way
//! (mesh decision 3): engine checks behind the `ae_gaps_ui` UI tests.
use assembly_motion_engine as ec;
use serde_json::json;

use crate::Session;
use assembly_project::ItemId;

fn session() -> Session {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":320,"height":180,"fps":30,"video":2,"audio":1})).unwrap();
    s
}

/// A new native graphic holding one text layer: (graphic item, layer id).
fn text(s: &mut Session, words: &str) -> (u64, u64) {
    let r = s.execute("graphics.newText", json!({"text": words})).unwrap();
    (r["item"].as_u64().unwrap(), r["layer"].as_u64().unwrap())
}

fn doc(s: &Session, item: u64, layer: u64) -> ec::keyframe::TextDoc {
    let g = s.project.podcast_graphics.get(&ItemId(item)).unwrap();
    let work = crate::podcast_graphics::load(g).unwrap();
    let l = work.project.comp(ec::project::ItemId(g.comp)).unwrap().layer(ec::project::LayerId(layer)).unwrap().clone();
    match &l.props.prop("text/sourceText").unwrap().value {
        ec::keyframe::Value::Text(d) => (**d).clone(),
        v => panic!("not text: {v:?}"),
    }
}

/// The reference motion graphics app pair kerning is stored on the pair's second character; the others keep Metrics.
#[test]
fn pair_kerning_through_the_graphic_command_marks_one_character() {
    let mut s = session();
    let (item, layer) = text(&mut s, "AVATAR");
    let set = json!({"id":"layer.setText","params":{"layer":layer,"range":[1,2],"kerning":-80}});
    s.execute("podcast.graphic.command", json!({"item":item,"commands":[set]})).unwrap();
    let kern: Vec<_> = doc(&s, item, layer).runs().iter().flat_map(|r| std::iter::repeat_n(r.style.kerning, r.len)).collect();
    assert_eq!(kern.len(), 6);
    assert_eq!(kern[1], ec::keyframe::text_doc::Kerning::Manual(-80.0));
    assert!(kern.iter().enumerate().all(|(i, k)| i == 1 || *k == ec::keyframe::text_doc::Kerning::Metrics), "{kern:?}");
}

/// The reference motion graphics app Character panel stroke settings on native text: Fill Over Stroke is a document setting,
/// stroke width and colour go to the characters; one Undo for the batch.
#[test]
fn text_stroke_order_and_width_through_the_graphic_command() {
    let mut s = session();
    let (item, layer) = text(&mut s, "Outline");
    let undo = s.history.undo.len();
    let ops = json!([{"id":"layer.setText","params":{"layer":layer,"applyStroke":true,"strokeWidth":6,"stroke":"#ff0000","strokeOverFill":false}}]);
    s.execute("podcast.graphic.command", json!({"item":item,"commands":ops})).unwrap();
    let d = doc(&s, item, layer);
    assert!(!d.stroke_over_fill);
    let style = &d.runs()[0].style;
    assert!(style.apply_stroke);
    assert_eq!(style.stroke_width, 6.0);
    assert_eq!(style.stroke, [1.0, 0.0, 0.0, 1.0]);
    assert_eq!(s.history.undo.len(), undo + 1);
}

/// The reference motion graphics app footage layer: a Project video dropped into a native graphic becomes a footage layer at the
/// top (one Undo) that plays in sync: with the graphic at the sequence start covering the frame,
/// the program shows the same frames as the movie itself.
#[test]
fn project_video_inside_a_graphic_is_a_top_footage_layer_in_sync() {
    use crate::media_test_util::{frame_rgba, make_movie, psnr, session_with, tmp_dir};
    let movie = tmp_dir("ae-footage").join("plasma.mov");
    make_movie(&movie, assembly_media::DemoScene::Plasma, 64, 36, 24);
    let (mut s, items, _) = session_with(&[&movie]);
    let plain: Vec<_> = [3, 17].iter().map(|f| frame_rgba(&mut s, *f, 1.0).2).collect();
    s.set_playhead(assembly_time::Tick::ZERO);
    let (item, layer) = text(&mut s, "Cover");
    let big = json!([{"id":"layer.setText","params":{"layer":layer,"size":30,"fill":"#ff0000"}}]);
    s.execute("podcast.graphic.command", json!({"item":item,"commands":big})).unwrap();
    assert!(psnr(&frame_rgba(&mut s, 3, 1.0).2, &plain[0]) < 35.0, "the text graphic shows over the movie");
    let undo = s.history.undo.len();
    let r = s.execute("podcast.graphic.addFootage", json!({"item":item,"media":items[0].0})).unwrap();
    assert_eq!(s.history.undo.len(), undo + 1);
    let g = s.project.podcast_graphics.get(&ItemId(item)).unwrap();
    let work = crate::podcast_graphics::load(g).unwrap();
    let comp = work.project.comp(ec::project::ItemId(g.comp)).unwrap();
    assert_eq!(comp.layers.len(), 2);
    assert_eq!(Some(comp.layers[0].id.0), r["layer"].as_u64(), "the footage layer is on top");
    assert!(matches!(comp.layers[0].source, ec::project::LayerSource::Footage { .. }));
    for (f, want) in [3, 17].iter().zip(&plain) {
        let got = frame_rgba(&mut s, *f, 1.0).2;
        assert!(psnr(&got, want) > 35.0, "frame {f} matches the movie at the same time: {}", psnr(&got, want));
    }
    // Different frames differ (the check above is not trivially true).
    assert!(psnr(&plain[0], &plain[1]) < 35.0);
    // The text layer brought above mattes the footage (the reference motion graphics app Track Matte, alpha; the compositing is
    // The reference motion graphics app-verified in the motion engine).
    let footage = r["layer"].as_u64().unwrap();
    let matte = json!([{"id":"layer.arrange","params":{"layers":[layer],"to":"front"}},
        {"id":"layer.setTrackMatte","params":{"layer":footage,"matte":layer,"kind":"alpha"}}]);
    s.execute("podcast.graphic.command", json!({"item":item,"commands":matte})).unwrap();
    let g = s.project.podcast_graphics.get(&ItemId(item)).unwrap();
    let work = crate::podcast_graphics::load(g).unwrap();
    let comp = work.project.comp(ec::project::ItemId(g.comp)).unwrap();
    assert_eq!(comp.layers[0].id.0, layer, "the text is on top");
    assert!(comp.layer(ec::project::LayerId(footage)).unwrap().track_matte.is_some(), "the footage is matted");
    s.execute("edit.undo", json!({})).unwrap();
    // Audio-only and non-file items are refused.
    assert!(s.execute("podcast.graphic.addFootage", json!({"item":item,"media":item})).is_err());
    s.execute("edit.undo", json!({})).unwrap();
    let g = s.project.podcast_graphics.get(&ItemId(item)).unwrap();
    assert_eq!(crate::podcast_graphics::load(g).unwrap().project.comp(ec::project::ItemId(g.comp)).unwrap().layers.len(), 1);
}

/// Polish: The reference motion graphics app's Align panel on a native graphic. Align to the selection / composition and
/// distribute centres, one Undo each; a locked layer in the selection stays where it is.
#[test]
fn align_and_distribute_layers_leave_locked_layers_and_undo_in_one_step() {
    let mut s = session();
    let (item, _) = text(&mut s, "Title");
    let cmd = |s: &mut Session, ops: serde_json::Value| s.execute("podcast.graphic.command", json!({"item": item, "commands": ops})).unwrap();
    let mut ids = vec![];
    for (i, x) in [40.0, 70.0, 150.0, 200.0].iter().enumerate() {
        let r = cmd(&mut s, json!([{"id":"layer.newSolid","params":{"name":format!("Box {i}"),"width":20,"height":20}}]));
        let id = r["results"][0]["layer"].as_u64().unwrap_or_else(|| panic!("{r}"));
        cmd(&mut s, json!([{"id":"prop.set","params":{"layer":id,"path":"transform/position","value":[x, 30.0 + 10.0 * i as f64, 0.0]}}]));
        ids.push(id);
    }
    let locked = ids[3];
    cmd(&mut s, json!([{"id":"layer.setSwitch","params":{"layers":[locked],"switch":"locked","value":true}}]));
    let pos = |s: &Session, id: u64| {
        let g = s.project.podcast_graphics.get(&ItemId(item)).unwrap();
        let work = crate::podcast_graphics::load(g).unwrap();
        let l = work.project.comp(ec::project::ItemId(g.comp)).unwrap().layer(ec::project::LayerId(id)).unwrap().clone();
        let v = l.props.prop("transform/position").unwrap().value.to_json();
        (v[0].as_f64().unwrap(), v[1].as_f64().unwrap())
    };
    let undo = s.history.undo.len();
    // Align Left to the selection: every unlocked box lines up with the leftmost one
    cmd(&mut s, json!([{"id":"layer.align","params":{"edge":"left","to":"selection","layers":ids}}]));
    for id in &ids[..3] {
        assert_eq!(pos(&s, *id).0, 40.0, "box {id} aligned left");
    }
    assert_eq!(pos(&s, locked), (200.0, 60.0), "locked layer did not move");
    assert_eq!(s.history.undo.len(), undo + 1, "one Undo");
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(pos(&s, ids[1]).0, 70.0, "undo puts it back");
    // Distribute horizontal centres: 40, 95, 150
    cmd(&mut s, json!([{"id":"layer.distribute","params":{"mode":"hcenter","layers":ids}}]));
    assert_eq!([pos(&s, ids[0]).0, pos(&s, ids[1]).0, pos(&s, ids[2]).0], [40.0, 95.0, 150.0]);
    assert_eq!(pos(&s, locked).0, 200.0);
    // Align Top to the composition
    cmd(&mut s, json!([{"id":"layer.align","params":{"edge":"top","to":"composition","layers":ids}}]));
    assert_eq!(pos(&s, ids[2]).1, 10.0);
    assert_eq!(pos(&s, locked).1, 60.0);
}

/// Polish: a footage layer whose file went missing is offline (draws nothing); the rest of the
/// graphic still draws exactly as without it, and the graphic still edits. Before, the whole
/// graphic went blank and every edit was refused.
#[test]
fn missing_footage_inside_a_graphic_leaves_the_rest_drawn_and_editable() {
    use crate::media_test_util::{frame_rgba, psnr, tmp_dir};
    let png = tmp_dir("offline-footage").join("logo.png");
    image::RgbaImage::from_pixel(8, 8, image::Rgba([0, 120, 255, 255])).save(&png).unwrap();
    let mut s = session();
    let blank = frame_rgba(&mut s, 3, 1.0).2;
    s.set_playhead(assembly_time::Tick::ZERO);
    let (item, layer) = text(&mut s, "Cover");
    let big = json!([{"id":"layer.setText","params":{"layer":layer,"size":30,"fill":"#ff0000"}}]);
    s.execute("podcast.graphic.command", json!({"item":item,"commands":big})).unwrap();
    let text_only = frame_rgba(&mut s, 3, 1.0).2;
    assert!(psnr(&text_only, &blank) < 35.0, "the text shows");
    let media = s.execute("file.import", json!({"paths":[png.to_string_lossy()]})).unwrap()["items"][0].as_u64().unwrap();
    s.set_playhead(assembly_time::Tick::ZERO);
    s.execute("podcast.graphic.addFootage", json!({"item":item,"media":media})).unwrap();
    // the footage file goes missing (moved / deleted after the project was saved)
    let mut g = s.project.podcast_graphics.get(&ItemId(item)).unwrap().clone();
    let mut work = crate::podcast_graphics::load(&g).unwrap();
    for it in std::sync::Arc::make_mut(&mut work.project).items.values_mut() {
        if let ec::project::ItemKind::Footage(f) = &mut it.kind {
            f.path = tmp_dir("offline-footage").join("gone.png").to_string_lossy().into_owned();
        }
    }
    crate::podcast_graphics::save(&mut g, &work).unwrap();
    s.edit("Footage goes missing", |p, _| {
        p.podcast_graphics.insert(ItemId(item), g);
        Ok(())
    })
    .unwrap();
    let offline = frame_rgba(&mut s, 3, 1.0).2;
    assert!(psnr(&offline, &text_only) > 45.0, "text drawn, offline layer empty: {}", psnr(&offline, &text_only));
    let green = json!([{"id":"layer.setText","params":{"layer":layer,"fill":"#00ff00"}}]);
    s.execute("podcast.graphic.command", json!({"item":item,"commands":green})).expect("the graphic still edits");
    assert!(psnr(&frame_rgba(&mut s, 3, 1.0).2, &text_only) < 35.0, "the edit shows");
}
