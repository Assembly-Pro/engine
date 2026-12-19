//! Lesson 6, Vertical clip: untouched, solved (try-06.json) and a near miss (near-06.json).
use assembly_engine::Session;
use assembly_engine::demo::SCENE_SECONDS;
use assembly_engine::demo_check::Scene;
use assembly_project::ItemId;
use assembly_time::Tick;
use serde_json::json;

use super::{apply_try, check, demo, op, run, scene_item};

#[test]
fn lesson_6_is_judged_on_the_vertical_crop() {
    let mut s = demo();
    let untouched = check(&mut s, 6);
    eprintln!("untouched: {}", untouched["found"]);
    assert_eq!(untouched["solved"], false, "{untouched}");
    assert!(untouched["found"].as_str().unwrap().contains("Mask 1 is 1180 x 690 px (w/h 1.71), centred at x 1010, y 535"), "{untouched}");
    assert_eq!(untouched["title"], "Vertical clip");

    let mut near = demo();
    assert!(apply_try(&mut near, 6, "near"));
    let v = check(&mut near, 6);
    eprintln!("near miss: {}", v["found"]);
    assert_eq!(v["solved"], false, "{v}");
    assert!(v["found"].as_str().unwrap().contains("Mask 2 is 640 x 400 px (w/h 1.60)"), "{v}");

    let mut done = demo();
    assert!(apply_try(&mut done, 6, "try"));
    let v = check(&mut done, 6);
    eprintln!("solved: {}", v["found"]);
    assert_eq!(v["solved"], true, "{v}");
    assert!(v["message"].as_str().unwrap().starts_with("Lesson 6 Vertical clip: solved."), "{v}");

    stills(&mut s, &mut done, 6, 5.0 * SCENE_SECONDS, &[1.2, 3.0, 7.0]);
}

/// Stills for review: LESSON_OUT=<dir> writes the untouched scene and the solved one (its hint
/// layers switched off, as when the lesson is lit) at each time, full size.
fn stills(untouched: &mut Session, solved: &mut Session, n: usize, at: f64, times: &[f64]) {
    let Some(dir) = std::env::var_os("LESSON_OUT").map(std::path::PathBuf::from) else { return };
    std::fs::create_dir_all(&dir).unwrap();
    let item = scene_item(solved, n);
    let scene = Scene::item(solved, ItemId(item)).unwrap();
    let hints: Vec<String> = scene.comp().unwrap().layers.iter().map(|l| l.name.clone()).filter(|n| n.starts_with("Hint ")).collect();
    let hide = op("layer.setSwitch", json!({"layers": hints, "switch": "video", "value": false}));
    run(solved, "podcast.graphic.command", json!({"item": item, "timeTicks": 0, "commands": [hide]}));
    for (name, sess) in [("untouched", untouched), ("solved", solved)] {
        for t in times {
            sess.set_playhead(Tick::from_seconds_f64(at + t));
            let img = image::RgbaImage::from_raw(1920, 1080, sess.render_program(1.0).unwrap().to_rgba8()).unwrap();
            img.save(dir.join(format!("lesson-{n:02}-{name}-{t}s.png"))).unwrap();
        }
    }
}
