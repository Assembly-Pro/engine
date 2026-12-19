use assembly_geom::Vec2;
use assembly_media::subjects::Found;
use assembly_time::Tick;
use serde_json::json;

use crate::masks_tests::{tracking_session, truth};
use crate::subjects::{SubjectTrack, stored};

const FPS: assembly_time::FrameRate = assembly_time::FrameRate::FPS_24;

/// The disc's box at frame `k` as shares of the 320 x 240 picture (radius 70, growing 1 %/frame).
fn disc_box(k: f64) -> [f32; 4] {
    let c = truth(k).apply(Vec2::ZERO);
    let r = 70.0 * (1.0 + 0.01 * k);
    [((c.x - r) / 320.0) as f32, ((c.y - r) / 240.0) as f32, (2.0 * r / 320.0) as f32, (2.0 * r / 240.0) as f32]
}

fn centre_px(b: &[f32; 4]) -> Vec2 {
    Vec2::new((b[0] + b[2] / 2.0) as f64 * 320.0, (b[1] + b[3] / 2.0) as f64 * 240.0)
}

#[test]
fn tracking_a_box_follows_the_disc_and_stores_it_on_the_media() {
    let (mut s, clip) = tracking_session();
    s.set_playhead(FPS.tick_of(10));
    let r = s.execute("subject.track", json!({"box": disc_box(10.0), "name": "disc"})).unwrap();
    assert_eq!(r["name"], "disc", "{r}");
    assert_eq!(r["frames"], 48, "{r}");
    let item = s.active_sequence().unwrap().find_item(clip).unwrap().1.item;
    let t = stored(&s, item).into_iter().next().unwrap();
    assert!(t.boxes.iter().filter(|b| b.is_some()).count() >= 40, "followed most frames: {r}");
    let mut worst = 0.0f64;
    for k in [0usize, 5, 10, 20, 30, 40] {
        if let Some(b) = t.box_at(FPS.tick_of(k as i64)) {
            worst = worst.max((centre_px(&b) - truth(k as f64).apply(Vec2::ZERO)).length());
        }
    }
    eprintln!("subject tracking: worst centre error {worst:.2} px");
    assert!(worst < 6.0, "centre error {worst} px");
    let h = s.execute("history.list", json!({})).unwrap();
    assert_eq!(h["undo"].as_array().unwrap().last().unwrap(), "Track Subject");
}

#[test]
fn a_pinned_title_moves_with_the_subject_and_keeps_editable_keys() {
    let (mut s, clip) = tracking_session();
    s.set_playhead(Tick::ZERO);
    s.execute("subject.track", json!({"box": disc_box(0.0), "name": "disc", "clip": clip.0})).unwrap();
    let made = s.execute("graphics.newText", json!({"text": "Name", "seconds": 1.5, "time": 0, "newClip": true})).unwrap();
    let g = made["clip"].as_u64().unwrap();
    let before = s.history.undo.len();
    let r = s.execute("subject.pin", json!({"clip": g, "name": "disc"})).unwrap();
    assert_eq!(s.history.undo.len(), before + 1, "one undo step");
    let keys = r["keys"].as_u64().unwrap();
    assert!((2..36).contains(&keys), "thinned keys: {r}");
    let seq = s.active_sequence().unwrap();
    let gi = seq.find_item(assembly_project::ClipId(g)).unwrap().1;
    let pos = gi.effect("motion").unwrap().param("position").unwrap();
    assert!(pos.is_animated());
    // the title moves as far as the disc: 3 px/frame right, 1.2 down
    let at = |k: i64| pos.vec2_at(gi.effect_time_at(FPS.tick_of(k)));
    let d = at(30) - at(0);
    assert!((d.x - 90.0).abs() < 8.0 && (d.y - 36.0).abs() < 8.0, "moved {d:?}");
}

#[test]
fn labelling_and_zooming_are_one_undo_each() {
    let (mut s, clip) = tracking_session();
    s.set_playhead(Tick::ZERO);
    let before = s.history.undo.len();
    let r = s.execute("subject.label", json!({"text": "Disc", "box": disc_box(0.0), "name": "disc", "clip": clip.0})).unwrap();
    assert_eq!(s.history.undo.len(), before + 1, "track + text + pin = one undo: {r}");
    assert!(r["tracked"].is_object(), "tracked first: {r}");
    let before = s.history.undo.len();
    let z = s.execute("subject.zoom", json!({"name": "disc", "clip": clip.0, "amount": 150, "ease": 0.25})).unwrap();
    assert_eq!(s.history.undo.len(), before + 1, "{z}");
    assert!(z.get("tracked").is_none(), "reuses the stored track: {z}");
    // mid-clip the disc sits near the frame centre, at 150 %
    let seq = s.active_sequence().unwrap().clone();
    let vi = seq.find_item(clip).unwrap().1.clone();
    let k = 24i64;
    let t = FPS.tick_of(k);
    let mt = vi.effect_time_at(t);
    assert!((vi.effect("motion").unwrap().f64_at("scale", mt) - 150.0).abs() < 0.5);
    let src = assembly_render::layer_size(&s.project, &seq, vi.item).unwrap();
    let m = assembly_render::motion_matrix(&seq, &vi, src, mt);
    let on_screen = m.apply(truth(k as f64).apply(Vec2::ZERO));
    // the frame stays covered, so the disc may stop short of the centre; it must move toward it
    let before_zoom = truth(k as f64).apply(Vec2::ZERO);
    let c = Vec2::new(160.0, 120.0);
    assert!((on_screen - c).length() < (before_zoom - c).length() + 1.0, "{on_screen:?} vs {before_zoom:?}");
    // the frame stays covered
    let (a, b) = (m.apply(Vec2::new(0.0, 0.0)), m.apply(Vec2::new(src.0 as f64, src.1 as f64)));
    assert!(a.x <= 0.5 && a.y <= 0.5 && b.x >= 319.5 && b.y >= 239.5, "{a:?} {b:?}");
}

