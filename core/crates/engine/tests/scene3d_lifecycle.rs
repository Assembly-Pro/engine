//! 3D scene helpers stop when their item is deleted or the project is closed, against a fake
//! `appa-scene-helper` (a shell script that speaks the handshake, loads anything and fails every
//! frame with a script error, so the helper stays up), so this runs without a GPU.
#![cfg(unix)]

use std::path::PathBuf;
use std::sync::Arc;

use assembly_engine::Session;
use assembly_project::{ItemId, ItemKind, Label, Scene3d, SceneSource};
use assembly_time::{FrameRate, Tick};
use serde_json::json;

const FAKE: &str = r#"#!/bin/sh
echo $$ >> "$(dirname "$0")/spawns"
while read -r line; do
  case "$line" in
    *'"op":"hello"'*) echo '{"error":null,"width":0,"height":0,"engine_ms":0,"protocol":PROTOCOL,"version":"fake"}' ;;
    *'"op":"load"'*) echo '{"error":null,"width":0,"height":0,"engine_ms":0}' ;;
    *) echo '{"error":"fake script error","width":0,"height":0,"engine_ms":0}' ;;
  esac
done
"#;

/// The fake helper's spawn log inside the child run (`APPA_FAKE_SCENE_HELPER` set). Otherwise
/// installs it, re-runs test `name` in a child process with `APPA_SCENE_HELPER` pointing at it
/// (setting it here would need `unsafe`), checks that passed, and returns None. A real helper in
/// the caller's `APPA_SCENE_HELPER` (env.sh exports one) is ignored, not mistaken for the fake.
fn fake_helper(name: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    if let Some(exe) = std::env::var_os("APPA_FAKE_SCENE_HELPER") {
        return Some(PathBuf::from(exe).with_file_name("spawns"));
    }
    let dir = std::env::temp_dir().join(format!("appa-fake-scene-helper-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let exe = dir.join("appa-scene-helper");
    // The handshake must speak the app's protocol (it is bumped as the helper grows).
    std::fs::write(&exe, FAKE.replace("PROTOCOL", &assembly_scene::PROTOCOL.to_string())).unwrap();
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture", "--test-threads=1"])
        .env("APPA_SCENE_HELPER", &exe)
        .env("APPA_FAKE_SCENE_HELPER", &exe)
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    None
}

fn alive(pid: u32) -> bool {
    std::process::Command::new("kill").args(["-0", &pid.to_string()]).status().unwrap().success()
}

fn pids(log: &PathBuf) -> Vec<u32> {
    std::fs::read_to_string(log).unwrap_or_default().lines().filter_map(|l| l.trim().parse().ok()).collect()
}

/// A 3D scene item in `s` with a running helper; returns the item and the helper's pid.
fn scene_with_helper(s: &mut Session) -> (ItemId, u32) {
    let scene = Scene3d::new(SceneSource::Embedded { code: "export function render() {}".into() }, String::new(), 32, 32, FrameRate::FPS_30, 30);
    let item = Arc::make_mut(&mut s.project).add_item("Scene", Label::Violet, ItemKind::Scene3d(Box::new(scene.clone())), None);
    assembly_render::scene3d::frame(item, &scene, Tick::ZERO);
    let pid = assembly_render::scene3d::helper_pid(item).expect("a helper serves the scene");
    assert!(alive(pid));
    (item, pid)
}

#[test]
fn deleting_the_scene_or_closing_the_project_stops_its_helpers() {
    let Some(log) = fake_helper("deleting_the_scene_or_closing_the_project_stops_its_helpers") else { return };
    let mut s = Session::default();

    let (item, pid) = scene_with_helper(&mut s);
    s.state.project_selection = vec![item];
    s.execute("project.delete", json!({"items": [item.0]})).unwrap();
    assert!(!alive(pid), "deleting the item stops its helper");

    // V1 removed the 3D editing mode and its outline helper (`scene3d.outline` is gone, see
    // `object_editing_commands_are_gone`), so each scene runs exactly one helper.
    let (_, pid) = scene_with_helper(&mut s);
    let all = pids(&log);
    assert_eq!(all.len(), 2, "the deleted scene's helper and this scene's: {all:?}");
    s.execute("file.closeProject", json!({"force": true})).unwrap();
    assert!(!alive(pid), "closing the project stops the clip's helper");
    assert!(all.iter().all(|p| !alive(*p)), "no helper outlives the project: {all:?}");
}
