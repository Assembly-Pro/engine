//! The built-in demo (`file.openDemoProject`, built by `assembly_engine::demo`): one 91 s
//! showreel sequence of ten lessons (apps/editor/docs/motion-lessons-v2-pitch-20261103.md).
//!
//! Checks it builds, every scene renders at several times, it is clean (not dirty) and
//! deterministic, it survives save + open (every composition comes back), and that the command
//! refuses to replace a project with unsaved changes. With `DEMO_OUT=<dir>` it also writes
//! `assembly-pro-demo.assembly`, `assembly-pro-demo-completed.assembly` (every lesson solved with
//! engine commands) and
//! `assembly-pro-demo-contact-sheet.png` (three frames per scene).
use assembly_engine::Session;
use assembly_engine::demo::SCENE_SECONDS;
use assembly_engine::demo_check::lessons;
use assembly_time::Tick;
use serde_json::{Value, json};

fn run(s: &mut Session, id: &str, p: Value) -> Value {
    s.execute(id, p.clone()).unwrap_or_else(|e| panic!("{id} {p}: {e}"))
}

fn op(id: &str, params: Value) -> Value {
    json!({"id": id, "params": params})
}

fn seq_name(s: &Session) -> String {
    s.project.item(s.state.active_sequence.unwrap()).unwrap().name.clone()
}

fn demo() -> Session {
    let mut s = Session::default();
    run(&mut s, "file.openDemoProject", json!({}));
    s
}

/// Video clips as (clip, item, start seconds, track index, name).
fn clips(s: &Session) -> Vec<(u64, u64, f64, usize, String)> {
    let q = s.active_sequence().unwrap();
    q.video_tracks.iter().enumerate().flat_map(|(i, t)| t.items.iter().map(move |c| (c.id.0, c.item.0, c.start.seconds(), i, c.name.clone()))).collect()
}

/// The scene's main native graphic (V1 clip at the scene start).
fn scene_item(s: &Session, n: usize) -> u64 {
    let at = (n - 1) as f64 * SCENE_SECONDS;
    clips(s).into_iter().find(|c| c.3 == 0 && (c.2 - at).abs() < 0.01).unwrap().1
}

fn render(s: &mut Session, t: f64, scale: f32) -> Vec<u8> {
    s.set_playhead(Tick::from_seconds_f64(t));
    s.render_program(scale).unwrap().to_rgba8()
}

/// Fraction of pixels that differ from the first pixel (something rendered, not a flat card).
fn varied(px: &[u8]) -> f64 {
    let first = &px[..4];
    px.chunks(4).filter(|p| p.iter().zip(first).any(|(a, b)| a.abs_diff(*b) > 12)).count() as f64 / (px.len() / 4) as f64
}

/// Apply `tests/demo_try/<kind>-NN.json` (scene-NN.json's format) to scene `n`: `try` solves the
/// lesson, `near` almost does. Returns false when the file does not exist.
fn apply_try(s: &mut Session, n: usize, kind: &str) -> bool {
    let path = format!("{}/tests/demo_try/{kind}-{n:02}.json", env!("CARGO_MANIFEST_DIR"));
    let Ok(text) = std::fs::read_to_string(&path) else { return false };
    let t: Value = serde_json::from_str(&text).unwrap();
    let item = scene_item(s, n);
    let c = &t["commands"];
    let batches: Vec<Value> = if c[0].is_array() { c.as_array().unwrap().clone() } else { vec![c.clone()] };
    // Optional "compPaths": one per batch, for edits inside pre-comps (layer ids are local to
    // the scene's composition, so they match the scene agent's standalone build).
    for (i, b) in batches.into_iter().enumerate() {
        let mut p = json!({"item": item, "timeTicks": 0, "commands": b});
        if let Some(path) = t["compPaths"].get(i).filter(|p| p.as_array().is_some_and(|a| !a.is_empty())) {
            p["compPath"] = path.clone();
        }
        run(s, "podcast.graphic.command", p);
    }
    true
}

/// Every lesson solved with engine commands (what the user does by hand).
fn complete(s: &mut Session) {
    // 1-9: try-NN.json.
    for n in 1..=9 {
        apply_try(s, n, "try");
    }
    // 10: tests/demo_try/try-10.json (session commands).
    assert!(lesson_10::apply(s, "try"));
    // What Check does on each solved lesson.
    for n in 1..=9 {
        if run(s, "demo.check", json!({"lesson": n}))["solved"] == true {
            run(s, "demo.light", json!({"lesson": n, "on": true}));
        }
    }
}

