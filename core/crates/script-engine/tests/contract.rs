//! 3D clip contract: validation, determinism, controls and the error format.
//! Needs a GPU (Metal on macOS), like the spike.

use std::path::PathBuf;
use std::time::Duration;

use appa_script_engine::{Engine, EngineConfig};

fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn engine(frames: u32) -> Engine {
    let cfg = EngineConfig {
        width: 192,
        height: 108,
        fps: 24,
        duration_frames: frames,
        seed: 7,
        assets_dir: crate_dir().join("vendor/assets"),
        vendor_dir: crate_dir().join("vendor"),
        frame_limit: Duration::from_secs(5),
        setup_limit: Duration::from_secs(30),
    };
    match Engine::new(cfg) {
        Ok(e) => e,
        Err(e) => panic!("engine: {e}"),
    }
}

fn clip(name: &str) -> PathBuf {
    crate_dir().join("clips").join(name)
}

fn probe(name: &str) -> PathBuf {
    crate_dir().join("tests/clips").join(name)
}

fn ok<T>(r: Result<T, String>) -> T {
    r.unwrap_or_else(|e| panic!("{e}"))
}

fn err<T>(r: Result<T, String>) -> String {
    match r {
        Ok(_) => panic!("expected an error"),
        Err(e) => e,
    }
}

#[test]
fn render_order_does_not_change_frames_with_gltf_animation_and_time_shader() {
    let n = 48;
    let mut a = engine(n);
    ok(a.load(&probe("animated.js"), "{}"));
    let in_order: Vec<Vec<u8>> = (0..n).map(|f| ok(a.render(f)).rgba).collect();
    // The animation actually moves: frames differ.
    assert_ne!(in_order[0], in_order[12]);
    assert_ne!(in_order[12], in_order[30]);

    // Same engine, scrambled order (backwards jumps, repeats).
    for f in [40, 3, 47, 0, 25, 25, 11, 12, 1, 30] {
        assert!(ok(a.render(f)).rgba == in_order[f as usize], "frame {f} changed when rendered out of order");
    }

    // A fresh engine that renders only a few late frames, first.
    let mut b = engine(n);
    ok(b.load(&probe("animated.js"), "{}"));
    for f in [33, 17, 46] {
        assert!(ok(b.render(f)).rgba == in_order[f as usize], "frame {f} differs in a fresh engine");
    }
}

#[test]
fn examples_pass_validation_and_render() {
    for (name, mid) in [("logo-text.js", 12), ("turntable.js", 12), ("flythrough.js", 12)] {
        let mut e = engine(24);
        let schema = ok(e.check(&clip(name)));
        assert!(schema.starts_with('{') && schema.contains("\"type\""), "{name}: {schema}");
        ok(e.load(&clip(name), "{}"));
        let f0 = ok(e.render(0));
        let fm = ok(e.render(mid));
        let fl = ok(e.render(23));
        for f in [&f0, &fm, &fl] {
            let opaque = f.rgba.chunks_exact(4).filter(|p| p[3] > 0).count();
            let total = (f.width * f.height) as usize;
            assert!(opaque > total / 100, "{name}: almost nothing drawn ({opaque} px)");
            assert!(opaque < total, "{name}: background should be transparent by default");
        }
        assert_ne!(f0.rgba, fm.rgba, "{name}: no motion");
        assert!(ok(e.render(mid)).rgba == fm.rgba, "{name}: re-render differs");
    }
}

#[test]
fn keyframed_controls_change_the_frame_and_are_validated() {
    let mut e = engine(24);
    ok(e.load(&clip("logo-text.js"), r##"{"color": "#ff0000"}"##));
    let red = ok(e.render(5)).rgba;
    ok(e.set_controls(r##"{"color": "#0000ff", "tilt": 999}"##)); // tilt clamps to max 45
    let blue = ok(e.render(5)).rgba;
    assert_ne!(red, blue);
    ok(e.set_controls(r##"{"color": "#ff0000", "tilt": 12}"##));
    assert!(ok(e.render(5)).rgba == red, "same controls must give the same frame");

    let bad = err(e.set_controls(r#"{"color": "red", "nope": 1}"#));
    assert!(bad.contains(r##"control "color" must be a color like "#ff8800""##), "{bad}");
    assert!(bad.contains(r#"unknown control "nope""#), "{bad}");

    let mut t = engine(24);
    ok(t.load(&clip("turntable.js"), "{}"));
    let file = err(t.set_controls(r#"{"model": "Other.glb"}"#));
    assert!(file.contains("is a file; it can only change when the clip loads"), "{file}");

    let schema = ok(t.check(&clip("turntable.js")));
    assert!(schema.contains(r#""model":{"type":"file","label":"Model","default":"Avocado.glb","animatable":false,"accept":["glb"]}"#), "{schema}");
}

#[test]
fn validator_rejects_missing_entry_point_bad_controls_and_forbidden_apis() {
    let mut e = engine(24);
    let missing = err(e.check(&probe("no_render.js")));
    assert_eq!(missing, "script rejected: no_render.js: missing entry point: export function render(frame, ctx)");

    let mut e = engine(24);
    let bad = err(e.check(&probe("bad_controls.js")));
    for want in [
        "script rejected: bad_controls.js: controls.speed: default 9 is above max 5",
        r#"controls.tint: unknown type "colour" (use number, color, point, toggle, choice, text, file)"#,
        r#"controls.mode: default must be one of ["a","b"]"#,
        "controls.size: unknown field defualt for a number control",
        "controls.size: needs a default",
        "controls.at: default must be 2 or 3 numbers, like [0, 1, 0]",
        "controls.2x: names may use letters, digits and _ and must not start with a digit",
    ] {
        assert!(bad.contains(want), "missing {want:?} in:\n{bad}");
    }

    let mut e = engine(24);
    let forbidden = err(e.check(&probe("forbidden.js")));
    assert!(forbidden.starts_with("script rejected: forbidden.js:3:17: XMLHttpRequest: network access is not available"), "{forbidden}");
    // getDelta() is allowed: it makes the script sequential instead (tests/browser_loop.rs).
    assert!(!forbidden.contains("getDelta"), "{forbidden}");
}

#[test]
fn errors_name_the_frame_and_the_script_location() {
    let mut e = engine(24);
    ok(e.load(&probe("throws.js"), "{}"));
    ok(e.render(1));
    let msg = err(e.render(2));
    assert_eq!(msg, "failed at frame 2: TypeError: Cannot set properties of undefined (setting 'visible') (throws.js:10:58)");
    ok(e.render(3)); // the engine keeps working

    assert_eq!(err(e.render(24)), "failed at frame 24: frame is outside the clip (0..24)");

    let setup = err(engine(24).load(&probe("setup_throws.js"), "{}"));
    assert_eq!(setup, "failed during setup: Error: model not found (setup_throws.js:2:9)");

    let mut c = engine(24);
    ok(c.load(&probe("wrong_camera.js"), "{}"));
    let aspect = err(c.render(0));
    assert!(aspect.starts_with("failed at frame 0: Error: the shot camera's aspect is 1.000 but the clip is 192x108 (1.778)"), "{aspect}");
    let skipped = err(c.render(1));
    assert!(skipped.starts_with("failed at frame 1: Error: render() did not draw the shot"), "{skipped}");
}
