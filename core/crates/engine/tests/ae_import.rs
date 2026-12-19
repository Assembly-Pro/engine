//! "Send to Assembly Pro": motion graphics composition dumps (`crates/script/tests/fixtures/ae-import`
//! in the private appa-ae-oracle checkout, written by apps/editor/scripts/ae-oracle/run-export.sh)
//! imported through `podcast.graphic.importAE` become editable native graphics whose preview
//! frames match the reference motion graphics app' own frames.
use assembly_engine::Session;
use assembly_media::FrameRequest;
use assembly_project::ItemId;
use assembly_time::Tick;
use serde_json::json;

/// The reference motion graphics app dumps and frames: `APPA_AE_ORACLE_DIR` (default `appa-ae-oracle` next to this checkout,
/// i.e. `apps/editor/vendor/appa-ae-oracle`). `None` after a one-line skip notice when missing;
/// written straight to stderr so `cargo test` shows it without `--nocapture`.
fn oracle_dir() -> Option<String> {
    use std::io::Write;
    let root = std::env::var_os("APPA_AE_ORACLE_DIR")
        .map_or_else(|| std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../appa-ae-oracle"), std::path::PathBuf::from);
    let dir = root.join("crates/script/tests/fixtures/ae-import");
    if dir.is_dir() {
        return Some(dir.to_string_lossy().into_owned());
    }
    let _ = writeln!(std::io::stderr(), "SKIP AE oracle test (ae-import): {} not found; clone appa-ae-oracle there or set APPA_AE_ORACLE_DIR", dir.display());
    None
}

fn import(dir: &str, case: &str) -> (Session, ItemId, serde_json::Value) {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":160,"height":90,"fps":30})).unwrap();
    let r = s.execute("podcast.graphic.importAE", json!({"path": format!("{dir}/{case}.json"), "time": 0})).unwrap();
    (s, ItemId(r["item"].as_u64().unwrap()), r["aeImport"].clone())
}

/// (max, mean) |APPA preview - the reference motion graphics app| over RGB in 8-bit levels. The reference motion graphics app's PNG is premultiplied on a
/// transparent background; the preview frame is straight alpha, so it is premultiplied first.
fn diff(dir: &str, s: &Session, item: ItemId, case: &str, frame: u64) -> (u8, f64) {
    let ae = image::open(format!("{dir}/{case}@{frame}.png")).unwrap().to_rgba8();
    let ours = s.source(item).unwrap().video_frame(FrameRequest::full(Tick::from_seconds_f64(frame as f64 / 30.0))).unwrap().to_rgba8();
    if let Ok(dir) = std::env::var("AE_IMPORT_DUMP") {
        image::RgbaImage::from_raw(160, 90, ours.clone()).unwrap().save(format!("{dir}/appa-{case}@{frame}.png")).unwrap();
    }
    let (mut max, mut sum) = (0u8, 0u64);
    for (i, a) in ae.pixels().enumerate() {
        for c in 0..3 {
            let o = (ours[i * 4 + c] as f64 * ours[i * 4 + 3] as f64 / 255.0).round() as u8;
            let d = a.0[c].abs_diff(o);
            max = max.max(d);
            sum += d as u64;
        }
    }
    (max, sum as f64 / (ae.len() as f64 * 0.75))
}

#[test]
fn ae_dump_imports_as_editable_graphic_matching_ae() {
    let Some(dir) = oracle_dir() else { return };
    for (case, frames) in [("expr", &[0u64, 30][..]), ("masks", &[15]), ("precomp", &[20, 45]), ("shapes", &[30]), ("matte", &[0])] {
        let (s, item, report) = import(&dir, case);
        assert_eq!(report["skipped"].as_array().unwrap().len(), 0, "{case}: {report}");
        assert_eq!(report["layers"], report["built"], "{case}");
        for &f in frames {
            let (max, mean) = diff(&dir, &s, item, case, f);
            assert!(max <= 40 && mean <= 1.0, "{case}@{f}: max {max} mean {mean:.3}");
        }
    }
}

#[test]
fn imported_ae_layers_stay_editable_and_undoable() {
    let Some(dir) = oracle_dir() else { return };
    let (mut s, item, _) = import(&dir, "parent");
    let before = s.project.podcast_graphics[&item].project.clone();
    s.execute("podcast.graphic.command", json!({"item":item.0,"commands":[{"id":"layer.rename","params":{"layer":"#1","name":"Renamed"}}]})).unwrap();
    assert_ne!(s.project.podcast_graphics[&item].project, before);
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(s.project.podcast_graphics[&item].project, before);
}

#[test]
fn rejects_non_dumps() {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width":160,"height":90,"fps":30})).unwrap();
    assert!(s.execute("podcast.graphic.importAE", json!({"dump": {"format": "lottie"}})).is_err());
    assert!(s.execute("podcast.graphic.importAE", json!({"dump": "not json"})).is_err());
    assert!(s.execute("podcast.graphic.importAE", json!({})).is_err());
}

/// The same motion graphics compositions exported to Lottie by the motion engine and imported through
/// `podcast.graphic.importLottie` still match the reference motion graphics app's frames (features Lottie carries; a visible matte layer and cameras are
/// Lottie format limits, see the motion engine's tests_ae_import LOTTIE_KNOWN).
#[test]
fn lottie_import_matches_ae_frames() {
    let Some(dir) = oracle_dir() else { return };
    for (case, frames) in [("xform", &[25u64][..]), ("shapes", &[30]), ("masks", &[15]), ("expr", &[30]), ("precomp", &[45])] {
        let mut work = assembly_motion_engine::Session::new();
        work.expr = Some(std::sync::Arc::new(assembly_motion_expr::Expressions));
        let r = assembly_motion_script::import_ae_dump(&mut work, &std::fs::read_to_string(format!("{dir}/{case}.json")).unwrap()).unwrap();
        let comp = assembly_motion_engine::project::ItemId(r["comp"].as_u64().unwrap());
        let opts = assembly_motion_lottie::ExportOptions { include_expressions: true, text_as_shapes: false };
        let lottie = assembly_motion_lottie::export_comp(&work.project, comp, &opts, &|_| None).unwrap().to_string_compact();
        let mut s = Session::default();
        s.execute("file.newSequence", json!({"width":160,"height":90,"fps":30})).unwrap();
        let out = s.execute("podcast.graphic.importLottie", json!({"lottie": lottie, "time": 0})).unwrap();
        let item = ItemId(out["item"].as_u64().unwrap());
        for &f in frames {
            let (max, mean) = diff(&dir, &s, item, case, f);
            assert!(max <= 64 && mean <= 1.0, "lottie {case}@{f}: max {max} mean {mean:.3}");
        }
    }
}
