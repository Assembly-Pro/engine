//! Pasted browser code (CLIP-CONTRACT.md "Pasted browser code"): scripts with no setup/render
//! that animate with requestAnimationFrame / setAnimationLoop / timers and keep state, rendered
//! in sequential mode so frame N is the same picture whatever order frames are asked for.
//! Needs a GPU (Metal on macOS), like the other engine tests.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use appa_script_engine::{Engine, EngineConfig};

fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn engine(script: &str) -> Engine {
    let cfg = EngineConfig {
        width: 192,
        height: 108,
        fps: 30,
        duration_frames: 60,
        seed: 7,
        assets_dir: crate_dir().join("vendor/assets"),
        vendor_dir: crate_dir().join("vendor"),
        frame_limit: Duration::from_secs(5),
        setup_limit: Duration::from_secs(30),
    };
    let mut e = Engine::new(cfg).unwrap_or_else(|e| panic!("engine: {e}"));
    e.load(&crate_dir().join(script), "{}").unwrap_or_else(|e| panic!("{script}: {e}"));
    e
}

fn frame(e: &mut Engine, n: u32) -> Vec<u8> {
    e.render(n).unwrap_or_else(|e| panic!("frame {n}: {e}")).rgba
}

/// Frame `n` rendered first, after `n - 1` (in order from 0) and after a later frame: identical.
fn same_in_any_order(script: &str, n: u32) {
    // One engine at a time: V8 cannot switch back to an older isolate on this thread.
    let first = {
        let mut a = engine(script);
        assert!(a.is_sequential(), "{script}: should render sequentially");
        frame(&mut a, n)
    };
    let mut b = engine(script);
    let in_order: Vec<Vec<u8>> = (0..=n).map(|f| frame(&mut b, f)).collect();
    assert_ne!(in_order[0], in_order[n as usize], "{script}: no motion");
    assert!(in_order[n as usize] == first, "{script}: frame {n} after {} differs from rendering it first", n - 1);

    drop(b);
    let mut c = engine(script);
    frame(&mut c, n + 9);
    assert!(frame(&mut c, n) == first, "{script}: frame {n} after frame {} differs", n + 9);
    assert!(frame(&mut c, n) == first, "{script}: frame {n} twice differs");
    assert!(frame(&mut c, 3) == in_order[3], "{script}: seeking back to 3 differs");
}

#[test]
fn pasted_raf_loop_with_orbit_controls_is_order_independent() {
    same_in_any_order("compat/scenes/29-pasted-raf-orbit.js", 12);
}

#[test]
fn pasted_animation_loop_with_mixer_and_timers_is_order_independent() {
    same_in_any_order("compat/scenes/31-pasted-mixer-timers.js", 12);
}

#[test]
fn pasted_canvas2d_loop_keeps_its_canvas_and_is_order_independent() {
    same_in_any_order("compat/scenes/32-pasted-canvas2d-raf.js", 12);
}

#[test]
fn setup_render_script_turns_sequential_when_it_accumulates() {
    // getDelta() is first called at frame 20, out of order: the engine redoes it from frame 0.
    // (One engine at a time: V8 cannot switch back to an older isolate on this thread.)
    let in_order: Vec<Vec<u8>> = {
        let mut b = engine("tests/clips/delta_render.js");
        (0..=20).map(|f| frame(&mut b, f)).collect()
    };
    let mut a = engine("tests/clips/delta_render.js");
    assert!(!a.is_sequential());
    assert!(frame(&mut a, 20) == in_order[20], "frame 20 rendered first differs from in order");
    assert!(a.is_sequential());
    assert!(frame(&mut a, 7) == in_order[7], "seeking back differs");
}

#[test]
fn stateless_scripts_keep_random_access() {
    let mut e = engine("clips/logo-text.js");
    frame(&mut e, 20);
    frame(&mut e, 3);
    assert!(!e.is_sequential());
}