#[test]
fn words_pick_the_right_candidate() {
    let f = |kind: &'static str, x: f32, w: f32| Found { kind, rect: [x, 0.2, w, 0.5], confidence: 0.9 };
    let c = vec![f("person", 0.05, 0.2), f("person", 0.4, 0.3), f("person", 0.75, 0.2), f("object", 0.3, 0.1), f("face", 0.45, 0.05)];
    let pick = |w: &str| crate::subjects::pick(&c, w).map(|f| (f.kind, f.rect[0]));
    assert_eq!(pick("the guy on the left"), Some(("person", 0.05)));
    assert_eq!(pick("person on the right"), Some(("person", 0.75)));
    assert_eq!(pick("her"), Some(("person", 0.4)), "biggest person");
    assert_eq!(pick(""), Some(("person", 0.4)));
    assert_eq!(pick("the ball"), Some(("object", 0.3)));
    assert_eq!(pick("his face"), Some(("face", 0.45)));
    assert_eq!(crate::subjects::pick(&[], "anyone"), None);
}

#[test]
fn stored_boxes_blend_and_gaps_stay_gaps() {
    let t = SubjectTrack {
        name: "x".into(),
        words: String::new(),
        kind: "object".into(),
        start: 0,
        step: 100,
        boxes: vec![Some([0.0, 0.0, 0.2, 0.2]), Some([0.2, 0.0, 0.2, 0.2]), None, Some([0.5, 0.5, 0.1, 0.1])],
    };
    assert_eq!(t.box_at(Tick(50)).map(|b| (b[0] * 100.0).round()), Some(10.0));
    assert!(t.box_at(Tick(200)).is_none(), "a gap");
    assert!(t.box_at(Tick(-200)).is_none() && t.box_at(Tick(10_000)).is_none());
    let bad = SubjectTrack { step: 0, ..t };
    assert!(bad.box_at(Tick(0)).is_none(), "a zero step never divides");
}

#[test]
fn hostile_params_are_refused_without_a_crash() {
    let (mut s, clip) = tracking_session();
    for p in [json!({"box": [0.1, 0.1, 0.0, 0.2]}), json!({"box": "nope"}), json!({"clip": 999_999}), json!({"at": [f64::MAX, 0.5], "clip": clip.0})] {
        let _ = s.execute("subject.track", p);
    }
    assert!(s.execute("subject.zoom", json!({"amount": 5000, "box": disc_box(0.0)})).is_err());
    assert!(s.execute("subject.label", json!({"text": "  "})).is_err());
    assert!(s.execute("subject.pin", json!({})).is_err(), "nothing selected to pin");
}

/// A box or point in the source's pixels reads as shares; a point at the top edge (a menu in a screen recording)
/// gives a box inside the picture.
#[test]
fn boxes_in_pixels_and_points_at_the_edge() {
    use crate::subjects::{pixels_to_shares, point_box};
    let b = pixels_to_shares(&[1700.0, 40.0, 200.0, 75.0], 1920, 1080);
    assert!((b[0] - 0.8854).abs() < 1e-3 && (b[1] - 0.0370).abs() < 1e-3 && (b[2] - 0.1042).abs() < 1e-3 && (b[3] - 0.0694).abs() < 1e-3, "{b:?}");
    assert_eq!(pixels_to_shares(&[0.5, 0.5], 1920, 1080), vec![0.5, 0.5], "shares stay shares");
    let r = point_box(&[0.94, 0.07]);
    assert!(r[0] >= 0.029 && r[1] >= 0.029 && r[0] + r[2] <= 0.971 && r[1] + r[3] <= 0.971, "inside the edge margin the follower stops at: {r:?}");
    assert!(r[0] <= 0.94 && 0.94 <= r[0] + r[2] && r[1] <= 0.07 && 0.07 <= r[1] + r[3], "the point stays inside its box: {r:?}");
}