#[test]
fn demo_builds_renders_round_trips_and_is_deterministic() {
    let started = std::time::Instant::now();
    let mut s = demo();
    let built_in = started.elapsed();
    assert!(!s.is_dirty(), "a fresh demo has nothing to save");
    assert!(s.history.undo.is_empty(), "building the demo leaves no undo steps");
    assert_eq!(seq_name(&s), assembly_engine::demo::PROJECT_NAME);
    let q = s.active_sequence().unwrap();
    let names: Vec<_> = q.markers.iter().map(|m| m.name.clone()).collect();
    assert_eq!(names, lessons().unwrap().iter().map(|l| l.marker()).collect::<Vec<_>>());
    assert_eq!(q.markers[0].comment, "Finish the bounce: land the ball on LAUGHS, ENERGY and STYLE, and let it rest on STYLE.");
    let sequences = s.project.items.values().filter(|i| matches!(i.kind, assembly_project::ItemKind::Sequence(_))).count();
    assert_eq!(sequences, 2, "the reel and the finale's tiles");
    assert!(q.audio_tracks.iter().all(|t| t.items.is_empty()), "no music or demo sound");
    // No trace of the demo footage: no Demo generator media, nothing named after its files.
    let old_names = ["Ocean", "City", "Aurora", "Dunes", "Forest", "Plasma", "Showreel_Beat"];
    for item in s.project.items.values() {
        if let assembly_project::ItemKind::Media(m) = &item.kind {
            assert!(!matches!(m.media, assembly_project::MediaRef::Generator(assembly_media::Generator::Demo(_))), "demo footage {}", item.name);
        }
        assert!(!old_names.iter().any(|n| item.name.contains(n)), "item named after demo footage: {}", item.name);
    }
    for c in q.video_tracks.iter().chain(&q.audio_tracks).flat_map(|t| &t.items) {
        assert!(!old_names.iter().any(|n| c.name.contains(n)), "clip named after demo footage: {}", c.name);
    }
    // Lesson 10's V1: Assembled, Squeeze, End card, each its own composition; the tiles on V2.
    let at = 9.0 * SCENE_SECONDS;
    let shots: Vec<_> = q.video_tracks[0].items.iter().filter(|c| c.start.seconds() >= at - 0.01).collect();
    assert_eq!(shots.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), assembly_engine::demo_check::FINALE_SHOTS);
    for c in &shots {
        assert!(s.project.podcast_graphics.contains_key(&c.item), "{} is a motion graphic", c.name);
        assert!(q.video_tracks[0].items.iter().filter(|o| o.item == c.item).count() == 1, "{} has its own composition", c.name);
    }
    assert_eq!(q.video_tracks[1].items.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), [assembly_engine::demo::TILES]);
    let end = q.video_tracks.iter().flat_map(|t| &t.items).map(|c| c.start + c.duration).max().unwrap();
    assert!((end.seconds() - 10.0 * SCENE_SECONDS - assembly_engine::demo::FINALE_GAP).abs() < 0.05, "91 s reel (lesson 10's gap), got {}", end.seconds());

    // Every scene renders, with something on screen, at its start, middle and end.
    let (scale, w, h) = (1.0 / 8.0, 240u32, 135u32);
    let mut frames = vec![];
    for n in 0..10 {
        for dt in [1.0, 4.5, 8.0] {
            let t = n as f64 * SCENE_SECONDS + dt;
            let px = render(&mut s, t, scale);
            assert_eq!(px.len(), (w * h * 4) as usize);
            frames.push((n, t, varied(&px), px));
        }
    }

    // Deterministic: a second build saves the same bytes.
    let dir = std::env::var_os("DEMO_OUT").map(std::path::PathBuf::from);
    let out = dir.clone().unwrap_or_else(|| std::env::temp_dir().join(format!("demo-showcase-{}", std::process::id())));
    std::fs::create_dir_all(&out).unwrap();
    let a = out.join("assembly-pro-demo.assembly");
    run(&mut s, "file.saveAs", json!({"path": a}));
    let mut again = demo();
    // Same file name (Save As names the project after the file), another folder.
    std::fs::create_dir_all(out.join("again")).unwrap();
    let b = out.join("again").join("assembly-pro-demo.assembly");
    run(&mut again, "file.saveAs", json!({"path": b}));
    assert!(std::fs::read(&a).unwrap() == std::fs::read(&b).unwrap(), "two builds give identical files");
    let _ = std::fs::remove_dir_all(out.join("again"));

    // Save + open: every graphic (finale shots and tiles included) comes back.
    let mut back = Session::default();
    run(&mut back, "file.open", json!({"path": a}));
    assert_eq!(back.project.podcast_graphics.len(), s.project.podcast_graphics.len());
    let t = 9.0 * SCENE_SECONDS + 3.0;
    assert!(render(&mut back, t, scale) == render(&mut s, t, scale), "reopened scene 10 frame matches");

    let mut done = demo();
    complete(&mut done);
    run(&mut done, "file.saveAs", json!({"path": out.join("assembly-pro-demo-completed.assembly")}));

    if dir.is_some() {
        eprintln!("demo built in {built_in:?}");
        let mut sheet = image::RgbaImage::from_pixel(3 * (w + 4), 10 * (h + 4), image::Rgba([30, 30, 30, 255]));
        for (i, (_, _, _, px)) in frames.iter().cloned().enumerate() {
            let tile = image::RgbaImage::from_raw(w, h, px).unwrap();
            image::imageops::overlay(&mut sheet, &tile, ((i % 3) as u32 * (w + 4)) as i64, ((i / 3) as u32 * (h + 4)) as i64);
        }
        sheet.save(out.join("assembly-pro-demo-contact-sheet.png")).unwrap();
    } else {
        let _ = std::fs::remove_dir_all(&out);
    }
    for (n, t, v, _) in &frames {
        assert!(*v > 0.005, "scene {} at {t}s shows nothing ({v})", n + 1);
    }
    for n in 0..10 {
        let best = frames.iter().filter(|f| f.0 == n).map(|f| f.2).fold(0.0, f64::max);
        assert!(best > 0.03, "scene {} looks like a flat card ({best})", n + 1);
    }
}

