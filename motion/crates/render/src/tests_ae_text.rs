//! The reference motion graphics app frame oracle for text layers: pixels rendered by the reference motion graphics app 22.6 are the expected values.
//!
//! `tests/fixtures/ae-text/spec.json` uses the `ae-frames` spec format with text layers
//! (`{"text": TextDoc JSON, "ps": PostScript name, "animators": [...], "more": {...}}`; see
//! `apps/editor/scripts/ae-oracle/frame-text.jsx`, which builds the same layer in the reference motion graphics app). The font is
//! Arial (`/System/Library/Fonts/Supplemental/Arial.ttf`, PostScript `ArialMT`): The reference motion graphics app and the engine
//! load the very same file (the engine's bundled Inter differs from the Inter installed for the reference motion graphics app).
//! Comps 8 bpc, Working Space None, Full resolution, frame 0.
//!
//! Metric as in `tests_ae_shapes`: per pixel, the largest channel difference in 8-bit levels.
//! Measured after the fixes: plain text, character styles, paragraph boxes, animators, range
//! selectors and More Options frames are within 25 levels (the reference motion graphics app's anti-aliased glyph edges are
//! heavier than exact area coverage; `text::text_smoothing` reproduces that curve, before it
//! small text was ~6 % lighter and frames reached 29 levels). A frame also fails when its mean
//! difference exceeds `MEAN_TOL` (catches a shifted word inside a tolerant frame).

use assembly_motion_project::{ItemId, Project};
use assembly_motion_time::Tick;
use serde_json::Value as J;

use crate::render_frame;
use crate::tests_ae_frames::add_comp;

// One level above the worst frame outside `KNOWN` (anim-stroke-bright-op, 25: the smoothing
// curve is a touch heavy on thin bright strokes), so float noise does not trip it; the old
// unsmoothed coverage measured 29.
const TOL: u8 = 26;

/// Known divergences: (frame, own tolerance (255 = not compared), why).
const KNOWN: &[(&str, u8, &str)] = &[
    // Miter joins match the reference motion graphics app on convex corners (Arial "x" feet) but the reference motion graphics app leaves a hairline gap where
    // the "g" bowl meets its stem that our stroker fills (two pixels); the reference motion graphics app's join rule there is
    // unknown (round joins fix the "g" and break the "x").
    ("stroke-over", 255, "stroke join inside g"),
    ("stroke-only", 255, "stroke join inside g"),
    // 4 px strokes: the concave corners where the H crossbar meets its stems differ by 1/4 px.
    ("anim-stroke-on", 64, "concave stroke corners"),
    ("fills-over-strokes", 64, "concave stroke corners"),
    ("strokes-over-fills", 64, "concave stroke corners"),
    ("palette-overlap", 64, "concave stroke corners"),
    ("anim-stroke-hsb", 64, "concave stroke corners"),
    // Character Offset x a fractional selection: The reference motion graphics app rounds exact halves inconsistently
    // (10 x 0.25 -> 2, 10 x 0.35 -> 3, 10 x 0.45 -> 5); we round half away from zero.
    ("char-offset-ramp", 255, "rounding of exact halves"),
    ("char-value-ramp-z", 255, "rounding of exact halves"),
    // Faux Bold: advance (2.7 % of the size per character, sourceRectAtTime) matches exactly; the
    // emboldened outline is the glyph united with a 2.7 % miter stroke (means 0.73 / 0.25). The reference motion graphics app
    // leaves a few pale pixels (~210 levels) inside its emboldened strokes and corners that a
    // plain outline union fills; not reproduced.
    ("faux-bold", 64, "faux bold outline"),
    ("faux-bold-large", 64, "faux bold outline"),
    // Randomize Order and the Wiggly Selector use the reference motion graphics app's proprietary random sequence / noise.
    ("range-random", 255, "proprietary random order"),
    ("wiggly", 255, "proprietary noise"),
    // Per-character 3D: geometry matches (rotation order fixed to Rx * Ry * Rz). Characters
    // tilted under the perspective camera are rasterised flat and then projected; the reference motion graphics app's edges
    // differ by its own resampling filter (rasterising the outline in place through the
    // homography was tried 2026-11-19: sharper ththe reference motion graphics app, rot-y better, rot-x / rot-xyz worse, so
    // The reference motion graphics app resamples too). Characters facing the camera are drawn at their on-screen transform: magnified
    // ones (Z -100) were 136 levels / mean 9.3 off (soft), now sharp; a few interior edge
    // pixels still differ (cause not identified).
    ("pc3d-rot-y", 80, "per-character planes resampled"),
    ("pc3d-rot-x", 80, "per-character planes resampled"),
    ("pc3d-rot-xyz", 80, "per-character planes resampled"),
    ("pc3d-position-z", 64, "magnified per-character interior edges"),
];

/// Frames held to a tighter mean than their `KNOWN` entry's (frame, mean tolerance).
const KNOWN_MEAN: &[(&str, f64)] = &[
    // Faux Bold grows the outline by a union fill (was the max of two coverages: mean 1.08 / 0.45).
    ("faux-bold", 0.8),
    ("faux-bold-large", 0.3),
];