#[test]
fn top_level_draw_before_init_shows_and_holds_without_a_loop() {
    let mut e = engine("tests/clips/static_once.js");
    let f0 = frame(&mut e, 0);
    let bg = f0.chunks_exact(4).filter(|p| p == &[0x22, 0x44, 0x66, 255]).count();
    assert!(bg > f0.len() / 8 && bg < f0.len() / 4, "background plus a cube expected ({bg} px)");
    assert!(frame(&mut e, 5) == f0, "a script with no loop keeps its last picture");
}

#[test]
fn line_loop_draws_its_closing_edge() {
    let mut e = engine("tests/clips/line_loop.js");
    let f = e.render(0).unwrap_or_else(|e| panic!("{e}"));
    // Closing edge C(0, 1) -> A(-1, -1); its midpoint (-0.5, 0) in world units is at
    // x = w/2 - 0.5 * h/4, y = h/2 on screen. Look in a small window around it.
    let (w, h) = (f.width as i64, f.height as i64);
    let (cx, cy) = (w / 2 - h / 8, h / 2);
    let red = (cy - 3..=cy + 3).flat_map(|y| (cx - 3..=cx + 3).map(move |x| ((y * w + x) * 4) as usize)).any(|i| f.rgba[i] > 128 && f.rgba[i + 3] > 128);
    assert!(red, "no closing edge near ({cx}, {cy})");
}

#[test]
fn state_in_sibling_modules_and_on_window_restarts_with_a_replay() {
    same_in_any_order("tests/clips/sibling_state.js", 10);
    same_in_any_order("tests/clips/window_state.js", 10);
}

#[test]
fn dom_content_loaded_and_get_element_by_id_pastes_run() {
    same_in_any_order("tests/clips/dom_content_loaded.js", 10);
    same_in_any_order("tests/clips/get_by_id_2d.js", 10);
}

#[test]
fn replays_run_earlier_frames_with_their_own_control_values() {
    // The app sends each frame's keyframed value before that frame, and the whole track up front.
    let speed = |n: u32| format!(r#"{{"speed": {}}}"#, 1.0 + f64::from(n) * 0.3);
    let track: Vec<String> = (0..60).map(speed).collect();
    let in_order = {
        let mut e = engine("tests/clips/keyed_delta.js");
        e.set_controls_track(track.clone());
        (0..=20)
            .map(|n| {
                e.set_controls(&speed(n)).unwrap();
                frame(&mut e, n)
            })
            .collect::<Vec<_>>()
    };
    let mut e = engine("tests/clips/keyed_delta.js");
    e.set_controls_track(track);
    e.set_controls(&speed(0)).unwrap();
    frame(&mut e, 0);
    e.set_controls(&speed(20)).unwrap();
    assert!(frame(&mut e, 20) == in_order[20], "jumping to frame 20 differs from rendering it in order");
    e.set_controls(&speed(7)).unwrap();
    assert!(frame(&mut e, 7) == in_order[7], "seeking back to 7 differs");
    e.set_controls(&speed(8)).unwrap();
    assert!(frame(&mut e, 8) == in_order[8], "frame 8 after the replay differs");
}

#[test]
fn describing_the_frame_just_drawn_needs_no_replay() {
    // busy.js takes ~0.3 s to start, so a replay from frame 0 shows in the time taken.
    let t = Instant::now();
    let mut e = engine("tests/clips/busy.js");
    let start = t.elapsed();
    for n in 0..=5 {
        frame(&mut e, n);
    }
    let t = Instant::now();
    let outline = e.scene_outline(5).unwrap_or_else(|e| panic!("outline: {e}"));
    e.pick(5, 0.5, 0.5).unwrap_or_else(|e| panic!("pick: {e}"));
    let f6 = frame(&mut e, 6);
    let took = t.elapsed();
    assert!(took < start / 2, "outline + pick at 5 then frame 6 took {took:?} (start {start:?}): it replayed");
    assert!(format!("{outline:?}").contains("box"), "outline lists the box");
    drop(e);
    let mut b = engine("tests/clips/busy.js");
    assert!(frame(&mut b, 6) == f6, "frame 6 after describing frame 5 differs");
}