#[test]
fn opening_the_demo_refuses_to_drop_unsaved_changes() {
    let mut s = Session::default();
    run(&mut s, "file.newSequence", json!({"name": "Mine"}));
    assert!(s.is_dirty());
    let err = s.execute("file.openDemoProject", json!({})).unwrap_err().to_string();
    assert!(err.contains("unsaved changes"), "{err}");
    assert_eq!(seq_name(&s), "Mine", "the user's project stays open");
    run(&mut s, "file.openDemoProject", json!({"force": true}));
    assert_eq!(seq_name(&s), assembly_engine::demo::PROJECT_NAME);
}

#[test]
fn hints_count_up_and_stop_at_the_last() {
    let mut s = demo();
    let texts: Vec<String> = (0..4).map(|_| run(&mut s, "demo.hint", json!({"lesson": 1}))["message"].as_str().unwrap().to_string()).collect();
    assert!(texts[0].starts_with("Hint 1 of 3: The ball stops because its keys stop."), "{texts:?}");
    assert!(texts[1].starts_with("Hint 2 of 3: "), "{texts:?}");
    assert!(texts[2].starts_with("Hint 3 of 3: "), "{texts:?}");
    assert_eq!(texts[3], texts[2], "the last hint repeats");
    assert!(!s.is_dirty() && s.history.undo.is_empty(), "hints change nothing in the project");
    // Reopening the demo starts the hints over.
    run(&mut s, "file.openDemoProject", json!({}));
    assert_eq!(run(&mut s, "demo.hint", json!({"lesson": 1}))["hint"], 1);
}

// One file per lesson (tests/demo_lessons/lesson_NN.rs), so lessons are worked on independently.
#[path = "demo_lessons/lesson_01.rs"]
mod lesson_01;
#[path = "demo_lessons/lesson_02.rs"]
mod lesson_02;
#[path = "demo_lessons/lesson_03.rs"]
mod lesson_03;
#[path = "demo_lessons/lesson_04.rs"]
mod lesson_04;
#[path = "demo_lessons/lesson_05.rs"]
mod lesson_05;
#[path = "demo_lessons/lesson_06.rs"]
mod lesson_06;
#[path = "demo_lessons/lesson_07.rs"]
mod lesson_07;
#[path = "demo_lessons/lesson_08.rs"]
mod lesson_08;
#[path = "demo_lessons/lesson_09.rs"]
mod lesson_09;
#[path = "demo_lessons/lesson_10.rs"]
mod lesson_10;

/// `demo.check` for lesson `n`.
fn check(s: &mut Session, n: usize) -> Value {
    run(s, "demo.check", json!({"lesson": n}))
}
