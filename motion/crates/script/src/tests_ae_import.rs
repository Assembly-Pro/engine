//! "Send to Assembly Pro" oracle: motion graphics compositions, dumped by
//! `apps/editor/scripts/ae-export/send-to-assembly.jsx` and rebuilt by [`crate::import_ae_dump`],
//! must render like the reference motion graphics app.
//!
//! Fixtures (`tests/fixtures/ae-import/`, written by `apps/editor/scripts/ae-oracle/run-export.sh`):
//! `<case>.json` is the dump, `<case>@<frame>.png` the reference motion graphics app's frame (`saveFrameToPng`: 8 bpc RGBA,
//! premultiplied, transparent background). The same runner also rebuilds every dump inside the reference motion graphics app
//! with `ae_import.js` and checks those frames against the originals (all within 1 level), so
//! the replay script itself is the reference motion graphics app-verified and differences here are the engine's.
//!
//! Metric per frame: max and mean |ours - the reference motion graphics app| over all channels in 8-bit levels. Anti-aliased
//! edges differ by up to ~32 levels (see the shape oracle, render/src/tests_ae_shapes.rs); a
//! frame passes with mean <= 1 level and max within its tolerance.

use std::sync::Arc;

use assembly_motion_engine::Session;
use assembly_motion_engine::project::ItemId;
use assembly_motion_time::Tick;
use serde_json::Value as J;

const FPS: f64 = 30.0;
/// Default max tolerance (anti-aliasing).
const TOL: u8 = 40;

/// Known divergences (not the importer's): (frame, max tolerance, mean tolerance, why).
const KNOWN: &[(&str, u8, f64, &str)] = &[
    // Gaussian Blur with Repeat Edge Pixels on (the reference motion graphics app's default, value 1): The reference motion graphics app still fades the layer's
    // edge pixels (corner alpha 190 at blurriness 4); ours keeps them opaque. Effects area.
    ("fx@0", 70, 1.5, "Gaussian Blur layer-edge alpha"),
    // Rotated / scaled raster layers: The reference motion graphics app's resampling spreads edges ~1 px further (bilinear);
    // geometry matches (alpha centroids within 0.05 px).
    ("parent@30", 64, 0.2, "rotated layer resampling"),
    ("parent@59", 64, 0.2, "rotated layer resampling"),
    ("xform@45", 64, 0.2, "rotated layer resampling"),
    ("xform@59", 64, 0.2, "rotated layer resampling"),
    // Same font (Inter Bold) and layout; glyph rasterization differs on stems.
    ("text@15", 140, 1.5, "glyph rasterization"),
];

fn session() -> Session {
    let mut s = Session { expr: Some(Arc::new(assembly_motion_expr::Expressions)), expr_check: Some(assembly_motion_expr::check_syntax), ..Default::default() };
    crate::install(&mut s);
    s
}

fn diff(dir: &str, name: &str, s: &Session, comp: ItemId, frame: u64) -> (u8, f64, String) {
    let ae = image::open(format!("{dir}/{name}@{frame}.png")).unwrap().to_rgba8();
    let opts = assembly_motion_render::RenderOpts { scale: 1.0, ..Default::default() };
    let ours = s.render(comp, Tick::from_seconds_f64(frame as f64 / FPS), opts);
    if let Ok(dir) = std::env::var("AE_IMPORT_DUMP") {
        let px: Vec<u8> = ours.data.iter().flat_map(|p| p.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)).collect();
        image::RgbaImage::from_raw(ours.width, ours.height, px).unwrap().save(format!("{dir}/{name}@{frame}.png")).unwrap();
    }
    assert_eq!((ae.width(), ae.height()), (ours.width, ours.height), "{name}");
    let (mut max, mut sum, mut worst) = (0u8, 0u64, String::new());
    for y in 0..ae.height() {
        for x in 0..ae.width() {
            let a = ae.get_pixel(x, y).0;
            let o = ours.get(x as i64, y as i64).map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8);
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
    (max, sum as f64 / (ae.width() * ae.height() * 4) as f64, worst)
}

