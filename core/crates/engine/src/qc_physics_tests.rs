use serde_json::json;

use super::{PAGE_LAYOUT, colour_gap};

#[test]
fn every_line_is_labelled_and_nothing_unmeasured_is_called_fine() {
    let mut s = crate::Session::default();
    s.open_test_fixture().unwrap();
    let r = s.execute("qc.physics", json!({})).unwrap();
    let lines: Vec<&str> = r["lines"].as_array().unwrap().iter().filter_map(|x| x.as_str()).collect();
    assert!(!lines.is_empty(), "{r}");
    for l in &lines {
        assert!(l.contains("measured") || l.contains("estimated") || l.contains("not checked") || l.contains("none in this"), "unlabelled: {l}");
    }
    // the fixture has no transcript: joins are not checked, and the verdict says so
    assert!(lines.iter().any(|l| l.starts_with("joins: not checked")), "{r}");
    let v = r["verdict"].as_str().unwrap();
    assert!(!v.contains("nothing to fix"), "{v}");
    if r["findings"].as_array().unwrap().is_empty() {
        assert!(v.contains("not checked"), "{v}");
    }
}

#[test]
fn check_fix_never_touches_a_clip_placed_by_a_layout_page() {
    let mut s = crate::Session::default();
    s.open_test_fixture().unwrap();
    let seq = s.state.active_sequence.unwrap();
    // a camera clip a layout page placed: half size, off centre (a split screen panel), with its page id
    let clip = s.active_sequence().unwrap().video_tracks[0].items[0].id;
    s.execute("effects.setParam", json!({"clip": clip.0, "effect": "motion", "param": "scale", "value": 50})).unwrap();
    s.execute("effects.setParam", json!({"clip": clip.0, "effect": "motion", "param": "position", "value": [480, 270]})).unwrap();
    let marks = json!({clip.0.to_string(): {"page": "split", "kind": "cut"}}).to_string();
    s.execute("metadata.set", json!({"item": seq.0, "field": PAGE_LAYOUT, "value": marks})).unwrap();
    let before = s.active_sequence().unwrap().clone();
    let r = s.execute("qc.physics", json!({"fix": true})).unwrap();
    let after = s.active_sequence().unwrap().clone();
    assert_eq!(before.video_tracks, after.video_tracks, "the layout stays exactly as the page made it: {r}");
    // and it is not a finding (bars / panels in a page layout are intentional)
    let f = r["findings"].to_string();
    assert!(!f.contains("bars") && !f.contains("letterbox") && !f.contains("fill"), "{f}");
}

#[test]
fn highlight_colour_gap() {
    let (de, _) = colour_gap([255, 255, 255, 255], [255, 212, 0, 255]);
    assert!(de > 25.0, "white vs yellow is visible: {de}");
    let (de, ratio) = colour_gap([255, 255, 255, 255], [250, 250, 250, 255]);
    assert!(de < 25.0 && ratio < 1.5, "white vs near-white is not: {de} {ratio}");
}

/// Hunt 12-17: a remove that left a 3-frame clip: `check` said clean while qc.sequence named the flash.
#[test]
fn a_clip_of_a_few_frames_is_a_flash_finding() {
    let mut s = crate::Session::default();
    s.open_test_fixture().unwrap();
    let r = s.execute("qc.physics", json!({})).unwrap();
    assert!(!r["findings"].to_string().contains("\"flash\""), "{r}");
    let c = s.active_sequence().unwrap().video_tracks[0].items[0].clone();
    let fd = s.active_sequence().unwrap().settings.frame_rate.frame_duration();
    let frames = c.duration.0 / fd.0;
    s.execute("timeline.trim", json!({"clip": c.id.0, "edge": "out", "mode": "regular", "deltaFrames": -(frames - 3)})).unwrap();
    let r = s.execute("qc.physics", json!({})).unwrap();
    assert!(r["findings"].as_array().unwrap().iter().any(|f| f["check"] == "flash" && f["what"].as_str().unwrap().contains("only 3 frames")), "{r}");
}
