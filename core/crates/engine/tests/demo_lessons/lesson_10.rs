//! Lesson 10, Assembled (the finale): the name check (try-10.json, near-10.json), the progress
//! squares, and the tiles: lesson N's own scene nested again, live, ghosted until solved.
use assembly_engine::Session;
use assembly_time::Tick;
use serde_json::{Value, json};

use super::{apply_try, check, demo, run};

/// The video clip named `name` in the open sequence: (clip id, item id).
fn clip(s: &Session, name: &str) -> (u64, u64) {
    let q = s.active_sequence().unwrap();
    let c = q.video_tracks.iter().flat_map(|t| &t.items).find(|c| c.name == name).unwrap_or_else(|| panic!("no clip {name}"));
    (c.id.0, c.item.0)
}

/// Resolves try-10.json's references: "@Clip" (clip id, or item id under "item").
fn resolve(s: &Session, v: &Value, key: &str) -> Value {
    match v {
        Value::String(r) if r.starts_with('@') => {
            let (c, i) = clip(s, &r[1..]);
            json!(if key == "item" { i } else { c })
        }
        Value::Array(a) => Value::Array(a.iter().map(|x| resolve(s, x, key)).collect()),
        Value::Object(o) if key != "commands" => Value::Object(o.iter().map(|(k, x)| (k.clone(), resolve(s, x, k))).collect()),
        _ => v.clone(),
    }
}

/// Apply `tests/demo_try/<kind>-10.json`. False when it does not exist.
pub fn apply(s: &mut Session, kind: &str) -> bool {
    let path = format!("{}/tests/demo_try/{kind}-10.json", env!("CARGO_MANIFEST_DIR"));
    let Ok(text) = std::fs::read_to_string(&path) else { return false };
    let t: Value = serde_json::from_str(&text).unwrap();
    for c in t["commands"].as_array().unwrap() {
        let p = resolve(s, &c["params"], "");
        run(s, c["id"].as_str().unwrap(), p);
    }
    true
}

fn found(v: &Value) -> &str {
    v["found"].as_str().unwrap()
}

/// Square N's opacity in the Assembled shot.
fn squares(s: &Session) -> Vec<f64> {
    let (_, item) = clip(s, "Assembled");
    let scene = assembly_engine::demo_check::Scene::item(s, assembly_project::ItemId(item)).unwrap();
    let ctx = scene.ctx(1.0).unwrap();
    (1..=9)
        .map(|n| {
            let l = scene.layer(&format!("Light {n}")).unwrap();
            ctx.f(l, l.transform().unwrap(), "opacity", -1.0)
        })
        .collect()
}

/// Tile N's clip opacity in the nested "Assembled tiles" sequence.
fn tile_opacity(s: &Session, n: usize) -> f64 {
    let q = s.project.items.values().find(|i| i.name == assembly_engine::demo::TILES).unwrap();
    let assembly_project::ItemKind::Sequence(q) = &q.kind else { panic!("not a sequence") };
    let c = q.video_tracks.iter().flat_map(|t| &t.items).find(|c| c.name == format!("Tile {n}")).unwrap();
    c.effects.iter().find(|e| e.effect == "opacity").unwrap().f64_at("opacity", c.source_in)
}

/// Whether lesson 1's `Hint ...` layers are on (all of them; there is at least one).
fn hints_on(s: &Session) -> bool {
    let (_, item) = clip(s, "1 Bounce");
    let scene = assembly_engine::demo_check::Scene::item(s, assembly_project::ItemId(item)).unwrap();
    let hints: Vec<bool> = scene.comp().unwrap().layers.iter().filter(|l| l.name.starts_with("Hint ")).map(|l| l.switches.video).collect();
    assert!(hints.len() >= 5, "{hints:?}");
    assert!(hints.iter().all(|v| *v == hints[0]), "{hints:?}");
    hints[0]
}

fn render(s: &mut Session, t: f64, scale: f32) -> Vec<u8> {
    s.set_playhead(Tick::from_seconds_f64(t));
    s.render_program(scale).unwrap().to_rgba8()
}

/// Mean RGB of the 1:4 frame's pixels inside tile 1 (slot centre 740, 315; 336 x 189).
fn tile_1(px: &[u8]) -> [f64; 3] {
    let (w, x0, x1, y0, y1) = (480usize, (740 - 160) / 4, (740 + 160) / 4, (315 - 90) / 4, (315 + 90) / 4);
    let mut m = [0.0; 3];
    let mut n = 0.0;
    for y in y0..y1 {
        for x in x0..x1 {
            let p = &px[(y * w + x) * 4..];
            for k in 0..3 {
                m[k] += f64::from(p[k]);
            }
            n += 1.0;
        }
    }
    m.map(|v| v / n)
}