#[test]
fn ae_import_frames() {
    let Some(dir) = crate::ae_oracle::dir("ae-import") else { return };
    let meta: J = serde_json::from_str(&std::fs::read_to_string(format!("{dir}/ae-meta.json")).unwrap()).unwrap();
    let mut failures = vec![];
    let mut report = vec![];
    for (name, case) in meta["cases"].as_object().unwrap() {
        let dump = std::fs::read_to_string(format!("{dir}/{name}.json")).unwrap();
        let mut s = session();
        let r = crate::import_ae_dump(&mut s, &dump).unwrap_or_else(|e| panic!("{name}: {e}"));
        let comp = ItemId(r["comp"].as_u64().unwrap());
        for sk in r["skipped"].as_array().unwrap() {
            report.push(format!("{name}: skipped {} : {}", sk["where"], sk["what"]));
        }
        for f in case["frames"].as_array().unwrap() {
            let frame = f.as_u64().unwrap();
            let id = format!("{name}@{frame}");
            let (max, mean, worst) = diff(&dir, name, &s, comp, frame);
            let (tol, mtol) = KNOWN.iter().find(|k| k.0 == id).map_or((TOL, 1.0), |k| (k.1, k.2));
            let line = format!("{id}: max {max} mean {mean:.3} worst {worst}");
            report.push(line.clone());
            if max > tol || mean > mtol {
                failures.push(line);
            }
        }
    }
    println!("{}", report.join("\n"));
    assert!(failures.is_empty(), "{} frames differ from AE:\n{}", failures.len(), failures.join("\n"));
}

/// Lottie export + import of the same motion graphics compositions (LOT-*): the round trip must
/// still render like the reference motion graphics app wherever Lottie can express the feature; what it cannot is listed in the
/// exporter's warnings. Prints per frame; fails on frames not explained in `LOTTIE_KNOWN`.
#[test]
fn ae_lottie_round_trip() {
    let Some(dir) = crate::ae_oracle::dir("ae-import") else { return };
    let meta: J = serde_json::from_str(&std::fs::read_to_string(format!("{dir}/ae-meta.json")).unwrap()).unwrap();
    let mut failures = vec![];
    for (name, case) in meta["cases"].as_object().unwrap() {
        let mut s = session();
        let r = crate::import_ae_dump(&mut s, &std::fs::read_to_string(format!("{dir}/{name}.json")).unwrap()).unwrap();
        let comp = ItemId(r["comp"].as_u64().unwrap());
        let opts = assembly_motion_lottie::ExportOptions { include_expressions: true, text_as_shapes: false };
        let out = assembly_motion_lottie::export_comp(&s.project, comp, &opts, &|_| None).unwrap();
        let bytes = out.to_string_compact().into_bytes();
        if std::env::var("LOTTIE_DUMP").is_ok_and(|c| c == *name) {
            println!("{}", out.to_string_compact());
        }
        let mut l = session();
        let imp = assembly_motion_lottie::import(std::sync::Arc::make_mut(&mut l.project), &bytes, name, "", &mut |_| None).unwrap();
        println!("{name}: export warnings {:?} import warnings {:?}", out.warnings, imp.warnings);
        for f in case["frames"].as_array().unwrap() {
            let frame = f.as_u64().unwrap();
            let id = format!("{name}@{frame}");
            let (max, mean, worst) = diff(&dir, name, &l, imp.comp, frame);
            let (tol, mtol) = LOTTIE_KNOWN.iter().chain(KNOWN).find(|k| k.0 == id).map_or((TOL, 1.0), |k| (k.1, k.2));
            let line = format!("lottie {id}: max {max} mean {mean:.3} worst {worst}");
            println!("{line}");
            if max > tol || mean > mtol {
                failures.push(line);
            }
        }
    }
    assert!(failures.is_empty(), "{} Lottie round-trip frames differ from AE:\n{}", failures.len(), failures.join("\n"));
}

/// Lottie round-trip divergences: (frame, max, mean, why).
/// Both are Lottie format limits the exporter warns about, not import errors.
const LOTTIE_KNOWN: &[(&str, u8, f64, &str)] = &[
    // A layer that is a visible track matte and also has its own matte: Lottie always hides
    // matte layers ("visible track matte layer" warning).
    ("matte@0", 255, 20.0, "Lottie hides matte layers"),
    // Cameras are not exported (hidden null); the 3D plane renders through the default camera.
    ("threed@0", 255, 5.0, "no camera in Lottie"),
    ("threed@30", 255, 5.0, "no camera in Lottie"),
];

