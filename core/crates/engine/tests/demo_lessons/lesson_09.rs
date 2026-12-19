//! Lesson 9, Three screens (pre-compose / nesting): untouched, solved (try-09.json) and a near miss (near-09.json).
use assembly_engine::demo::SCENE_SECONDS;
use assembly_time::Tick;

use serde_json::json;

use super::{apply_try, check, demo, op, run, scene_item};

#[test]
fn lesson_9_is_judged_on_the_shared_card() {
    let mut s = demo();
    let untouched = check(&mut s, 9);
    eprintln!("untouched: {}", untouched["found"]);
    assert_eq!(untouched["solved"], false, "{untouched}");
    assert!(untouched["found"].as_str().unwrap().contains("Badge is switched off inside Card"), "{untouched}");
    assert_eq!(untouched["title"], "Three screens");

    let mut near = demo();
    assert!(apply_try(&mut near, 9, "near"));
    let v = check(&mut near, 9);
    eprintln!("near miss: {}", v["found"]);
    assert_eq!(v["solved"], false, "{v}");
    assert!(v["found"].as_str().unwrap().contains("Badge is switched off inside Card"), "{v}");

    let mut done = demo();
    assert!(apply_try(&mut done, 9, "try"));
    let v = check(&mut done, 9);
    eprintln!("solved: {}", v["found"]);
    assert_eq!(v["solved"], true, "{v}");
    assert!(v["message"].as_str().unwrap().starts_with("Lesson 9 Three screens: solved."), "{v}");

    // Stills for review: LESSON_OUT=<dir> writes the action, the freeze with its hints, and the
    // untouched and solved scene at the payoff.
    if let Some(dir) = std::env::var_os("LESSON_OUT").map(std::path::PathBuf::from) {
        std::fs::create_dir_all(&dir).unwrap();
        // What Check does on solved (the foundation's demo.light): every "Hint ..." layer's eye goes off.
        let item = scene_item(&done, 9);
        let g = run(&mut done, "podcast.graphic.inspect", json!({"item": item}));
        let layers = g["composition"]["items"][g["comp"].to_string()]["kind"]["layers"].as_array().unwrap().clone();
        let hide: Vec<_> = layers
            .iter()
            .filter_map(|l| l["name"].as_str().filter(|n| n.starts_with("Hint ")))
            .map(|n| op("layer.setSwitch", json!({"layers": [n], "switch": "video", "value": false})))
            .collect();
        run(&mut done, "podcast.graphic.command", json!({"item": item, "timeTicks": 0, "commands": hide}));
        for (name, solved, t) in [("action", false, 1.0), ("freeze", false, 3.0), ("untouched", false, 7.0), ("solved", true, 7.0)] {
            let sess = if solved { &mut done } else { &mut s };
            sess.set_playhead(Tick::from_seconds_f64(8.0 * SCENE_SECONDS + t));
            let img = image::RgbaImage::from_raw(960, 540, sess.render_program(0.5).unwrap().to_rgba8()).unwrap();
            img.save(dir.join(format!("lesson-09-{name}-{t}s.png"))).unwrap();
        }
    }
}
