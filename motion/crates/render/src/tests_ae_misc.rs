//! The reference motion graphics app frame oracle for agent-misc rows: the layer Motion Blur switch and the comp Enable Motion
//! Blur button with shutter angle / phase (SW-012, SW-013), shape paint and group blend modes
//! (SHP-034), keyed shape paths incl. a moved first vertex (SHP-035, SHP-036) and mask motion
//! blur on an animated mask path (MSK-016; masks via `tests_ae_masks::decorate`).
//!
//! Spec: `tests/fixtures/ae-misc/spec.json` (written by `scripts/ae-oracle/misc-spec.py`); the reference motion graphics app
//! 22.6 frames from `run-frames.sh` with the same spec (frames.jsx keys `mb`, `compMb`,
//! `shutter`; frame-shapes.jsx keyed path `k` and group `blend`). Layers are built by the shared
//! `tests_ae_frames` builder. Metric as in `tests_ae_shapes`: max 8-bit channel difference.
//!
//! Measured divergence (inside the tolerance, max 32 / mean < 0.7 on the motion-blur frames):
//! The reference motion graphics app's 16 sub-samples of a solid moving 20 px per frame land on whole-pixel offsets
//! floor(travel * i / n) (the 90 deg frame's edge reads 4, 7, 10, 13, 16 of 16 samples per
//! column); the engine spreads i / (n - 1) over the open shutter at sub-pixel positions, so a
//! blurred edge sits up to half a sample step (about 30 levels) off. Not modelled.

use assembly_motion_project::Project;
use assembly_motion_time::Tick;
use serde_json::Value as J;

use crate::tests_ae_frames::{add_comp, compare_at};

/// Shape-layer anti-aliasing tolerance (see `tests_ae_shapes`).
const TOL: u8 = 32;
/// Known divergences: (frame, own tolerance, why).
const KNOWN: &[(&str, u8, &str)] = &[];

#[test]
fn ae_misc() {
    let Some(dir) = crate::ae_oracle::dir("ae-misc") else { return };
    let spec: J = serde_json::from_str(&std::fs::read_to_string(format!("{dir}/spec.json")).unwrap()).unwrap();
    let mut p = Project::default();
    let mut bad = vec![];
    for f in spec["frames"].as_array().unwrap() {
        let name = f["name"].as_str().unwrap();
        if std::env::var("AE_MISC_ONLY").is_ok_and(|o| !name.contains(&o)) {
            continue;
        }
        let cid = add_comp(&mut p, &spec, &[], &f["layers"]);
        crate::tests_ae_masks::decorate(&mut p, cid, &f["layers"]);
        let c = p.comp_mut(cid).unwrap();
        c.enable_motion_blur = f["compMb"].as_bool().unwrap_or(false);
        if let Some(s) = f["shutter"].as_array() {
            c.shutter_angle = s[0].as_f64().unwrap();
            c.shutter_phase = s[1].as_f64().unwrap();
        }
        let t = Tick::from_seconds_f64(f["time"].as_f64().unwrap_or(0.0));
        let (max, mean, worst) = compare_at(&dir, name, &p, cid, t, 0..64, &[]);
        let tol = KNOWN.iter().find(|k| k.0 == name).map_or(TOL, |k| k.1);
        eprintln!("{name:30} max {max:3} mean {mean:6.3} {worst}");
        if max > tol {
            bad.push(format!("{name}: max {max} mean {mean:.3} worst {worst}"));
        }
    }
    assert!(bad.is_empty(), "{} frames differ from AE:\n{}", bad.len(), bad.join("\n"));
}
