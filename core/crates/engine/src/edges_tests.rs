use std::path::{Path, PathBuf};
use std::sync::Arc;

use assembly_geom::Vec2;
use assembly_project::keyframe::{Keyframe, Param, ParamValue};
use assembly_project::{ClipId, ItemId};
use assembly_time::Tick;
use serde_json::json;

use super::*;
use crate::media_test_util::{session_with, tmp_dir};

const SRC: (f64, f64) = (320.0, 180.0);

fn frame(pos: (f64, f64), scale: f64, crop: [f64; 4]) -> Frame {
    let k = scale / 100.0;
    Frame { mt: Tick(0), pos: Vec2::new(pos.0, pos.1), anchor: Vec2::new(160.0, 90.0), scale: (scale, scale), k: (k, k), crop }
}

fn covers(f: &Frame) -> bool {
    let p = picture(f, SRC);
    p[0] <= EPS && p[1] <= EPS && p[2] >= 320.0 - EPS && p[3] >= 180.0 - EPS
}

#[test]
fn a_push_in_that_shows_an_edge_is_held_full_frame() {
    // a push-in drifting 20 px right at 110 %: the left edge shows from frame 2 on
    let frames: Vec<Frame> = (0..5).map(|i| frame((160.0 + 4.0 * i as f64 + 12.0, 90.0), 110.0, [0.0; 4])).collect();
    assert!(!frames.iter().all(covers));
    let fixes = plan(&frames, SRC, 320.0, 180.0).expect("fixed");
    let new: Vec<Frame> = frames.iter().zip(&fixes).map(|(f, x)| fixed(f, *x, SRC, 320.0, 180.0)).collect();
    assert!(new.iter().all(covers), "{new:?}");
    // the nearest covering position: the picture's left edge on the frame's left edge, scale untouched
    assert!(new.iter().all(|f| (f.scale.0 - 110.0).abs() < 1e-9));
    assert!((picture(&new[4], SRC)[0]).abs() < 1e-6);
    assert_eq!(fixes[0], None, "frames that covered keep their values");
}

#[test]
fn a_picture_just_too_small_is_scaled_up_to_cover() {
    let f = frame((160.0, 90.0), 96.0, [0.0; 4]);
    let both = [frame((160.0, 90.0), 120.0, [0.0; 4]), f];
    let fixes = plan(&both, SRC, 320.0, 180.0).expect("fixed");
    let n = fixed(&f, fixes[1], SRC, 320.0, 180.0);
    assert!(covers(&n) && (n.scale.0 - 100.0).abs() < 1e-6, "{n:?}");
}

#[test]
fn deliberate_layouts_and_moves_are_left_alone() {
    // picture-in-picture: smaller than the frame all clip long
    assert!(plan(&[frame((80.0, 45.0), 40.0, [0.0; 4])], SRC, 320.0, 180.0).is_none());
    // a slide off the frame (an end-card push): uncovers far more than an accident
    let slide: Vec<Frame> = (0..6).map(|i| frame((160.0, 90.0 - 40.0 * i as f64), 100.0, [0.0; 4])).collect();
    assert!(plan(&slide, SRC, 320.0, 180.0).is_none());
    // a deliberate trim: a crop window inside the frame
    assert!(plan(&[frame((160.0, 90.0), 100.0, [10.0, 0.0, 0.0, 0.0])], SRC, 320.0, 180.0).is_none());
}

#[test]
fn a_stage_crop_keeps_its_place_in_the_frame_while_the_picture_moves() {
    // a layout page's stage: 120 % picture, cropped exactly at the frame's left edge, pushed 20 px too far left
    // picture spans x = pos.x - 192 .. pos.x + 192; its right edge at 300 (20 px short)
    let pos = (300.0 - 192.0, 90.0);
    let left_crop = (1.5 - (pos.0 - 192.0)) / (320.0 * 1.2) * 100.0; // a stage crop 1.5 px inside (key rounding)
    let f = frame(pos, 120.0, [left_crop, 0.0, 0.0, 0.0]);
    let ok = frame((160.0, 90.0), 120.0, [0.0; 4]);
    let fixes = plan(&[ok, f], SRC, 320.0, 180.0).expect("fixed");
    let n = fixed(&f, fixes[1], SRC, 320.0, 180.0);
    assert!(covers(&n), "{n:?}");
    assert!(window(&n, SRC)[0].abs() < 1e-6, "the crop still trims at the frame edge: {n:?}");
}

fn write_png(path: &Path, w: u32, h: u32, bar_right: u32) {
    image::RgbImage::from_fn(w, h, |x, _| if x >= w - bar_right { image::Rgb([0, 0, 0]) } else { image::Rgb([140, 150, 160]) }).save(path).unwrap();
}

fn still_session(bar_right: u32) -> (Session, ItemId, ItemId, PathBuf) {
    let dir = tmp_dir("edges");
    let p = dir.join("still.png");
    write_png(&p, 320, 180, bar_right);
    let (s, items, seq) = session_with(&[&p]);
    (s, items[0], seq, dir)
}

fn clip_of(s: &Session, seq: ItemId) -> ClipId {
    s.project.sequence(seq).unwrap().video_tracks[0].items[0].id
}

