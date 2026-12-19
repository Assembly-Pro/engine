//! `qc.motion`: one test per check, plus a clean composition with no findings.

use std::sync::Arc;

use assembly_motion_time::Tick;
use serde_json::{Value, json};

use crate::Session;

/// A 640x360, 2 s comp with a dark blue backdrop solid.
fn session() -> Session {
    let mut s = Session::new();
    s.execute("comp.new", json!({"name": "C", "width": 640, "height": 360, "duration": 2})).unwrap();
    s.execute("layer.newSolid", json!({"name": "Backdrop", "color": "#202060"})).unwrap();
    s
}

fn text(s: &mut Session, name: &str, size: f64, fill: [f64; 3], pos: [f64; 2]) -> u64 {
    let id = s.execute("layer.newText", json!({"text": name, "name": name, "size": size, "fill": fill})).unwrap()["layer"].as_u64().unwrap();
    s.execute("prop.set", json!({"layer": id, "path": "transform/position", "value": pos})).unwrap();
    id
}

fn qc(s: &mut Session, p: Value) -> Vec<String> {
    let out = s.execute("qc.motion", p).unwrap();
    out["findings"].as_array().unwrap().iter().map(|f| f.as_str().unwrap().to_string()).collect()
}

fn has(f: &[String], who: &str, what: &str) -> bool {
    f.iter().any(|l| l.starts_with(who) && l.contains(what))
}

fn layer_mut(s: &mut Session, id: u64) -> &mut assembly_motion_project::Layer {
    let cid = s.active_comp_id().unwrap();
    Arc::make_mut(&mut s.project).comp_mut(cid).unwrap().layers.iter_mut().find(|l| l.id.0 == id).unwrap()
}

#[test]
fn a_clean_composition_has_no_findings() {
    let mut s = session();
    text(&mut s, "Title", 48.0, [1.0, 1.0, 1.0], [320.0, 180.0]);
    let f = qc(&mut s, json!({}));
    assert!(f.is_empty(), "{f:?}");
}

#[test]
fn text_off_frame_cut_off_and_outside_title_safe() {
    let mut s = session();
    text(&mut s, "Gone", 48.0, [1.0; 3], [2000.0, 180.0]);
    text(&mut s, "Edge", 48.0, [1.0; 3], [630.0, 180.0]);
    text(&mut s, "Low", 48.0, [1.0; 3], [320.0, 340.0]);
    let f = qc(&mut s, json!({}));
    assert!(has(&f, "Gone @0.00s", "off-frame"), "{f:?}");
    assert!(has(&f, "Edge @0.00s", "cut off at the right edge"), "{f:?}");
    assert!(has(&f, "Low @0.00s", "outside title-safe (bottom)"), "{f:?}");
    assert!(f.iter().any(|l| l.contains("more checked frames")), "repeats fold into one line: {f:?}");
}

#[test]
fn a_slide_in_is_judged_where_it_lands() {
    let mut s = session();
    let id = text(&mut s, "Slide", 48.0, [1.0; 3], [320.0, 180.0]);
    s.execute("prop.addKey", json!({"layer": id, "path": "transform/position", "time": 0.0, "value": [-400.0, 180.0]})).unwrap();
    s.execute("prop.addKey", json!({"layer": id, "path": "transform/position", "time": 0.5, "value": [320.0, 180.0]})).unwrap();
    let f = qc(&mut s, json!({}));
    assert!(f.is_empty(), "moving frames are not reported: {f:?}");
}

#[test]
fn small_text_is_reported_once_by_its_largest_size() {
    let mut s = session();
    text(&mut s, "Tiny", 6.0, [1.0; 3], [320.0, 180.0]);
    let f = qc(&mut s, json!({}));
    assert!(has(&f, "Tiny", "6px tall at most; use at least 9px"), "{f:?}");
}

