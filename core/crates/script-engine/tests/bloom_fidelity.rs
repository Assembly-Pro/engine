//! Bloom fidelity (ceiling item 3): the drop-in neon scene `p01-unreal-bloom-neon` (Claude Code's
//! unmodified `EffectComposer` + `UnrealBloomPass` code) against its WebGL browser reference still
//! (`compat/dropin/ref/`, three.js r160 in Chrome). WebGL's pass adds its glow multiplied by the
//! glow's own alpha (AdditiveBlending into a float target); before that was reproduced the glow
//! came out about 40% too dark and no 10 px cell matched within 6%. Needs a GPU, like the other
//! engine tests.

use std::path::PathBuf;
use std::time::Duration;

use appa_script_engine::{Engine, EngineConfig};

fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The page's inline module script.
fn page_module(html: &str) -> &str {
    let start = html.find("<script type=\"module\">").expect("module script") + "<script type=\"module\">".len();
    let len = html[start..].find("</script>").expect("script end");
    &html[start..start + len]
}

#[test]
fn unreal_bloom_matches_the_webgl_reference_still() {
    let scene = crate_dir().join("compat/dropin/scenes/p01-unreal-bloom-neon");
    let html = std::fs::read_to_string(scene.join("index.html")).expect("page");
    let dir = std::env::temp_dir().join(format!("appa-bloom-fidelity-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    let js = dir.join("p01.js");
    std::fs::write(&js, page_module(&html)).expect("script");
    let (w, h) = (640u32, 360u32);
    let mut e = Engine::new(EngineConfig {
        width: w,
        height: h,
        fps: 30,
        duration_frames: 1000,
        seed: 1234,
        assets_dir: dir.clone(),
        vendor_dir: crate_dir().join("vendor"),
        frame_limit: Duration::from_secs(5),
        setup_limit: Duration::from_secs(30),
    })
    .expect("engine");
    e.load(&js, "{}").expect("load");
    // The manifest scores frame 60 (2.0 s), rendered in order like the browser.
    let mut frame = None;
    for n in 0..=60 {
        frame = Some(e.render(n).expect("frame"));
    }
    let _ = std::fs::remove_dir_all(&dir);
    let ours = frame.expect("frame 60");
    let reference = image::open(crate_dir().join("compat/dropin/ref/p01-unreal-bloom-neon.png")).expect("reference").to_rgb8();
    assert_eq!(reference.dimensions(), (w, h));
    if let Some(out) = std::env::var_os("APPA_STILLS_DIR") {
        image::RgbaImage::from_raw(w, h, ours.rgba.clone()).expect("image").save(PathBuf::from(out).join("bloom-p01.png")).expect("still");
    }
    // Over black (the page's background), 10x10-pixel cell means.
    let px = |x: u32, y: u32| {
        let i = ((y * w + x) * 4) as usize;
        let a = f64::from(ours.rgba[i + 3]) / 255.0;
        [0, 1, 2].map(|c| f64::from(ours.rgba[i + c]) / 255.0 * a)
    };
    let (mut cells, mut close, mut sum_ours, mut sum_ref) = (0u32, 0u32, 0.0, 0.0);
    for cy in 0..h / 10 {
        for cx in 0..w / 10 {
            let (mut a, mut b) = ([0.0f64; 3], [0.0f64; 3]);
            for y in cy * 10..cy * 10 + 10 {
                for x in cx * 10..cx * 10 + 10 {
                    let p = px(x, y);
                    let r = reference.get_pixel(x, y).0;
                    for c in 0..3 {
                        a[c] += p[c] / 100.0;
                        b[c] += f64::from(r[c]) / 255.0 / 100.0;
                    }
                }
            }
            cells += 1;
            close += u32::from((0..3).all(|c| (a[c] - b[c]).abs() <= 0.06));
            sum_ours += a.iter().sum::<f64>();
            sum_ref += b.iter().sum::<f64>();
        }
    }
    let matched = f64::from(close) / f64::from(cells);
    let energy = sum_ours / sum_ref;
    assert!(matched >= 0.95, "cells within 6% of the WebGL still: {matched:.3}");
    assert!((0.9..=1.15).contains(&energy), "glow brightness vs WebGL: {energy:.3}");
}