#[test]
fn lesson_10_is_judged_on_the_gap_and_the_credit() {
    let mut s = demo();
    let untouched = check(&mut s, 10);
    eprintln!("untouched: {}", untouched["found"]);
    assert_eq!(untouched["solved"], false, "{untouched}");
    assert_eq!(untouched["title"], "Assembled");
    assert_eq!(found(&untouched), "There is a 1.0 s gap before the end card. The end card still says \"YOUR NAME\". Squares lit: 0 of 9.");
    // The gap is real: black on V1, the hint on V3 over it, and nothing else there.
    let q = s.active_sequence().unwrap();
    let (squeeze, end) = (clip(&s, "Squeeze").0, clip(&s, "End card").0);
    let v1 = &q.video_tracks[0];
    let at = |id: u64| v1.items.iter().find(|c| c.id.0 == id).map(|c| (c.start.seconds(), (c.start + c.duration).seconds())).unwrap();
    assert!((at(squeeze).1 - 87.0).abs() < 0.01 && (at(end).0 - 88.0).abs() < 0.01, "{:?} {:?}", at(squeeze), at(end));
    let hint = q.video_tracks[2].items.iter().find(|c| c.name == "Hint gap").expect("the gap hint on V3");
    assert!((hint.start.seconds() - 87.0).abs() < 0.01 && (hint.duration.seconds() - 1.0).abs() < 0.01);
    assert!(!q.video_tracks[2].sync_lock, "V3 never blocks closing the gap");

    let mut near = demo();
    assert!(apply(&mut near, "near"));
    let v = check(&mut near, 10);
    eprintln!("near miss (signed, gap left): {}", v["found"]);
    assert_eq!(v["solved"], false, "{v}");
    assert_eq!(found(&v), "There is a 1.0 s gap before the end card. The end card is signed \"ADA LANE\". Squares lit: 0 of 9.");

    let mut done = demo();
    assert!(apply(&mut done, "try"));
    for n in [1, 2, 3, 4, 5, 7, 9] {
        run(&mut done, "demo.light", json!({"lesson": n, "on": true}));
    }
    let v = check(&mut done, 10);
    eprintln!("solved: {}", v["found"]);
    assert_eq!(v["solved"], true, "{v}");
    assert_eq!(found(&v), "The cut into the end card is closed. The end card is signed \"ADA LANE\". Squares lit: 7 of 9 (lessons 6 and 8 left).");
    assert!(v["message"].as_str().unwrap().starts_with("Lesson 10 Assembled: solved."), "{v}");
    let q = done.active_sequence().unwrap();
    let end = q.video_tracks.iter().flat_map(|t| &t.items).map(|c| c.start + c.duration).max().unwrap();
    assert!((end.seconds() - 90.0).abs() < 0.05, "the reel is 90 s again, got {}", end.seconds());
    // Check Lesson on the solved finale turns the gap hint off.
    let r = assembly_engine::demo_check::check_and_light(&mut done, json!({"lesson": 10})).unwrap();
    assert_eq!(r["message"], "Solved.");
    let hint = done.active_sequence().unwrap().video_tracks.iter().flat_map(|t| &t.items).find(|c| c.name == "Hint gap").unwrap();
    assert!(!hint.enabled, "the gap hint is off once lesson 10 is solved");
}

/// The spike (pitch section 5, risk 1): tile 1 is lesson 1's own scene item in a nested sequence,
/// so an edit to lesson 1 shows in the finale with no copy step; and `demo.light` moves square 1,
/// tile 1 and lesson 1's hints together as one undo step.
#[test]
fn tiles_play_the_lesson_scenes_live_and_light_with_their_square() {
    let mut s = demo();
    let tiles = s.project.items.values().find(|i| i.name == assembly_engine::demo::TILES).expect("the tiles sequence");
    let tiles_id = tiles.id;
    let assembly_project::ItemKind::Sequence(nest) = &tiles.kind else { panic!("not a sequence") };
    for n in 1..=9 {
        let (_, lesson_item) = clip(&s, &assembly_engine::demo_check::lessons().unwrap()[n - 1].marker());
        let tile = nest.video_tracks.iter().flat_map(|t| &t.items).find(|c| c.name == format!("Tile {n}")).unwrap();
        assert_eq!(tile.item.0, lesson_item, "tile {n} is lesson {n}'s own scene item, not a copy");
    }
    let q = s.active_sequence().unwrap();
    assert!(q.video_tracks[1].items.iter().any(|c| c.item == tiles_id && (c.start.seconds() - 81.0).abs() < 0.01), "the tiles sit on V2 over Assembled");
    assert_eq!(squares(&s), vec![20.0; 9]);
    assert_eq!(tile_opacity(&s, 1), 35.0, "unsolved: a ghost");
    assert!(hints_on(&s));

    // Editing lesson 1 changes tile 1 in the finale (no light, no copy).
    let before = tile_1(&render(&mut s, 84.0, 0.25));
    let mut edited = demo();
    assert!(apply_try(&mut edited, 1, "try"));
    let after = tile_1(&render(&mut edited, 84.0, 0.25));
    assert!(before != after, "the edit shows in tile 1: {before:?} -> {after:?}");

    // Check lights square 1, turns the tile solid and lesson 1's hints off: one undo step.
    let undo = edited.history.undo.len();
    let r = run(&mut edited, "demo.light", json!({"lesson": 1, "on": true}));
    assert_eq!(r["message"], "Lit square 1 in the finale.");
    assert_eq!(r["clips"], 3, "Assembled, Squeeze and End card");
    assert_eq!(edited.history.undo.len(), undo + 1, "one undo step");
    assert_eq!(edited.history.undo.last().unwrap().0, "Light Square 1");
    assert_eq!(squares(&edited)[0], 100.0);
    assert_eq!(tile_opacity(&edited, 1), 100.0);
    assert!(!hints_on(&edited), "solved: hints off");
    let lit = tile_1(&render(&mut edited, 84.0, 0.25));
    assert!(lit.iter().sum::<f64>() > after.iter().sum::<f64>(), "the solid tile is brighter than the ghost: {after:?} -> {lit:?}");
    // Lighting again changes nothing; undo restores all three.
    run(&mut edited, "demo.light", json!({"lesson": 1, "on": true}));
    assert_eq!(edited.history.undo.len(), undo + 1);
    run(&mut edited, "edit.undo", json!({}));
    assert_eq!((squares(&edited)[0], tile_opacity(&edited, 1), hints_on(&edited)), (20.0, 35.0, true));
}