#[test]
fn overlapping_texts() {
    let mut s = session();
    text(&mut s, "One", 48.0, [1.0; 3], [320.0, 180.0]);
    text(&mut s, "Two", 48.0, [1.0; 3], [325.0, 185.0]);
    let f = qc(&mut s, json!({}));
    assert!(f.iter().any(|l| l.contains("One") && l.contains("Two") && l.contains("texts overlap")), "{f:?}");
}

#[test]
fn layers_never_visible() {
    let mut s = session();
    let ghost = text(&mut s, "Ghost", 48.0, [1.0; 3], [320.0, 120.0]);
    s.execute("prop.set", json!({"layer": ghost, "path": "transform/opacity", "value": 0})).unwrap();
    let late = text(&mut s, "Late", 48.0, [1.0; 3], [320.0, 240.0]);
    let l = layer_mut(&mut s, late);
    l.in_point = Tick::from_seconds_f64(3.0);
    l.out_point = Tick::from_seconds_f64(4.0);
    let f = qc(&mut s, json!({}));
    assert!(has(&f, "Ghost", "never visible"), "{f:?}");
    assert!(has(&f, "Late", "outside the composition's time"), "{f:?}");
}

#[test]
fn keyframes_outside_the_layer_time() {
    let mut s = session();
    let id = text(&mut s, "Keys", 48.0, [1.0; 3], [320.0, 180.0]);
    layer_mut(&mut s, id).out_point = Tick::from_seconds_f64(1.0);
    s.execute("prop.addKey", json!({"layer": id, "path": "transform/opacity", "time": 0.0, "value": 100})).unwrap();
    s.execute("prop.addKey", json!({"layer": id, "path": "transform/opacity", "time": 1.5, "value": 0})).unwrap();
    let f = qc(&mut s, json!({}));
    assert!(has(&f, "Keys @1.50s", "1 keyframe(s) (Opacity) outside the layer's time 0.00-1.00s"), "{f:?}");
}

#[test]
fn blank_and_near_black_frames() {
    let mut s = Session::new();
    s.execute("comp.new", json!({"name": "C", "width": 640, "height": 360, "duration": 2})).unwrap();
    let id = text(&mut s, "Later", 48.0, [1.0; 3], [320.0, 180.0]);
    layer_mut(&mut s, id).in_point = Tick::from_seconds_f64(1.0);
    let f = qc(&mut s, json!({"times": [0.5, 1.5]}));
    assert_eq!(f.len(), 1, "{f:?}");
    assert!(has(&f, "Composition @0.50s", "nothing is visible"), "{f:?}");
    s.execute("layer.newSolid", json!({"name": "Black", "color": "#000000"})).unwrap();
    let f = qc(&mut s, json!({"times": [0.5]}));
    assert!(has(&f, "Composition @0.50s", "near-black"), "{f:?}");
}

#[test]
fn low_contrast_text() {
    let mut s = session();
    text(&mut s, "Dim", 48.0, [0.1, 0.1, 0.3], [320.0, 180.0]);
    let f = qc(&mut s, json!({"times": [1.0]}));
    assert!(has(&f, "Dim @1.00s", "low contrast"), "{f:?}");
}

#[test]
fn a_cue_missed_by_a_few_frames() {
    let mut s = session();
    let id = text(&mut s, "Pop", 48.0, [1.0; 3], [320.0, 180.0]);
    s.execute("prop.addKey", json!({"layer": id, "path": "transform/opacity", "time": 1.3, "value": 100})).unwrap();
    s.execute("comp.addMarker", json!({"time": 1.0, "comment": "Price"})).unwrap();
    let f = qc(&mut s, json!({}));
    assert!(has(&f, "Pop @1.00s", "cue \"Price\" at 1.00s is missed by 0.30s (late)"), "{f:?}");
    // On time (within two frames), and host cues, are fine.
    let f = qc(&mut s, json!({"cues": [{"name": "Beat", "time": 1.3}]}));
    assert!(!f.iter().any(|l| l.contains("Beat")), "{f:?}");
}

