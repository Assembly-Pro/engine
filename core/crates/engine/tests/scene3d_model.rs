//! A 3D model file (GLB, glTF with an external .bin, OBJ) imports as a clip, takes camera keyframes
//! and exports (`scene3d.import`, `clips/model.js`). Ignored by default: needs the
//! `appa-scene-helper` binary and a GPU (`docs/scene3d.md`).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use assembly_engine::Session;
use assembly_project::{Project, SequenceSettings};
use assembly_time::{FrameRate, Tick};
use serde_json::json;

const SIDE: usize = 48;
const FRAMES: u64 = 3;

fn dir(name: &str) -> PathBuf {
    let d = assembly_testkit::workspace_root().join("target/export-tests").join(format!("scene3d-model-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A unit cube as OBJ text.
fn obj_cube() -> String {
    let mut s = String::new();
    for x in [-0.5, 0.5] {
        for y in [-0.5, 0.5] {
            for z in [-0.5, 0.5] {
                s += &format!("v {x} {y} {z}\n");
            }
        }
    }
    // vertex index = 1 + 4x + 2y + z
    for f in ["1 3 4 2", "5 6 8 7", "1 2 6 5", "3 7 8 4", "1 5 7 3", "2 4 8 6"] {
        s += &format!("f {f}\n");
    }
    s
}

/// A glTF triangle whose positions and normals live in an external `tri data.bin` (a space in the name).
fn gltf_triangle(d: &Path) -> PathBuf {
    // positions, then normals
    let pos: [f32; 18] = [-1.0, -1.0, 0.0, 1.0, -1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0];
    std::fs::write(d.join("tri data.bin"), pos.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>()).unwrap();
    let gltf = json!({
        "asset": {"version": "2.0"}, "scene": 0, "scenes": [{"nodes": [0]}], "nodes": [{"mesh": 0}],
        "meshes": [{"primitives": [{"attributes": {"POSITION": 0, "NORMAL": 1}, "material": 0}]}],
        "materials": [{"pbrMetallicRoughness": {"baseColorFactor": [1, 0.2, 0.2, 1]}, "doubleSided": true}],
        "buffers": [{"uri": "tri%20data.bin", "byteLength": 72}],
        "bufferViews": [{"buffer": 0, "byteLength": 36}, {"buffer": 0, "byteOffset": 36, "byteLength": 36}],
        "accessors": [{"bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [-1, -1, 0], "max": [1, 1, 0]}, {"bufferView": 1, "componentType": 5126, "count": 3, "type": "VEC3"}]
    });
    let f = d.join("tri.gltf");
    std::fs::write(&f, gltf.to_string()).unwrap();
    f
}

/// Import `model` on a SIDE x SIDE sequence, key the camera orbit 0 -> 60 degrees (a flat model stays in view), export PNGs.
fn import_key_export(model: &Path, out: &Path) -> Vec<Vec<u8>> {
    let rate = FrameRate::FPS_30;
    let mut p = Project::new("scene3d model");
    let seq = p.new_sequence("s", SequenceSettings { width: SIDE as u32, height: SIDE as u32, frame_rate: rate, ..Default::default() }, 1, 0, None);
    let mut s = Session::default();
    s.project = Arc::new(p);
    s.state.active_sequence = Some(seq);
    let r = s.execute("scene3d.import", json!({"path": model.to_string_lossy(), "frames": FRAMES, "place": true})).unwrap();
    let item = r["item"].clone();
    let controls = s.execute("scene3d.reload", json!({"item": item})).unwrap()["controls"].clone();
    for c in ["model", "orbit", "elevation", "distance", "fov"] {
        assert!(controls.get(c).is_some(), "{}: control {c} in {controls}", model.display());
    }
    s.execute("scene3d.keyframe", json!({"item": item, "control": "orbit", "frame": 0, "value": 0})).unwrap();
    s.execute("scene3d.keyframe", json!({"item": item, "control": "orbit", "frame": FRAMES - 1, "value": 60})).unwrap();
    let path = out.join("Model").to_string_lossy().to_string();
    s.execute("file.exportMedia", json!({"preset": "PNG Sequence", "sequence": seq.0, "path": path, "wait": true})).unwrap();
    let events = format!("{:?}", s.drain_events());
    assert!(!events.contains("Export warning"), "{}: {events}", model.display());
    let mut files: Vec<_> = std::fs::read_dir(out).unwrap().flatten().map(|e| e.path()).filter(|f| f.extension().is_some_and(|x| x == "png")).collect();
    files.sort();
    files
        .iter()
        .map(|f| {
            let src = assembly_media::open_bytes("f.png", std::fs::read(f).unwrap().into(), &[]).unwrap();
            src.video_frame(assembly_media::FrameRequest { time: Tick::ZERO, scale: 1.0 }).unwrap().to_rgba8()
        })
        .collect()
}

/// Pixels that are not the black sequence background.
fn lit(f: &[u8]) -> usize {
    f.chunks(4).filter(|p| p[0] as u32 + p[1] as u32 + p[2] as u32 > 30).count()
}

#[test]
#[ignore = "needs the appa-scene-helper binary and a GPU"]
fn model_files_import_take_camera_keys_and_export() {
    let d = dir("files");
    let obj = d.join("cube.obj");
    std::fs::write(&obj, obj_cube()).unwrap();
    let vendor = assembly_scene::vendor_dir(&assembly_scene::helper_exe().expect("helper"));
    let glb = d.join("Avocado.glb");
    std::fs::copy(vendor.join("assets/Avocado.glb"), &glb).unwrap();
    let gltf = gltf_triangle(&d);
    for model in [&glb, &gltf, &obj] {
        let out = d.join(format!("out-{}", model.extension().unwrap().to_string_lossy()));
        std::fs::create_dir_all(&out).unwrap();
        let frames = import_key_export(model, &out);
        assert_eq!(frames.len(), FRAMES as usize, "{}", model.display());
        for f in &frames {
            assert_eq!(f.len(), SIDE * SIDE * 4);
            assert!(lit(f) > SIDE * SIDE / 50, "{}: the model is in the frame ({} lit px)", model.display(), lit(f));
        }
        assert_ne!(frames[0], frames[FRAMES as usize - 1], "{}: the camera orbits", model.display());
    }
    let _ = std::fs::remove_dir_all(&d);
}
