//! Lesson 5, Captions: untouched, solved (try-05.json), near misses (near-05.json, all lit at once).
use assembly_engine::Session;
use assembly_engine::demo::SCENE_SECONDS;
use assembly_engine::demo_check::Scene;
use assembly_project::ItemId;
use assembly_time::Tick;
use serde_json::json;

use super::{apply_try, check, demo, op, run, scene_item};

#[test]
fn lesson_5_caption_lights_to_the_end_word_by_word() {
    let mut s = demo();
    let untouched = check(&mut s, 5);
    eprintln!("lesson 5 untouched: {}", untouched["found"]);
    assert_eq!(untouched["solved"], false, "{untouched}");
    assert_eq!(untouched["title"], "Captions");
    assert!(untouched["found"].as_str().unwrap().contains("40 % at 8.0 s"), "{untouched}");

    let mut near = demo();
    assert!(apply_try(&mut near, 5, "near"));
    let v = check(&mut near, 5);
    eprintln!("lesson 5 near miss (stops at 80 %): {}", v["found"]);
    assert_eq!(v["solved"], false, "{v}");
    assert!(v["found"].as_str().unwrap().contains("80 % at 8.0 s"), "{v}");

    // The shortcut: the whole line lit from the start is not karaoke.
    let mut lit = demo();
    let item = scene_item(&lit, 5);
    let all = op("prop.setExpression", json!({"layer": "Caption", "path": "text/animators/animator/selectors/rangeSelector/end", "expression": "100"}));
    run(&mut lit, "podcast.graphic.command", json!({"item": item, "timeTicks": 0, "commands": [all]}));
    let v = check(&mut lit, 5);
    eprintln!("lesson 5 near miss (all lit at once): {}", v["found"]);
    assert_eq!(v["solved"], false, "{v}");
    assert!(v["found"].as_str().unwrap().contains("100 % of the caption at 1.0 s"), "{v}");

    let mut done = demo();
    assert!(apply_try(&mut done, 5, "try"));
    let v = check(&mut done, 5);
    eprintln!("lesson 5 solved: {}", v["found"]);
    assert_eq!(v["solved"], true, "{v}");

    stills(5, &mut s, &mut done);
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