/// `sourceRectAtTime` (`ae-text-rects.json`, the reference motion graphics app's value per frame): pixels.
const RECT_TOL: f64 = 0.1;
/// Known `sourceRectAtTime` divergences: (frame, own tolerance in px, why).
const RECT_KNOWN: &[(&str, f64, &str)] = &[
    // Faux Bold: The reference motion graphics app grows the box by the bold width on the left, top and right but by twice it
    // at the bottom (32 px) and twice everywhere at 56 px; not modelled (we grow by 1x).
    ("faux-bold", 0.9, "faux bold box"),
    ("faux-bold-large", 3.1, "faux bold box"),
];

/// Largest mean level difference a passing frame may have (frames in `KNOWN` with 255 excepted).
const MEAN_TOL: f64 = 1.25;
/// Mean tolerance for frames in `KNOWN` with their own (non-255) max tolerance.
const KNOWN_MEAN_TOL: f64 = 2.0;

/// (max level difference, mean level difference, coverage error %, worst pixel).
fn compare(dir: &str, name: &str, p: &Project, cid: ItemId) -> (u8, f64, f64, String) {
    let ae = image::open(format!("{dir}/{name}.png")).unwrap().to_rgba8();
    let ours = render_frame(p, cid, Tick::ZERO, 1.0);
    // AE_FRAMES_DUMP=<dir> writes our frames as PNGs for side-by-side inspection.
    if let Ok(dir) = std::env::var("AE_FRAMES_DUMP") {
        let px: Vec<u8> = ours.data.iter().flat_map(|p| p.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)).collect();
        image::RgbaImage::from_raw(ours.width, ours.height, px).unwrap().save(format!("{dir}/{name}.png")).unwrap();
    }
    assert_eq!((ae.width(), ae.height()), (ours.width, ours.height), "{name}");
    let (mut max, mut sum, mut worst) = (0u8, 0u64, String::new());
    let (mut cov_ae, mut cov_ours) = (0u64, 0u64);
    for y in 0..ae.height() {
        for x in 0..ae.width() {
            let a = ae.get_pixel(x, y).0;
            let o = ours.get(x as i64, y as i64).map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8);
            cov_ae += a[3] as u64;
            cov_ours += o[3] as u64;
            for c in 0..4 {
                let d = a[c].abs_diff(o[c]);
                sum += d as u64;
                if d > max {
                    max = d;
                    worst = format!("({x},{y}) AE {a:?} ours {o:?}");
                }
            }
        }
    }
    let n = (ae.width() * ae.height() * 4) as f64;
    let cov = (cov_ours as f64 - cov_ae as f64) / cov_ae.max(1) as f64 * 100.0;
    (max, sum as f64 / n, cov, worst)
}

/// Largest difference between the engine's `sourceRectAtTime` (`text::source_rect`, what the
/// expression host returns) and the reference motion graphics app's `[left, top, width, height]`.
fn rect_error(p: &Project, cid: ItemId, ae: &J) -> f64 {
    let comp = p.comp(cid).unwrap();
    let ctx = crate::eval::EvalCtx::new(p, cid, comp, Tick::ZERO);
    let ours = crate::text::source_rect(&ctx, &comp.layers[0]).unwrap();
    (0..4).map(|i| (ours[i] - ae[i].as_f64().unwrap()).abs()).fold(0.0, f64::max)
}

#[test]
fn ae_text() {
    let Some(dir) = crate::ae_oracle::dir("ae-text") else { return };
    let spec: J = serde_json::from_str(&std::fs::read_to_string(format!("{dir}/spec.json")).unwrap()).unwrap();
    let mut p = Project::default();
    assert_eq!(p.settings.bit_depth, assembly_motion_project::BitDepth::Bpc8);
    let rects: J = serde_json::from_str(&std::fs::read_to_string(format!("{dir}/ae-text-rects.json")).unwrap()).unwrap();
    let mut bad = vec![];
    for f in spec["frames"].as_array().unwrap() {
        let name = f["name"].as_str().unwrap();
        let cid = add_comp(&mut p, &spec, &[], &f["layers"]);
        // Expression selectors need the expression engine, which this crate does not have: these
        // frames are not compared yet.
        if name.starts_with("expr-") {
            continue;
        }
        let rect_err = rect_error(&p, cid, &rects[name][0]);
        let rect_tol = RECT_KNOWN.iter().find(|k| k.0 == name).map_or(RECT_TOL, |k| k.1);
        if rect_err > rect_tol {
            bad.push(format!("{name}: sourceRectAtTime off by {rect_err:.3} px"));
        }
        let (max, mean, cov, worst) = compare(&dir, name, &p, cid);
        let (tol, why) = KNOWN.iter().find(|k| k.0 == name).map_or((TOL, ""), |k| (k.1, k.2));
        eprintln!("{name:26} max {max:3} mean {mean:6.3} cov {cov:+6.2}% {worst} {why}");
        let mean_tol = KNOWN_MEAN.iter().find(|k| k.0 == name).map_or(if why.is_empty() { MEAN_TOL } else { KNOWN_MEAN_TOL }, |k| k.1);
        if max > tol || (tol < 255 && mean > mean_tol) {
            bad.push(format!("{name}: max {max} mean {mean:.3} worst {worst}"));
        }
    }
    assert!(bad.is_empty(), "{} frames differ from AE:\n{}", bad.len(), bad.join("\n"));
}
