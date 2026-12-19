//! Packs (`workflow/pack.rs`): without one the engine is generic (bundled templates, no show guide); with one
//! installed through `APPA_PACK_DIR` its templates and show guide load. The env var is set on a child run of this
//! test binary, so nothing here changes the environment of other tests.
use assembly_engine::workflow::{graph_templates, pack, plan_request};
use assembly_engine::{FsServices, Session};
use serde_json::{Value, json};
use std::{path::PathBuf, process::Command, sync::Arc};

fn fixture_pack() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/show-pack-example")
}

/// Runs `pack_child` in a fresh copy of this binary with `APPA_PACK_DIR=dir` and `PACK_EXPECT=expect`.
fn child(dir: &std::path::Path, expect: &str) {
    let exe = std::env::current_exe().unwrap();
    let out = Command::new(exe)
        .args(["pack_child", "--exact", "--ignored", "--nocapture", "--test-threads=1"])
        .env(pack::ENV, dir)
        .env("PACK_EXPECT", expect)
        .output()
        .unwrap();
    let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success() && log.contains("1 passed"), "{expect} child failed:\n{log}");
}

#[test]
fn generic_without_a_pack_and_templates_plus_show_guide_with_one() {
    let empty = std::env::temp_dir().join(format!("appa-empty-pack-{}", std::process::id()));
    std::fs::create_dir_all(&empty).unwrap();
    child(&empty, "generic");
    child(&fixture_pack(), "pack");
    std::fs::remove_dir_all(empty).unwrap();
}

#[test]
fn pack_templates_replace_bundled_ids_and_add_new_ones() {
    let bundled = graph_templates::bundled().unwrap();
    let with = graph_templates::with_packs(&[fixture_pack()]).unwrap();
    assert_eq!(with.len(), bundled.len() + 1, "teaser replaced, northwind-cuts added");
    assert_eq!(with.iter().find(|g| g.id == "teaser").unwrap().name, "Northwind teaser");
    assert!(with.iter().any(|g| g.id == "northwind-cuts"));
    assert_eq!(bundled.iter().find(|g| g.id == "teaser").unwrap().name, "Podcast Teaser Intro");
    // A broken pack template names its file instead of loading half a catalog.
    let bad = std::env::temp_dir().join(format!("appa-bad-pack-{}", std::process::id()));
    std::fs::create_dir_all(bad.join("templates")).unwrap();
    std::fs::write(bad.join("templates/broken.json"), "{").unwrap();
    assert!(graph_templates::with_packs(std::slice::from_ref(&bad)).unwrap_err().contains("broken.json"));
    std::fs::remove_dir_all(bad).unwrap();
}

#[test]
#[ignore = "run by generic_without_a_pack_and_templates_plus_show_guide_with_one with APPA_PACK_DIR set"]
fn pack_child() {
    let Ok(expect) = std::env::var("PACK_EXPECT") else { return };
    let mut s = Session::new(Arc::new(FsServices));
    let ask = |s: &mut Session, show: &str| plan_request::prompt(s, &json!({"request":"tighten the pauses","show":show})).unwrap();
    let templates = graph_templates::catalog().unwrap();
    let teaser = templates.iter().find(|g| g.id == "teaser").unwrap().name.clone();
    let m = ask(&mut s, "Northwind");
    let text = m["prompt"].as_str().unwrap();
    if expect == "generic" {
        assert_eq!(templates.len(), graph_templates::bundled().unwrap().len());
        assert_eq!(teaser, "Podcast Teaser Intro");
        assert_eq!((m["show"].clone(), m["skills"].clone()), (Value::Null, json!(["base-playbook", "format-interview"])));
        assert!(text.contains("SHOW GUIDE: none"));
    } else {
        assert_eq!(teaser, "Northwind teaser");
        assert!(templates.iter().any(|g| g.id == "northwind-cuts"));
        assert_eq!(m["show"], "northwind");
        assert_eq!(m["skills"], json!(["base-playbook", "format-interview", "show-northwind"]));
        assert!(text.contains("SHOW GUIDE (skill show-northwind)") && text.contains("Name the source of every figure"));
        // A show the pack does not hold gets no guide.
        assert_eq!(ask(&mut s, "Other show")["show"], Value::Null);
    }
}
