//! Effect plug-ins in the editing engine: install, list, use on a clip, remove, and the sandbox.
//! The plug-in registry is per process, so every test uses its own plug-in ids.

use std::path::{Path, PathBuf};

use serde_json::json;

use crate::Session;

/// A gain plug-in in WebAssembly text: multiplies RGB by `gain` (`render_body` runs first, so a
/// test can make it spin forever).
fn gain_wat(id: &str, render_body: &str) -> String {
    let manifest = format!(
        r#"{{"api":1,"id":"{id}","name":"Gain {id}","category":"Test Plug-ins","version":"1.0","params":[{{"id":"gain","name":"Gain","type":"slider","default":0.5,"min":0,"max":4}}]}}"#
    );
    let len = manifest.len();
    let escaped = manifest.replace('"', "\\\"");
    format!(
        r#"(module
  (memory (export "memory") 2)
  (data (i32.const 16) "{escaped}")
  (func (export "ec_api_version") (result i32) i32.const 1)
  (func (export "ec_manifest_ptr") (result i32) i32.const 16)
  (func (export "ec_manifest_len") (result i32) i32.const {len})
  (func (export "ec_alloc") (param $n i32) (result i32)
    (local $need i32)
    local.get $n i32.const 131071 i32.add i32.const 16 i32.shr_u memory.size i32.sub local.tee $need
    i32.const 0 i32.gt_s
    if local.get $need memory.grow drop end
    i32.const 65536)
  (func (export "ec_render") (param $px i32) (param $w i32) (param $h i32) (param $params i32) (param $np i32) (param $t f64) (param $scale f64) (result i32)
    (local $i i32) (local $end i32) (local $g f32)
    {render_body}
    local.get $params f64.load f32.demote_f64 local.set $g
    local.get $px local.set $i
    local.get $px local.get $w local.get $h i32.mul i32.const 16 i32.mul i32.add local.set $end
    block $done
      loop $l
        local.get $i local.get $end i32.ge_u br_if $done
        local.get $i local.get $i f32.load local.get $g f32.mul f32.store
        local.get $i local.get $i f32.load offset=4 local.get $g f32.mul f32.store offset=4
        local.get $i local.get $i f32.load offset=8 local.get $g f32.mul f32.store offset=8
        local.get $i i32.const 16 i32.add local.set $i
        br $l
      end
    end
    i32.const 0))"#
    )
}

