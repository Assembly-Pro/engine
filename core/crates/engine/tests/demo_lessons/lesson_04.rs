//! Lesson 4, The prompt: untouched, solved (try-04.json), near misses (near-04.json, the placeholder).
use assembly_engine::Session;
use assembly_engine::demo::SCENE_SECONDS;
use assembly_engine::demo_check::Scene;
use assembly_project::ItemId;
use assembly_time::Tick;
use serde_json::json;

use super::{apply_try, check, demo, op, run, scene_item};

#[test]
fn lesson_4_card_takes_any_title_that_reads() {
    let mut s = demo();
    let untouched = check(&mut s, 4);
    eprintln!("lesson 4 untouched: {}", untouched["found"]);
    assert_eq!(untouched["solved"], false, "{untouched}");
    assert_eq!(untouched["title"], "The prompt");
    assert!(untouched["found"].as_str().unwrap().contains("No title on the card yet"), "{untouched}");

    let mut near = demo();
    assert!(apply_try(&mut near, 4, "near"));
    let v = check(&mut near, 4);
    eprintln!("lesson 4 near miss (card colour): {}", v["found"]);
    assert_eq!(v["solved"], false, "{v}");
    assert!(v["found"].as_str().unwrap().contains("contrast with the card"), "{v}");

    // The placeholder is not a title.
    let mut copied = demo();
    let item = scene_item(&copied, 4);
    let ghost = op("layer.newText", json!({"text": "YOUR TITLE", "position": [1400, 598], "size": 110, "fill": [0.96, 0.95, 0.93]}));
    run(&mut copied, "podcast.graphic.command", json!({"item": item, "timeTicks": 0, "commands": [ghost]}));
    let v = check(&mut copied, 4);
    eprintln!("lesson 4 near miss (placeholder): {}", v["found"]);
    assert_eq!(v["solved"], false, "{v}");
    assert!(v["found"].as_str().unwrap().contains("still says"), "{v}");

    let mut done = demo();
    assert!(apply_try(&mut done, 4, "try"));
    let v = check(&mut done, 4);
    eprintln!("lesson 4 solved: {}", v["found"]);
    assert_eq!(v["solved"], true, "{v}");

    stills(4, &mut s, &mut done);
}

/// Stills for review: LESSON_OUT=<dir> writes the scene playing (1 s), frozen with its hints (3 s)
/// and solved (8 s, hints hidden as a solved Check does).
fn stills(n: usize, untouched: &mut Session, done: &mut Session) {
    let Some(dir) = std::env::var_os("LESSON_OUT").map(std::path::PathBuf::from) else { return };
    std::fs::create_dir_all(&dir).unwrap();
    let item = scene_item(done, n);
    let scene = Scene::item(done, ItemId(item)).unwrap();
    let hide: Vec<_> = scene
        .comp()
        .unwrap()
        .layers
        .iter()
        .filter(|l| l.name.starts_with("Hint "))
        .map(|l| op("prop.set", json!({"layer": l.name, "path": "transform/opacity", "value": 0})))
        .collect();
    run(done, "podcast.graphic.command", json!({"item": item, "timeTicks": 0, "commands": hide}));
    let at = (n - 1) as f64 * SCENE_SECONDS;
    for (name, solved, t) in [("action", false, 1.0), ("freeze-hints", false, 3.0), ("solved", true, 8.0)] {
        let sess = if solved { &mut *done } else { &mut *untouched };
        sess.set_playhead(Tick::from_seconds_f64(at + t));
        let img = image::RgbaImage::from_raw(1920, 1080, sess.render_program(1.0).unwrap().to_rgba8()).unwrap();
        img.save(dir.join(format!("lesson-{n:02}-{name}.png"))).unwrap();
    }
}