#[test]
fn nine_squares_close_the_mark() {
    let mut s = demo();
    let end = |s: &mut Session| {
        let (_, item) = clip(s, "End card");
        let scene = assembly_engine::demo_check::Scene::item(s, assembly_project::ItemId(item)).unwrap();
        let ctx = scene.ctx(2.0).unwrap();
        let o = |name: &str| {
            let l = scene.layer(name).unwrap();
            ctx.f(l, l.transform().unwrap(), "opacity", -1.0)
        };
        (o("Mark"), o("Mark outline"))
    };
    assert_eq!(end(&mut s), (0.0, 70.0), "dashed outline until all nine are lit");
    for n in 1..=8 {
        run(&mut s, "demo.light", json!({"lesson": n, "on": true}));
    }
    assert_eq!(end(&mut s), (0.0, 70.0), "eight of nine: still the outline");
    run(&mut s, "demo.light", json!({"lesson": 9, "on": true}));
    assert_eq!(end(&mut s), (100.0, 0.0), "nine of nine: the solid square");
    assert!(found(&check(&mut s, 10)).contains("Squares lit: 9 of 9."));

    // Stills for review, LESSON_OUT=<dir>: the finale at 0 of 9, 5 of 9 (lessons 1, 4, 6, 8, 9) and
    // 9 of 9 (every try file, lesson 10's too), each lesson checked the way Help > Check Lesson does;
    // and every lesson's freeze with its hints (3 s in) and solved with its hints off (8 s in).
    if let Some(dir) = std::env::var_os("LESSON_OUT").map(std::path::PathBuf::from) {
        std::fs::create_dir_all(&dir).unwrap();
        let save = |s: &mut Session, t: f64, name: String| {
            s.set_playhead(Tick::from_seconds_f64(t));
            let img = image::RgbaImage::from_raw(1920, 1080, s.render_program(1.0).unwrap().to_rgba8()).unwrap();
            img.save(dir.join(name)).unwrap();
        };
        let solve = |lessons: &[usize], finale: bool| {
            let mut s = demo();
            for &n in lessons {
                assert!(apply_try(&mut s, n, "try"));
                let v = assembly_engine::demo_check::check_and_light(&mut s, json!({"lesson": n})).unwrap();
                assert_eq!(v["solved"], true, "lesson {n}: {v}");
            }
            if finale {
                assert!(apply(&mut s, "try"));
                assert_eq!(assembly_engine::demo_check::check_and_light(&mut s, json!({"lesson": 10})).unwrap()["solved"], true);
            }
            s
        };
        for (name, lessons, finale) in [("0of9", vec![], false), ("5of9", vec![1, 4, 6, 8, 9], false), ("9of9", (1..=9).collect(), true)] {
            let mut sess = solve(&lessons, finale);
            let end = clip(&sess, "End card").0;
            let end = sess.active_sequence().unwrap().video_tracks[0].items.iter().find(|c| c.id.0 == end).unwrap().start.seconds();
            for (shot, t) in [("assembled", 84.5), ("squeeze", 86.2), ("squeeze-end", 86.95), ("gap", 87.5), ("endcard", end + 2.0)] {
                save(&mut sess, t, format!("finale-{name}-{shot}.png"));
            }
        }
        for n in 1..=9 {
            let at = (n - 1) as f64 * 9.0;
            save(&mut demo(), at + 3.0, format!("lesson-{n:02}-freeze-hints.png"));
            save(&mut solve(&[n], false), at + 8.0, format!("lesson-{n:02}-solved-hints-off.png"));
        }
    }
}