/// Real-world benchmark (not a gate): `AE_BENCH_DIR=<dir> cargo test -p assembly-motion-script
/// ae_import_bench -- --ignored --nocapture` imports every `*.json` dump under `<dir>`
/// (written by apps/editor/scripts/ae-oracle/run-bench.sh from copies of old projects) and prints
/// what came across.
#[test]
#[ignore]
fn ae_import_bench() {
    let dir = std::env::var("AE_BENCH_DIR").expect("AE_BENCH_DIR");
    let mut files: Vec<_> = walk(std::path::Path::new(&dir));
    files.sort();
    let mut kinds = std::collections::BTreeMap::<String, u64>::new();
    let mut why = std::collections::BTreeMap::<String, u64>::new();
    let (mut layers, mut built, mut placeholders, mut props, mut set) = (0, 0, 0, 0, 0);
    let (mut expr_ok, mut expr_err) = (0, 0);
    for f in files {
        let dump = std::fs::read_to_string(&f).unwrap();
        let d: J = serde_json::from_str(&dump).unwrap();
        for item in d["items"].as_array().unwrap() {
            for l in item["layers"].as_array().into_iter().flatten() {
                *kinds.entry(l["type"].as_str().unwrap_or("?").to_string()).or_default() += 1;
            }
        }
        let mut s = session();
        let r = match crate::import_ae_dump(&mut s, &dump) {
            Ok(r) => r,
            Err(e) => {
                println!("{}: FAILED {e}", f.display());
                continue;
            }
        };
        layers += r["layers"].as_u64().unwrap();
        built += r["built"].as_u64().unwrap();
        placeholders += r["placeholders"].as_u64().unwrap();
        props += r["props"].as_u64().unwrap();
        set += r["set"].as_u64().unwrap();
        for sk in r["skipped"].as_array().unwrap() {
            let w = sk["what"].as_str().unwrap();
            // Group by reason without per-layer detail (paths, numbers).
            let key = w.split(": ").next().unwrap_or(w).split(" (").next().unwrap_or(w).to_string();
            let key = if key.starts_with("footage file") { "footage file".into() } else { key };
            *why.entry(key).or_default() += 1;
            if std::env::var("AE_BENCH_VERBOSE").is_ok() {
                println!("    {} : {}", sk["where"], w);
            }
        }
        // Do the imported expressions run here? (evaluated once, mid-composition)
        for (id, item) in &s.project.items {
            let Some(c) = item.as_comp() else { continue };
            let ctx = assembly_motion_render::EvalCtx::new(&s.project, *id, c, Tick(c.duration.0 / 2));
            for l in &c.layers {
                l.props.walk("", &mut |_, p| {
                    let Some(e) = p.expr.as_ref().filter(|_| p.has_expression()) else { return };
                    let v = p.value_at(l.layer_time(ctx.time));
                    match assembly_motion_expr::evaluate(&assembly_motion_expr::Expressions, &ctx, l, p, &v, &e.text) {
                        Ok(_) => expr_ok += 1,
                        Err(err) => {
                            expr_err += 1;
                            println!("    expression error {} / {}: {err} :: {}", l.name, p.name, e.text.chars().take(120).collect::<String>());
                        }
                    }
                });
            }
        }
        println!(
            "{}: layers {} built {} placeholders {} props {}/{} skipped {}",
            f.display(),
            r["layers"],
            r["built"],
            r["placeholders"],
            r["set"],
            r["props"],
            r["skipped"].as_array().unwrap().len()
        );
    }
    println!(
        "TOTAL layers {layers} built {built} (placeholders {placeholders}) non-default props set {set}/{props}; expressions run {expr_ok}, error {expr_err}"
    );
    println!("layer kinds: {kinds:?}");
    for (k, n) in why {
        println!("  {n:5}  {k}");
    }
}

fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = vec![];
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(walk(&p));
        } else if p.extension().is_some_and(|x| x == "json") && p.file_name().is_some_and(|n| n != "summary.json") {
            out.push(p);
        }
    }
    out
}
