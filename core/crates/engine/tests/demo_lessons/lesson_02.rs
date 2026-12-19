//! Lesson 2, Review arm: untouched, solved (try-02.json) and a near miss (near-02.json).
use assembly_time::Tick;

use super::{apply_try, check, demo};

#[test]
fn lesson_2_forearm_has_to_hang_from_the_upper_arm() {
    let mut s = demo();
    let untouched = check(&mut s, 2);
    eprintln!("lesson 2 untouched: {}", untouched["found"]);
    assert_eq!(untouched["solved"], false, "{untouched}");
    assert_eq!(untouched["title"], "Review arm");
    assert!(untouched["found"].as_str().unwrap().contains("Forearm has no parent"), "{untouched}");

    let mut near = demo();
    assert!(apply_try(&mut near, 2, "near"));
    let v = check(&mut near, 2);
    eprintln!("lesson 2 near miss: {}", v["found"]);
    assert_eq!(v["solved"], false, "{v}");
    assert!(v["found"].as_str().unwrap().contains("hangs from Upper arm"), "{v}");

    let mut done = demo();
    assert!(apply_try(&mut done, 2, "try"));
    let v = check(&mut done, 2);
    eprintln!("lesson 2 solved: {}", v["found"]);
    assert_eq!(v["solved"], true, "{v}");

    // Stills for review: LESSON_OUT=<dir> writes the action, the freeze with its hints, and solved.
    if let Some(dir) = std::env::var_os("LESSON_OUT").map(std::path::PathBuf::from) {
        std::fs::create_dir_all(&dir).unwrap();
        let mut sessions = [s, near, done];
        for (name, i, t) in [("action", 0, 1.0), ("freeze", 0, 3.4), ("near", 1, 6.8), ("solved", 2, 6.8)] {
            let sess = &mut sessions[i];
            sess.set_playhead(Tick::from_seconds_f64(9.0 + t));
            let img = image::RgbaImage::from_raw(1920, 1080, sess.render_program(1.0).unwrap().to_rgba8()).unwrap();
            img.save(dir.join(format!("lesson-02-{name}-{t}s.png"))).unwrap();
        }
    }
}
