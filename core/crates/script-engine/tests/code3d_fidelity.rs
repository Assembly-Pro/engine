//! three.js addon fidelity (ceiling item 2): Claude Code style pages that use `RoundedBoxGeometry`,
//! `OutlinePass` and the old `BloomPass`, rendered by the engine and compared with their WebGL
//! browser stills. The fixtures in `tests/fidelity/` are written the way Claude Code writes them;
//! their references come from headless Chromium (three.js 0.186.1, the vendored version):
//! `CORPUS=tests/fidelity THREE_DIR=<three 0.186.1 package> node compat/dropin/reference.mjs`.
//! `p03-outline-selection` is the drop-in corpus page and its reference. Needs a GPU, like the other
//! engine tests. `APPA_STILLS_DIR=<dir>` saves the engine's stills for a look.

use std::path::{Path, PathBuf};
use std::time::Duration;

use appa_script_engine::{Engine, EngineConfig};

const W: u32 = 640;
const H: u32 = 360;

fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The page's inline module script.
fn page_module(html: &str) -> &str {
    let start = html.find("<script type=\"module\">").expect("module script") + "<script type=\"module\">".len();
    let len = html[start..].find("</script>").expect("script end");
    &html[start..start + len]
}

/// Frames 0..=60 of the page's module script in order (as the browser reference ran them); returns
/// frame 60 composited over black (the pages' background), 0..1 RGB per pixel.
fn render_page(page: &Path, still: &str) -> Vec<[f64; 3]> {
    let html = std::fs::read_to_string(page).expect("page");
    let dir = std::env::temp_dir().join(format!("appa-code3d-fidelity-{}-{still}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    let js = dir.join("page.js");
    std::fs::write(&js, page_module(&html)).expect("script");
    let mut e = Engine::new(EngineConfig {
        width: W,
        height: H,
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
    let mut frame = None;
    for n in 0..=60 {
        frame = Some(e.render(n).expect("frame"));
    }
    let _ = std::fs::remove_dir_all(&dir);
    let rgba = frame.expect("frame 60").rgba;
    if let Some(out) = std::env::var_os("APPA_STILLS_DIR") {
        image::RgbaImage::from_raw(W, H, rgba.clone()).expect("image").save(PathBuf::from(out).join(format!("{still}.png"))).expect("still");
    }
    rgba.chunks_exact(4)
        .map(|p| {
            let a = f64::from(p[3]) / 255.0;
            [0, 1, 2].map(|c| f64::from(p[c]) / 255.0 * a)
        })
        .collect()
}

fn reference(path: &Path) -> Vec<[f64; 3]> {
    let img = image::open(path).expect("reference").to_rgb8();
    assert_eq!(img.dimensions(), (W, H));
    img.pixels().map(|p| p.0.map(|c| f64::from(c) / 255.0)).collect()
}

/// Share of 10x10-pixel cells whose mean color is within `tol` of the reference in every channel,
/// and the frame's total brightness relative to the reference's.
fn compare(ours: &[[f64; 3]], theirs: &[[f64; 3]], tol: f64) -> (f64, f64) {
    let (mut cells, mut close, mut sum_ours, mut sum_ref) = (0u32, 0u32, 0.0, 0.0);
    for cy in 0..H / 10 {
        for cx in 0..W / 10 {
            let (mut a, mut b) = ([0.0f64; 3], [0.0f64; 3]);
            for y in cy * 10..cy * 10 + 10 {
                for x in cx * 10..cx * 10 + 10 {
                    let i = (y * W + x) as usize;
                    for c in 0..3 {
                        a[c] += ours[i][c] / 100.0;
                        b[c] += theirs[i][c] / 100.0;
                    }
                }
            }
            cells += 1;
            close += u32::from((0..3).all(|c| (a[c] - b[c]).abs() <= tol));
            sum_ours += a.iter().sum::<f64>();
            sum_ref += b.iter().sum::<f64>();
        }
    }
    let r = (f64::from(close) / f64::from(cells), sum_ours / sum_ref);
    eprintln!("cells matched {:.3}, brightness {:.3}", r.0, r.1);
    r
}

/// Total of `f(pixel)` over the frame: how much of one outline color the frame holds.
fn energy(px: &[[f64; 3]], f: impl Fn(&[f64; 3]) -> f64) -> f64 {
    px.iter().map(|p| f(p).max(0.0)).sum()
}

fn fixture(name: &str) -> (PathBuf, PathBuf) {
    let d = crate_dir().join("tests/fidelity");
    (d.join("scenes").join(name).join("index.html"), d.join("ref").join(format!("{name}.png")))
}

/// `RoundedBoxGeometry` vendored unmodified: same vertices and normals as WebGL, so the lit
/// rounded edges and their highlights land where the browser draws them.
#[test]
fn rounded_box_geometry_matches_the_webgl_reference_still() {
    let (page, refpng) = fixture("rounded-box-lit");
    let ours = render_page(&page, "rounded-box-lit");
    let (matched, bright) = compare(&ours, &reference(&refpng), 0.06);
    assert!(matched >= 0.95, "cells within 6% of the WebGL still: {matched:.3}");
    assert!((0.95..=1.05).contains(&bright), "brightness vs WebGL: {bright:.3}");
}

/// The old `BloomPass(strength, kernelSize, sigma)`: a 25-tap gaussian 1/512 of the frame per tap,
/// added as strength^2 x blur x blurred alpha (WebGL's AdditiveBlending of CombineShader).
#[test]
fn legacy_bloom_pass_matches_the_webgl_reference_still() {
    let (page, refpng) = fixture("bloompass-legacy");
    let ours = render_page(&page, "bloompass-legacy");
    let (matched, bright) = compare(&ours, &reference(&refpng), 0.06);
    assert!(matched >= 0.95, "cells within 6% of the WebGL still: {matched:.3}");
    assert!((0.9..=1.1).contains(&bright), "glow brightness vs WebGL: {bright:.3}");
}

/// `OutlinePass` with every look parameter: hidden edges (behind the wall) in the hidden color,
/// edgeThickness 3, edgeGlow 1, edgeStrength 4 and the pulse (frame 60 is at 0.31 of full).
#[test]
fn outline_pass_parameters_match_the_webgl_reference_still() {
    let (page, refpng) = fixture("outline-pass-params");
    let ours = render_page(&page, "outline-pass-params");
    let theirs = reference(&refpng);
    let (matched, _) = compare(&ours, &theirs, 0.06);
    assert!(matched >= 0.95, "cells within 6% of the WebGL still: {matched:.3}");
    // Visible edges are yellow (red over blue), hidden ones blue (blue over red); the scene is grey.
    let yellow = |p: &[f64; 3]| p[0] - p[2] - 0.02;
    let blue = |p: &[f64; 3]| p[2] - p[0] - 0.06;
    for (name, f) in [("visible (yellow)", &yellow as &dyn Fn(&[f64; 3]) -> f64), ("hidden (blue)", &blue)] {
        let r = energy(&ours, f) / energy(&theirs, f);
        eprintln!("{name} edge amount {r:.3}");
        assert!((0.8..=1.25).contains(&r), "{name} edge amount vs WebGL: {r:.3}");
    }
}

/// The drop-in corpus page: an orange outline (edgeStrength 5, edgeGlow 0.5, edgeThickness 2) on
/// the selected part, then OutputPass and FXAA.
#[test]
fn outline_pass_dropin_page_matches_the_webgl_reference_still() {
    let dir = crate_dir().join("compat/dropin");
    let ours = render_page(&dir.join("scenes/p03-outline-selection/index.html"), "p03-outline-selection");
    let theirs = reference(&dir.join("ref/p03-outline-selection.png"));
    let (matched, _) = compare(&ours, &theirs, 0.06);
    assert!(matched >= 0.95, "cells within 6% of the WebGL still: {matched:.3}");
    let orange = |p: &[f64; 3]| p[0] - p[2] - 0.02;
    let r = energy(&ours, orange) / energy(&theirs, orange);
    eprintln!("outline amount {r:.3}");
    assert!((0.8..=1.25).contains(&r), "outline amount vs WebGL: {r:.3}");
}