#[test]
fn bad_times_are_refused() {
    let mut s = session();
    assert!(s.execute("qc.motion", json!({"times": []})).is_err());
    assert!(s.execute("qc.motion", json!({"times": ["soon"]})).is_err());
}

#[test]
fn a_text_and_its_shadow_copy_are_not_an_overlap() {
    let mut s = session();
    text(&mut s, "Title", 48.0, [0.0; 3], [324.0, 184.0]);
    let fill = text(&mut s, "Title", 48.0, [1.0; 3], [320.0, 180.0]);
    layer_mut(&mut s, fill).name = "Title fill".into();
    let f = qc(&mut s, json!({}));
    assert!(!f.iter().any(|l| l.contains("texts overlap")), "{f:?}");
}

#[test]
fn keys_inside_a_move_are_not_cue_events() {
    let mut s = session();
    let id = text(&mut s, "Wobble", 48.0, [1.0; 3], [320.0, 180.0]);
    for (i, t) in [0.0, 0.5, 1.0, 1.5].iter().enumerate() {
        s.execute("prop.addKey", json!({"layer": id, "path": "transform/opacity", "time": t, "value": 100.0 - (i % 2) as f64 * 40.0})).unwrap();
    }
    s.execute("comp.addMarker", json!({"time": 1.2, "comment": "Chapter"})).unwrap();
    let f = qc(&mut s, json!({}));
    assert!(!f.iter().any(|l| l.contains("Chapter")), "{f:?}");
}

#[test]
fn a_span_keeps_the_checks_to_the_part_that_plays() {
    let mut s = session();
    let id = text(&mut s, "Late", 48.0, [1.0; 3], [2000.0, 180.0]);
    s.execute("prop.addKey", json!({"layer": id, "path": "transform/position", "time": 1.0, "value": [2000.0, 180.0]})).unwrap();
    s.execute("prop.addKey", json!({"layer": id, "path": "transform/position", "time": 1.04, "value": [320.0, 180.0]})).unwrap();
    s.execute("comp.addMarker", json!({"time": 0.3, "comment": "Early"})).unwrap();
    let intro = text(&mut s, "Intro", 48.0, [1.0; 3], [320.0, 120.0]);
    layer_mut(&mut s, intro).out_point = Tick::from_seconds_f64(1.0);
    let cid = s.active_comp_id().unwrap();
    let span = Some((Tick::from_seconds_f64(1.2), Tick::from_seconds_f64(2.0)));
    let f = crate::qc::motion(&s, cid, None, &[], None, span, ("title", crate::qc::TITLE_SAFE));
    assert!(f.is_empty(), "the off-frame start, the early cue and the intro never play: {f:?}");
    assert!(has(&crate::qc::motion(&s, cid, None, &[], None, None, ("title", crate::qc::TITLE_SAFE)), "Late @0.00s", "off-frame"));
}

/// `layout: true`: what is on screen as text (box, opacity, text), top first, at the given times.
#[test]
fn layout_lists_what_is_on_screen() {
    let mut s = session();
    text(&mut s, "Title", 48.0, [1.0; 3], [320.0, 180.0]);
    let out = s.execute("qc.motion", json!({"times": [0.5], "layout": true})).unwrap();
    let lines: Vec<&str> = out["layout"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].starts_with("@0.50s: Title ["), "top layer first: {lines:?}");
    assert!(lines[0].contains("100% \"Title\"") && lines[0].contains("; Backdrop [0,0 640x360] 100%"), "{lines:?}");
    // Default: three moments; without `layout` there is none.
    assert_eq!(s.execute("qc.motion", json!({"layout": true})).unwrap()["layout"].as_array().unwrap().len(), 3);
    assert!(s.execute("qc.motion", json!({})).unwrap().get("layout").is_none());
}