/// A fresh data folder and a session that uses it.
fn session(tag: &str) -> (Session, PathBuf) {
    let dir = std::env::temp_dir().join(format!("assembly-plugins-test-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let s = Session { data_dir: Some(dir.clone()), ..Default::default() };
    (s, dir)
}

fn write(dir: &Path, name: &str, text: &str) -> String {
    let p = dir.join(name);
    std::fs::write(&p, text).unwrap();
    p.to_string_lossy().to_string()
}

/// A one-clip sequence of a grey matte: (clip id).
fn grey_clip(s: &mut Session) -> u64 {
    let item = s.execute("file.newColorMatte", json!({"color": "#808080", "width": 32, "height": 18, "seconds": 2})).unwrap()["item"].as_u64().unwrap();
    s.execute("file.newSequenceFromClip", json!({"items": [item]})).unwrap();
    s.active_sequence().unwrap().video_tracks[0].items[0].id.0
}

/// The centre pixel of the Program frame at 0.5 s (linear light).
fn centre(s: &Session) -> [f32; 4] {
    let seq = s.state.active_sequence.unwrap();
    let provider = s.media.provider(s.project.clone(), s.services.clone());
    let img = assembly_render::render_sequence(
        &s.project,
        seq,
        assembly_time::Tick(assembly_time::TICKS_PER_SECOND / 2),
        assembly_render::RenderOptions { scale: 1.0, ..Default::default() },
        &provider,
    );
    img.get(img.w / 2, img.h / 2)
}

#[test]
fn install_list_use_on_a_clip_and_remove() {
    let (mut s, dir) = session("flow");
    let src = write(&dir, "gain.wasm", &gain_wat("org.test.clipgain", ""));
    // install: checked, copied as <id>.wasm into <data>/Plug-ins, loaded
    let r = s.execute("plugins.install", json!({"path": src})).unwrap();
    let dest = dir.join("Plug-ins").join("org.test.clipgain.wasm");
    assert!(dest.is_file(), "{r}");
    assert_eq!(r["installed"]["id"], "org.test.clipgain");
    assert_eq!(r["note"], "installed and loaded");
    // list: the folder, the plug-in, its params from the manifest
    let l = s.execute("plugins.list", json!({})).unwrap();
    assert_eq!(l["folder"], json!(dir.join("Plug-ins")));
    let row = l["plugins"].as_array().unwrap().iter().find(|p| p["id"] == "org.test.clipgain").cloned().unwrap();
    assert_eq!((row["loaded"].clone(), row["params"][0]["id"].clone(), row["params"][0]["type"].clone()), (json!(true), json!("gain"), json!("slider")));
    // use: a clip effect by id (and by name), param set like any effect, rendered on the clip
    let clip = grey_clip(&mut s);
    let before = centre(&s);
    s.execute("effects.apply", json!({"clips": [clip], "effect": "org.test.clipgain"})).unwrap();
    let half = centre(&s);
    s.execute("effects.setParam", json!({"clip": clip, "effect": "org.test.clipgain", "param": "gain", "value": 0.0})).unwrap();
    let black = centre(&s);
    assert!(before[0] > 0.1 && half[0] < before[0] && half[0] > 0.01, "gain 0.5 darkens: {before:?} -> {half:?}");
    assert!(black[0] < 1e-4, "gain 0 is black: {black:?}");
    // by display name too
    assert!(s.execute("effects.apply", json!({"clips": [clip], "effect": "Gain org.test.clipgain"})).is_ok());
    // installing the same file again is a no-op
    assert_eq!(s.execute("plugins.install", json!({"path": src})).unwrap()["note"], "already installed and loaded");
    // remove by id: the file goes; the project keeps the effect
    let r = s.execute("plugins.remove", json!({"plugin": "org.test.clipgain"})).unwrap();
    assert_eq!(r["removed"], "org.test.clipgain");
    assert!(!dest.exists());
    let e = s.execute("plugins.remove", json!({"plugin": "org.test.clipgain"})).unwrap_err().to_string();
    assert!(e.contains("nothing is installed"), "{e}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn errors_explain_the_fix() {
    let (mut s, dir) = session("errors");
    let clip = grey_clip(&mut s);
    // a plug-in id that is not installed
    let e = s.execute("effects.apply", json!({"clips": [clip], "effect": "org.example.not-here"})).unwrap_err().to_string();
    assert!(e.contains("plug-in") && e.contains("assembly plugins install"), "{e}");
    // not a .wasm, missing file, broken module
    let e = s.execute("plugins.install", json!({"path": write(&dir, "x.txt", "hi")})).unwrap_err().to_string();
    assert!(e.contains("not a .wasm"), "{e}");
    let e = s.execute("plugins.install", json!({"path": dir.join("nope.wasm").to_string_lossy()})).unwrap_err().to_string();
    assert!(e.contains("cannot read"), "{e}");
    let e = s.execute("plugins.install", json!({"path": write(&dir, "junk.wasm", "not wasm")})).unwrap_err().to_string();
    assert!(e.contains("is not a working plug-in"), "{e}");
    // a broken file dropped into the folder by hand is listed with a fix, never fatal
    std::fs::create_dir_all(dir.join("Plug-ins")).unwrap();
    write(&dir.join("Plug-ins"), "broken.wasm", "garbage");
    let l = s.execute("plugins.list", json!({})).unwrap();
    assert!(l["errors"][0]["fix"].as_str().unwrap().contains("remove the file"), "{l}");
    assert!(l["plugins"].as_array().unwrap().iter().all(|p| p["file"] != json!(dir.join("Plug-ins/broken.wasm"))));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A plug-in id of dots (`..`) was accepted, a name with control characters was printed as is, and an empty or
/// damaged file was answered with a WebAssembly text parser error.
#[test]
fn odd_manifests_and_damaged_files_are_refused_or_cleaned() {
    let (mut s, dir) = session("odd");
    let e = s.execute("plugins.install", json!({"path": write(&dir, "dots.wasm", &gain_wat("..", ""))})).unwrap_err().to_string();
    assert!(e.contains("bad plug-in id `..`"), "{e}");
    for (name, bytes) in [("zero.wasm", &b""[..]), ("corrupt.wasm", &[0xffu8, 0xfe, 0x00, 0x13][..])] {
        let p = dir.join(name);
        std::fs::write(&p, bytes).unwrap();
        let e = s.execute("plugins.install", json!({"path": p.to_string_lossy()})).unwrap_err().to_string();
        assert!(e.contains("empty or damaged") && !e.contains("-->"), "{e}");
    }
    // the name holds a newline and a terminal colour code (JSON escapes inside the WAT string), and the manifest length follows
    let (wat, old) = (gain_wat("org.test.evilname", ""), "Gain org.test.evilname");
    let name = format!(r"Evil\\n\\u001b[31mRED{}", "N".repeat(500));
    let key = "(result i32) i32.const ";
    let at = wat.find(&format!("ec_manifest_len\") {key}")).unwrap() + "ec_manifest_len\") ".len() + key.len();
    let end = at + wat[at..].find(')').unwrap();
    let len = wat[at..end].parse::<usize>().unwrap() - old.len() + name.replace(r"\\", r"\").len();
    let evil = format!("{}{len}{}", &wat[..at], &wat[end..]).replace(old, &name);
    let r = s.execute("plugins.install", json!({"path": write(&dir, "evil.wasm", &evil)})).unwrap();
    let name = r["installed"]["name"].as_str().unwrap();
    assert!(!name.chars().any(char::is_control) && name.chars().count() < 120 && name.starts_with("Evil"), "{name:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn installed_plugins_load_at_start_and_missing_ones_are_named() {
    let (mut s, dir) = session("startup");
    let folder = dir.join("Plug-ins");
    std::fs::create_dir_all(&folder).unwrap();
    write(&folder, "a.wasm", &gain_wat("org.test.startgain", ""));
    write(&folder, "bad.wasm", "garbage");
    let r = crate::plugins::load_installed(&folder);
    assert_eq!(r["loaded"], json!(["org.test.startgain"]));
    assert_eq!(r["errors"].as_array().unwrap().len(), 1);
    assert_eq!(crate::plugins::load_installed(&folder)["skipped"], "already loaded", "once per process");
    let clip = grey_clip(&mut s);
    s.execute("effects.apply", json!({"clips": [clip], "effect": "org.test.startgain"})).unwrap();
    // a project effect naming a plug-in this machine doesn't have: kept, renders unchanged, listed
    let before = centre(&s);
    let q = s.state.active_sequence.unwrap();
    let mut e = assembly_project::find_effect("org.test.startgain").unwrap().instance();
    e.effect = "org.other.film-look".into();
    std::sync::Arc::make_mut(&mut s.project).sequence_mut(q).unwrap().video_tracks[0].items[0].effects.push(e);
    assert_eq!(centre(&s), before, "a missing plug-in renders as no change");
    let l = s.execute("plugins.list", json!({})).unwrap();
    assert_eq!(l["missing"], json!(["org.other.film-look"]));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_sandbox_holds_on_clips() {
    let (mut s, dir) = session("sandbox");
    // files, network, clock: any import is refused at install, nothing is copied
    for (m, f) in
        [("wasi_snapshot_preview1", "path_open"), ("wasi_snapshot_preview1", "sock_open"), ("wasi_snapshot_preview1", "clock_time_get"), ("env", "now")]
    {
        let wat = format!(r#"(module (import "{m}" "{f}" (func)) (memory (export "memory") 1))"#);
        let e = s.execute("plugins.install", json!({"path": write(&dir, "imp.wasm", &wat)})).unwrap_err().to_string();
        assert!(e.contains("can't import") && e.contains(f), "{m}.{f}: {e}");
    }
    assert!(!dir.join("Plug-ins").join("imp.wasm").exists());
    // memory: more than 1 GiB up front never starts
    let big = gain_wat("org.test.biggain", "").replace("(memory (export \"memory\") 2)", "(memory (export \"memory\") 20000)");
    assert!(s.execute("plugins.install", json!({"path": write(&dir, "big.wasm", &big)})).unwrap_err().to_string().contains("instantiation"));
    // fuel: a plug-in that loops forever on a clip stops, and the frame comes back unchanged
    let spin = write(&dir, "spin.wasm", &gain_wat("org.test.spingain", "(loop $spin br $spin)"));
    s.execute("plugins.install", json!({"path": spin})).unwrap();
    let clip = grey_clip(&mut s);
    let before = centre(&s);
    s.execute("effects.apply", json!({"clips": [clip], "effect": "org.test.spingain"})).unwrap();
    let t0 = std::time::Instant::now();
    assert_eq!(centre(&s), before, "out of fuel leaves the frame");
    assert!(t0.elapsed().as_secs() < 60, "and finishes");
    let _ = std::fs::remove_dir_all(&dir);
}
