//! Lesson 3, Workflow line: untouched, solved (try-03.json) and a near miss (near-03.json).
use assembly_time::Tick;

use super::{apply_try, check, demo};

#[test]
fn lesson_3_line_has_to_draw_on_and_edit_box_exist() {
    let mut s = demo();
    let untouched = check(&mut s, 3);
    eprintln!("lesson 3 untouched: {}", untouched["found"]);
    assert_eq!(untouched["solved"], false, "{untouched}");
    assert_eq!(untouched["title"], "Workflow line");
    assert!(untouched["found"].as_str().unwrap().contains("50 % at 8 s"), "{untouched}");

    let mut near = demo();
    assert!(apply_try(&mut near, 3, "near"));
    let v = check(&mut near, 3);
    eprintln!("lesson 3 near miss: {}", v["found"]);
    assert_eq!(v["solved"], false, "{v}");
    assert!(v["found"].as_str().unwrap().contains("Nothing fills the EDIT slot"), "{v}");

    let mut done = demo();
    assert!(apply_try(&mut done, 3, "try"));
    let v = check(&mut done, 3);
    eprintln!("lesson 3 solved: {}", v["found"]);
    assert_eq!(v["solved"], true, "{v}");

    // Stills for review: LESSON_OUT=<dir> writes the action, the freeze with its hints, and solved.
    if let Some(dir) = std::env::var_os("LESSON_OUT").map(std::path::PathBuf::from) {
        std::fs::create_dir_all(&dir).unwrap();
        let mut sessions = [s, near, done];
        for (name, i, t) in [("action", 0, 1.2), ("freeze", 0, 3.4), ("near", 1, 7.0), ("solved", 2, 7.0)] {
            let sess = &mut sessions[i];
            sess.set_playhead(Tick::from_seconds_f64(18.0 + t));
            let img = image::RgbaImage::from_raw(1920, 1080, sess.render_program(1.0).unwrap().to_rgba8()).unwrap();
            img.save(dir.join(format!("lesson-03-{name}-{t}s.png"))).unwrap();
        }
    }
}
