//! Lesson 1, Bounce: untouched, near miss (near-01.json), the shortcut (moving the words),
//! solved (try-01.json), and the words lighting as the ball lands.
use assembly_time::Tick;
use serde_json::json;

use super::{apply_try, check, demo, op, run, scene_item};

fn found(v: &serde_json::Value) -> String {
    v["found"].as_str().unwrap().to_string()
}

#[test]
fn lesson_1_is_judged_on_where_the_ball_lands() {
    let mut s = demo();
    let untouched = check(&mut s, 1);
    eprintln!("untouched: {}", untouched["found"]);
    assert_eq!(untouched["solved"], false, "{untouched}");
    assert!(found(&untouched).contains("ends at x 768, y 426 and lands on none of LAUGHS, ENERGY and STYLE"), "{untouched}");
    assert_eq!(untouched["title"], "Bounce");
    // The playhead picks the lesson; "all" checks all ten.
    s.set_playhead(Tick::from_seconds_f64(4.0));
    assert_eq!(run(&mut s, "demo.check", json!({}))["lesson"], 1);
    s.set_playhead(Tick::from_seconds_f64(85.0));
    assert_eq!(run(&mut s, "demo.check", json!({}))["lesson"], 10);
    let all = run(&mut s, "demo.check", json!({"lesson": "all"}));
    assert_eq!(all["solved"], 0);
    assert_eq!(all["lessons"].as_array().unwrap().len(), 10);
    assert!(s.execute("demo.check", json!({"lesson": 11})).is_err());
    assert!(!s.is_dirty(), "checking changes nothing");

    let mut near = demo();
    assert!(apply_try(&mut near, 1, "near"));
    let v = check(&mut near, 1);
    eprintln!("near miss: {}", v["found"]);
    assert_eq!(v["solved"], false, "{v}");
    assert!(found(&v).contains("lands on LAUGHS at 1.9 s and ENERGY at 2.7 s, then misses STYLE"), "{v}");

    // The shortcut: move the word under the ball instead of the ball onto the word.
    let mut moved = demo();
    let item = scene_item(&moved, 1);
    run(
        &mut moved,
        "podcast.graphic.command",
        json!({"item": item, "timeTicks": 0, "commands": [op("prop.set", json!({"layer": "Word LAUGHS", "path": "transform/position", "value": [768.0, 770.0]}))]}),
    );
    let v = check(&mut moved, 1);
    eprintln!("near miss (word moved): {}", v["found"]);
    assert!(found(&v).contains("Word LAUGHS moved"), "{v}");

    let mut done = demo();
    assert!(apply_try(&mut done, 1, "try"));
    let v = check(&mut done, 1);
    eprintln!("solved: {}", v["found"]);
    assert_eq!(v["solved"], true, "{v}");
    assert_eq!(found(&v), "The ball lands on LAUGHS at 1.9 s, ENERGY at 2.7 s and STYLE at 3.5 s, and rests on STYLE.");
    assert!(v["message"].as_str().unwrap().starts_with("Lesson 1 Bounce: solved."), "{v}");

    // The words light as the ball lands (expressions on the scene's own layers).
    let word = |s: &assembly_engine::Session, w: &str, t: f64| {
        let scene = assembly_engine::demo_check::Scene::item(s, assembly_project::ItemId(scene_item(s, 1))).unwrap();
        let ctx = scene.ctx(t).unwrap();
        let l = scene.layer(&format!("Word {w}")).unwrap();
        ctx.f(l, l.transform().unwrap(), "opacity", -1.0)
    };
    assert_eq!((word(&s, "TONE", 8.0), word(&s, "STYLE", 8.0)), (100.0, 26.0), "untouched: WORDS and TONE lit only");
    assert_eq!((word(&done, "LAUGHS", 1.0), word(&done, "STYLE", 8.0)), (26.0, 100.0), "solved: every word lights as it is reached");

    // Stills for review: LESSON_OUT=<dir> (solved = after Check lit it, so its hints are off).
    if let Some(dir) = std::env::var_os("LESSON_OUT").map(std::path::PathBuf::from) {
        std::fs::create_dir_all(&dir).unwrap();
        run(&mut done, "demo.light", json!({"lesson": 1, "on": true}));
        for (name, sess, t) in [("action", &mut s, 1.0), ("freeze-hint", &mut demo(), 2.6), ("solved", &mut done, 8.0)] {
            sess.set_playhead(Tick::from_seconds_f64(t));
            let img = image::RgbaImage::from_raw(1920, 1080, sess.render_program(1.0).unwrap().to_rgba8()).unwrap();
            img.save(dir.join(format!("lesson-01-{name}.png"))).unwrap();
        }
    }
}

/// Help > Check Lesson (`demo_check::check_and_light`): the verdict in the status line, and on
/// solved square 1 lit as the one undo step.
#[test]
fn check_lesson_from_the_menu_lights_the_square() {
    let mut s = demo();
    let undo = s.history.undo.len();
    let v = assembly_engine::demo_check::check_and_light(&mut s, json!({"lesson": 1})).unwrap();
    assert!(v["message"].as_str().unwrap().starts_with("Not yet. The ball ends at x 768"), "{v}");
    assert_eq!(s.history.undo.len(), undo, "unsolved and already dim: nothing changes");
    assert!(apply_try(&mut s, 1, "try"));
    let undo = s.history.undo.len();
    let v = assembly_engine::demo_check::check_and_light(&mut s, json!({"lesson": 1})).unwrap();
    assert_eq!(v["message"], "Solved. Square 1 is lit in the finale.");
    assert_eq!(s.history.undo.len(), undo + 1);
    assert_eq!(s.history.undo.last().unwrap().0, "Light Square 1");
    let v = assembly_engine::demo_check::check_and_light(&mut s, json!({"lesson": 10})).unwrap();
    assert!(v["message"].as_str().unwrap().starts_with("Not yet. There is a 1.0 s gap before the end card. The end card still says"), "{v}");
}