#[test]
fn a_text_box_too_small_for_its_text() {
    let mut s = session();
    let words = "One two three four five six seven eight nine ten eleven twelve";
    let id = s.execute("layer.newText", json!({"text": words, "name": "Body", "size": 24, "box": [120, 100, 200, 40], "fill": [1, 1, 1]})).unwrap()["layer"]
        .as_u64()
        .unwrap();
    let f = qc(&mut s, json!({}));
    let line = f.iter().find(|l| l.starts_with("Body @0.00s: text box too small")).unwrap_or_else(|| panic!("{f:?}"));
    assert!(line.contains(&format!("layer.setText {{layer: {id}, box: [-100, -20, 200, ")), "{line}");
    // The box it suggests fits: no finding after.
    let need: f64 = line.split(", ").nth(3).and_then(|h| h.split(']').next()).and_then(|h| h.parse().ok()).unwrap();
    s.execute("layer.setText", json!({"layer": id, "box": [-100, -20, 200, need]})).unwrap();
    assert!(!has(&qc(&mut s, json!({})), "Body", "too small"), "fits now");
}

#[test]
fn short_form_safe_zone_covers_text_and_key_layers() {
    let mut s = Session::new();
    s.execute("comp.new", json!({"name": "Short", "width": 360, "height": 640, "duration": 2})).unwrap();
    s.execute("layer.newSolid", json!({"name": "Backdrop", "color": "#202060"})).unwrap();
    // 80% down: inside title-safe, under the app's caption stack. A small logo on the like/comment rail.
    text(&mut s, "Caption", 24.0, [1.0; 3], [180.0, 540.0]);
    let logo = s.execute("layer.newSolid", json!({"name": "Logo", "color": "#ffffff", "width": 40, "height": 40})).unwrap()["layer"].as_u64().unwrap();
    s.execute("prop.set", json!({"layer": logo, "path": "transform/position", "value": [335, 320]})).unwrap();
    let r = s.execute("qc.motion", json!({})).unwrap();
    assert_eq!(r["safe"], "short", "portrait comps default to short-form");
    let f: Vec<String> = r["findings"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
    assert!(has(&f, "Caption @0.00s", "under the short-form app UI (bottom)"), "{f:?}");
    assert!(has(&f, "Logo @0.00s", "layer is under the short-form app UI (right)"), "{f:?}");
    // The classic guide on the same frame: the caption is inside it, the logo is not text.
    let f = qc(&mut s, json!({"safe": "title"}));
    assert!(!has(&f, "Caption", "safe") && !has(&f, "Logo", "app UI"), "{f:?}");
    assert!(s.execute("qc.motion", json!({"safe": "tv"})).is_err());
}

#[test]
fn compact_drops_hints_and_caps_the_list() {
    let mut s = session();
    for i in 0..25 {
        text(&mut s, &format!("Gone{i}"), 48.0, [1.0; 3], [2000.0 + f64::from(i) * 300.0, 180.0]);
    }
    let f = qc(&mut s, json!({"compact": true}));
    assert_eq!(f.len(), crate::qc::COMPACT_MAX + 1, "{f:?}");
    assert!(f[0].ends_with("text is off-frame"), "{f:?}");
    assert!(f.last().unwrap().starts_with("... and "), "{f:?}");
}

fn key(s: &mut Session, id: u64, path: &str, t: f64, value: Value) {
    s.execute("prop.addKey", json!({"layer": id, "path": path, "time": t, "value": value})).unwrap();
}

/// Benchmark false alarms (efficiency re-measure 2026-11-19): a lower third that waits off-frame and slides in,
/// a word that holds at the top and flies down, and a crossfade between two texts are designs, not problems.
#[test]
fn entrances_and_crossfades_are_judged_at_rest() {
    let mut s = session();
    let role = text(&mut s, "Role", 40.0, [1.0; 3], [-200.0, 250.0]);
    key(&mut s, role, "transform/position", 0.3, json!([-200, 250]));
    key(&mut s, role, "transform/position", 0.8, json!([200, 250]));
    let word = text(&mut s, "Word", 40.0, [1.0; 3], [320.0, 10.0]);
    for (t, y) in [(0.0, 10.0), (0.2, 10.0), (0.6, 180.0)] {
        key(&mut s, word, "transform/position", t, json!([320, y]));
    }
    let before = text(&mut s, "Before", 40.0, [1.0; 3], [320.0, 120.0]);
    let after = text(&mut s, "After", 40.0, [1.0; 3], [320.0, 120.0]);
    for (id, a, b) in [(before, 100, 0), (after, 0, 100)] {
        key(&mut s, id, "transform/opacity", 0.8, json!(a));
        key(&mut s, id, "transform/opacity", 1.2, json!(b));
    }
    let f = qc(&mut s, json!({}));
    assert!(f.is_empty(), "{f:?}");
    // Asked about a frame inside the entrance: still judged at rest.
    assert!(qc(&mut s, json!({"times": [0.1]})).is_empty());
    // Where it settles is still judged: the same lower third resting off-frame is reported.
    key(&mut s, role, "transform/position", 0.8, json!([900, 250]));
    assert!(has(&qc(&mut s, json!({})), "Role", "off-frame"));
}

/// Default sampling: a backdrop still fading in under the text (and the first/last half second) is not a contrast
/// finding; the settled frames are what count (2026-11-30: mid-fade frames sent agents round a fix loop).
#[test]
fn contrast_is_judged_on_settled_frames_not_while_a_backdrop_fades_in() {
    let mut s = Session::new();
    s.execute("comp.new", json!({"name": "C", "width": 640, "height": 360, "duration": 4})).unwrap();
    s.execute("layer.newSolid", json!({"name": "Sky", "color": "#ffffff"})).unwrap();
    let shade = s.execute("layer.newSolid", json!({"name": "Shade", "color": "#000000"})).unwrap()["layer"].as_u64().unwrap();
    s.execute("prop.addKey", json!({"layer": shade, "path": "transform/opacity", "time": 0.0, "value": 0})).unwrap();
    s.execute("prop.addKey", json!({"layer": shade, "path": "transform/opacity", "time": 2.4, "value": 60})).unwrap();
    text(&mut s, "Title", 48.0, [1.0; 3], [320.0, 180.0]);
    let f = qc(&mut s, json!({}));
    assert!(!f.iter().any(|l| l.contains("low contrast")), "mid-fade frames are not findings: {f:?}");
    // the same frame asked for explicitly is still measured
    let f = qc(&mut s, json!({"times": [0.75]}));
    assert!(has(&f, "Title @0.75s", "low contrast"), "{f:?}");
}

#[test]
fn settled_low_contrast_is_still_found_by_default() {
    let mut s = session();
    text(&mut s, "Dim", 48.0, [0.1, 0.1, 0.3], [320.0, 180.0]);
    let cid = s.active_comp_id().unwrap();
    let f = crate::qc::motion_findings(&s, cid, None, &[], None, None, ("title", crate::qc::TITLE_SAFE));
    let c = f.iter().find(|f| f.kind == "contrast").unwrap_or_else(|| panic!("{f:?}"));
    assert!(c.time.seconds() >= crate::qc::SETTLE_EDGE && c.amount < 3.0 && !c.light_text, "{c:?}");
}

/// Structured findings carry what a one-line fix needs: how far in, which sides.
#[test]
fn safe_findings_say_how_far_to_move_in() {
    let mut s = session();
    text(&mut s, "Low", 48.0, [1.0; 3], [320.0, 340.0]);
    let cid = s.active_comp_id().unwrap();
    let f = crate::qc::motion_findings(&s, cid, None, &[], None, None, ("title", crate::qc::TITLE_SAFE));
    let safe = f.iter().find(|f| f.kind == "safe").unwrap_or_else(|| panic!("{f:?}"));
    assert_eq!(safe.sides, "bottom");
    // the box bottom is past 360 - 36 = 324: it must move in by that overshoot
    assert!(safe.amount > 0.0 && safe.amount < 60.0, "{safe:?}");
}
