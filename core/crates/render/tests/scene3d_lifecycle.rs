//! Crash loops and helper lifetime, against a fake `appa-scene-helper` (a shell script that speaks
//! the handshake, logs each spawn, exits on a `crash.js` load or an odd frame, and draws even
//! frames), so this runs without a GPU.
#![cfg(unix)]

use std::path::PathBuf;
use std::time::Duration;

use assembly_project::{ItemKind, Label, Project, Scene3d, SceneSource, SequenceSettings, TrackKind};
use assembly_render::scene3d;
use assembly_time::{FrameRate, Tick, TimeRange};

const FAKE: &str = r#"#!/bin/sh
echo $$ >> "$(dirname "$0")/spawns"
while read -r line; do
  case "$line" in
    *'"op":"hello"'*) echo '{"error":null,"width":0,"height":0,"engine_ms":0,"protocol":1,"version":"fake"}' ;;
    *crash.js*) exit 1 ;;
    *'"op":"load"'*) echo '{"error":null,"width":0,"height":0,"engine_ms":0}' ;;
    *'"op":"frame","n":'*[13579]',"width"'*) exit 1 ;;
    *'"op":"frame"'*) head -c 4096 /dev/zero > "$1"; echo '{"error":null,"width":32,"height":32,"engine_ms":0}' ;;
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
    std::fs::write(&exe, FAKE).unwrap();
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

/// A one-clip project (32x32, 300 frames) playing script `name` from the fake helper's folder.
fn crash_scene(log: &std::path::Path, name: &str) -> (Project, assembly_project::ItemId, assembly_project::ItemId, Scene3d) {
    let rate = FrameRate::FPS_30;
    let js = log.with_file_name(name);
    std::fs::write(&js, "export function render() {}").unwrap();
    let scene = Scene3d::new(SceneSource::File { path: js.to_string_lossy().into() }, String::new(), 32, 32, rate, 300);
    let mut p = Project::new("crash loop");
    let seq = p.new_sequence("s", SequenceSettings { width: 32, height: 32, frame_rate: rate, ..Default::default() }, 1, 0, None);
    let item = p.add_item("Crash", Label::Violet, ItemKind::Scene3d(Box::new(scene.clone())), None);
    let clip = p.make_track_item(item, TrackKind::Video, Tick::ZERO, TimeRange::new(Tick::ZERO, rate.tick_of(300)), rate).unwrap();
    p.sequence_mut(seq).unwrap().video_tracks[0].items.push(clip);
    (p, seq, item, scene)
}

fn spawns(log: &PathBuf) -> usize {
    std::fs::read_to_string(log).map(|s| s.lines().count()).unwrap_or(0)
}

#[test]
fn a_script_that_kills_the_helper_stops_respawning_it() {
    let Some(log) = fake_helper("a_script_that_kills_the_helper_stops_respawning_it") else { return };
    let rate = FrameRate::FPS_30;
    let js = log.with_file_name("crash.js");
    std::fs::write(&js, "export function render() {}").unwrap();
    let scene = Scene3d::new(SceneSource::File { path: js.to_string_lossy().into() }, String::new(), 32, 32, rate, 300);
    let mut p = Project::new("crash loop");
    let seq = p.new_sequence("s", SequenceSettings { width: 32, height: 32, frame_rate: rate, ..Default::default() }, 1, 0, None);
    let item = p.add_item("Crash", Label::Violet, ItemKind::Scene3d(Box::new(scene.clone())), None);
    let clip = p.make_track_item(item, TrackKind::Video, Tick::ZERO, TimeRange::new(Tick::ZERO, rate.tick_of(300)), rate).unwrap();
    p.sequence_mut(seq).unwrap().video_tracks[0].items.push(clip);
    // Playback: every frame is a new frame. Before the circuit breaker this spawned 2 helpers
    // per frame, forever.
    for n in 0..60 {
        scene3d::frame(item, &scene, rate.tick_of(n));
    }
    assert!(spawns(&log) <= 2, "{} helpers for 60 frames", spawns(&log));
    // Keep playing for a while (past the backoff): the breaker trips and stays tripped.
    for n in 60..120 {
        scene3d::frame(item, &scene, rate.tick_of(n));
        std::thread::sleep(Duration::from_millis(100));
    }
    let after = spawns(&log);
    assert!(after <= 4, "{after} helpers");
    let warnings = scene3d::export_warnings(&p, seq);
    assert!(warnings.len() == 1 && warnings[0].contains("3D helper keeps crashing: "), "{warnings:?}");
    // Reload re-arms it: one more try.
    scene3d::reset(item);
    scene3d::frame(item, &scene, rate.tick_of(0));
    assert!(spawns(&log) > after, "Reload tries again");
}

/// Round 3 (re-review: breaker race): preview workers queued on one clip each read the breaker
/// before the first one failed. They now read it again once they hold the clip's helper, so a
/// crashing script spawns 2 helpers (start + the fast retry), not 2 per worker.
#[test]
fn workers_queued_on_a_crashing_clip_do_not_each_respawn_it() {
    let Some(log) = fake_helper("workers_queued_on_a_crashing_clip_do_not_each_respawn_it") else { return };
    let (_, _, item, scene) = crash_scene(&log, "crash.js");
    let go = std::sync::Arc::new(std::sync::Barrier::new(8));
    let workers: Vec<_> = (0..8)
        .map(|n| {
            let (go, scene) = (go.clone(), scene.clone());
            std::thread::spawn(move || {
                go.wait();
                scene3d::frame(item, &scene, FrameRate::FPS_30.tick_of(n));
            })
        })
        .collect();
    for w in workers {
        w.join().unwrap();
    }
    assert!(spawns(&log) <= 2, "{} helpers for 8 workers", spawns(&log));
}

/// Round 3 (re-review: intermittent crash): a script that kills the helper on odd frames only.
/// A good frame cleared the breaker, so playback respawned helpers forever (2 per second). Now a
/// success clears it only a while after the last failure, and the breaker trips.
#[test]
fn a_script_that_kills_the_helper_every_other_frame_stops_respawning_it() {
    let Some(log) = fake_helper("a_script_that_kills_the_helper_every_other_frame_stops_respawning_it") else { return };
    let (p, seq, item, scene) = crash_scene(&log, "flaky.js");
    // an even and an odd frame per tick, so a good frame always follows a backoff
    for n in 0..70 {
        scene3d::frame(item, &scene, FrameRate::FPS_30.tick_of(2 * n));
        scene3d::frame(item, &scene, FrameRate::FPS_30.tick_of(2 * n + 1));
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(spawns(&log) <= 5, "{} helpers in 7 s", spawns(&log));
    let warnings = scene3d::export_warnings(&p, seq);
    assert!(warnings.len() == 1 && warnings[0].contains("3D helper keeps crashing: "), "{warnings:?}");
}