fn set_motion(s: &mut Session, seq: ItemId, pos: Vec<(Tick, Vec2)>, scale: f64) {
    let id = clip_of(s, seq);
    let mut p = (*s.project).clone();
    let c = p.sequence_mut(seq).unwrap().find_item_mut(id).unwrap().1;
    let mi = crate::page_layout::effect(c, "motion");
    let m = &mut c.effects[mi];
    let mut pp = Param::new(ParamValue::Vec2(pos[0].1));
    if pos.len() > 1 {
        pp.keyframes = pos.iter().map(|(t, v)| Keyframe::new(*t, ParamValue::Vec2(*v))).collect();
    }
    m.params.insert("position".into(), pp);
    m.params.insert("scale".into(), Param::new(ParamValue::Float(scale)));
    s.project = Arc::new(p);
}

fn picture_at(s: &Session, seq: ItemId, t: Tick) -> [f64; 4] {
    let q = s.project.sequence(seq).unwrap();
    let c = &q.video_tracks[0].items[0];
    let src = assembly_render::layer_size(&s.project, q, c.item).unwrap();
    let m = assembly_render::motion_matrix(q, c, src, c.effect_time_at(t));
    let a = m.apply(Vec2::new(0.0, 0.0));
    let b = m.apply(Vec2::new(f64::from(src.0), f64::from(src.1)));
    [a.x, a.y, b.x, b.y]
}

#[test]
fn the_guard_holds_a_keyed_push_in_full_frame_and_says_so_once() {
    let (mut s, _item, seq, dir) = still_session(0);
    let c = s.project.sequence(seq).unwrap().video_tracks[0].items[0].clone();
    let (t0, t1) = (c.effect_time_at(c.start), c.effect_time_at(Tick(c.start.0 + c.duration.0)));
    // 110 %: 16 px of slack each side; the push drifts 30 px right, so the left edge shows late in the clip
    set_motion(&mut s, seq, vec![(t0, Vec2::new(160.0, 90.0)), (t1, Vec2::new(190.0, 90.0))], 110.0);
    let end = Tick(c.start.0 + c.duration.0 - Tick::from_seconds_f64(0.05).0);
    assert!(picture_at(&s, seq, end)[0] > 1.0, "the edge shows before");
    let undo = s.history.undo.len();
    let r = s.execute("edges.guard", json!({})).unwrap();
    let line = r["edges"].as_str().unwrap_or_else(|| panic!("{r}"));
    assert!(line.starts_with("edges: ") && line.len() < 120, "{line}");
    assert_eq!(s.history.undo.len(), undo + 1, "one undo step");
    for i in 0..=20 {
        let t = Tick(c.start.0 + c.duration.0 * i / 21);
        let p = picture_at(&s, seq, t);
        assert!(p[0] <= 0.5 && p[2] >= 319.5, "covers at {i}: {p:?}");
    }
    // the start of the move is unchanged
    assert!((picture_at(&s, seq, c.start)[0] + 16.0).abs() < 0.1);
    // a second run has nothing to say and changes nothing
    let undo = s.history.undo.len();
    assert_eq!(s.execute("edges.guard", json!({})).unwrap(), json!({}));
    assert_eq!(s.history.undo.len(), undo);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_guard_leaves_picture_in_picture_alone() {
    let (mut s, _item, seq, dir) = still_session(0);
    set_motion(&mut s, seq, vec![(Tick(0), Vec2::new(250.0, 140.0))], 35.0);
    let before = s.project.clone();
    assert_eq!(s.execute("edges.guard", json!({})).unwrap(), json!({}));
    assert!(Arc::ptr_eq(&before, &s.project));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_source_with_its_own_black_bars_is_reported_and_never_moved() {
    let (mut s, item, seq, dir) = still_session(20);
    assert_eq!(bars_token(&mut s, item).as_deref(), Some("black bars right 6%"));
    assert!(crate::source_facts::source_line(&mut s, item).is_some_and(|l| l.starts_with("source: still.png · ") && l.contains("black bars right 6%")));
    // its picture shifted 10 px: the guard leaves it (the bars are part of the source)
    set_motion(&mut s, seq, vec![(Tick(0), Vec2::new(170.0, 90.0))], 100.0);
    assert_eq!(s.execute("edges.guard", json!({})).unwrap(), json!({}));
    let (mut s2, item2, _, dir2) = still_session(0);
    assert_eq!(bars_token(&mut s2, item2), None);
    assert_eq!(s2.project.item(item2).unwrap().metadata.get(META_BARS).map(String::as_str), Some("none"), "measured once, cached");
    let _ = std::fs::remove_dir_all(dir);
    let _ = std::fs::remove_dir_all(dir2);
}

#[test]
fn the_guard_leaves_a_keyed_or_master_cropped_clip_alone() {
    // combine (mid-greenscreen): a key + room crop on the master clip makes the picture deliberately see-through and
    // smaller at the sides; a push-in that would show an edge must not be scaled back up
    for effect in ["chroma_key", "crop"] {
        let (mut s, item, seq, dir) = still_session(0);
        let c = s.project.sequence(seq).unwrap().video_tracks[0].items[0].clone();
        let (t0, t1) = (c.effect_time_at(c.start), c.effect_time_at(Tick(c.start.0 + c.duration.0)));
        set_motion(&mut s, seq, vec![(t0, Vec2::new(160.0, 90.0)), (t1, Vec2::new(190.0, 90.0))], 110.0);
        s.execute("effects.apply", json!({"master": item.0, "effect": effect})).unwrap();
        let before = s.project.clone();
        assert_eq!(s.execute("edges.guard", json!({})).unwrap(), json!({}), "{effect}");
        assert!(Arc::ptr_eq(&before, &s.project), "{effect}");
        let _ = std::fs::remove_dir_all(dir);
    }
}
