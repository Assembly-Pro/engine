//! Step 1 end-to-end: clips/step1-e2e.js (glTF + HDR environment + 3D text + video card) rendered
//! through the helper process with an introspection color override and a keyframed camera.
//! Checks determinism (order, repeats, fresh helper) and measures engine vs transport ms/frame at
//! 1080p. Writes the key frames and a contact sheet to spike-out/. Needs a GPU:
//! `cargo test --release --test step1_e2e -- --ignored --nocapture`

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use appa_script_engine::scene_helper::{HelperConfig, RawVideo, SceneHelper, SceneLoad};
use appa_script_engine::{Engine, EngineConfig, Frame, ObjectKind, Overrides, VideoSource};

const W: u32 = 1920;
const H: u32 = 1080;
const DURATION: u32 = 120;
const KEY_FRAMES: [u32; 4] = [0, 30, 60, 119];
const VW: u32 = 320;
const VH: u32 = 180;

fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// One assets folder holding the model, the HDR and the font, plus a raw RGBA video file:
/// a hue that drifts per frame and a white bar that moves 2 px per frame.
fn fixtures() -> (PathBuf, PathBuf) {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("step1-e2e");
    let assets = root.join("assets");
    std::fs::create_dir_all(&assets).expect("fixture dir");
    for src in ["vendor/assets/Avocado.glb", "tests/assets/hdri/studio_small_09_1k.hdr", "tests/assets/fonts/helvetiker_regular.typeface.json"] {
        let src = crate_dir().join(src);
        let name = src.file_name().expect("file name");
        std::fs::copy(&src, assets.join(name)).expect("copy fixture");
    }
    let mut video = Vec::with_capacity((VW * VH * 4 * DURATION) as usize);
    for f in 0..DURATION {
        for y in 0..VH {
            for x in 0..VW {
                let bar = x.abs_diff(f * 2 + 40) < 4;
                let px = if bar { [255, 255, 255, 255] } else { [(x * 255 / VW) as u8, (f * 2) as u8, (y * 255 / VH) as u8, 255] };
                video.extend_from_slice(&px);
            }
        }
    }
    let video_path = root.join("clip.rgba");
    std::fs::write(&video_path, &video).expect("write video");
    (assets, video_path)
}

fn scene(assets: &Path, video: &Path, overrides: Option<Overrides>) -> SceneLoad {
    SceneLoad {
        script: crate_dir().join("clips/step1-e2e.js"),
        assets_dir: assets.to_path_buf(),
        vendor_dir: crate_dir().join("vendor"),
        controls_json: "{}".into(),
        fps: 30,
        duration_frames: DURATION,
        seed: 7,
        width: W,
        height: H,
        frame_limit_ms: 5000,
        setup_limit_ms: 30_000,
        overrides,
        videos: vec![RawVideo { name: "clip".into(), path: video.to_path_buf(), width: VW, height: VH }],
        page: None,
    }
}

fn helper() -> SceneHelper {
    SceneHelper::start(HelperConfig {
        exe: PathBuf::from(env!("CARGO_BIN_EXE_appa-scene-helper")),
        frame_timeout: Duration::from_secs(10),
        load_timeout: Duration::from_secs(60),
    })
    .expect("helper starts")
}

/// Object ids come from the outline (scene paths, stable across loads).
fn overrides(assets: &Path, video: &Path) -> Overrides {
    let mut engine = Engine::new(EngineConfig {
        width: 192,
        height: 108,
        fps: 30,
        duration_frames: DURATION,
        seed: 7,
        assets_dir: assets.to_path_buf(),
        vendor_dir: crate_dir().join("vendor"),
        frame_limit: Duration::from_secs(5),
        setup_limit: Duration::from_secs(30),
    })
    .expect("engine");
    let size = (VW * VH * 4) as usize;
    let bytes = std::fs::read(video).expect("video");
    let read = move |n: u32, out: &mut [u8]| {
        let at = (n.min(DURATION - 1) as usize) * size;
        out.copy_from_slice(bytes.get(at..at + size).ok_or("short video")?);
        Ok(())
    };
    engine.add_video("clip", VideoSource { width: VW, height: VH, read: Box::new(read) }).expect("video");
    engine.load(&crate_dir().join("clips/step1-e2e.js"), "{}").expect("load");
    let outline = engine.scene_outline(0).expect("outline");
    let id =
        |pred: &dyn Fn(&appa_script_engine::SceneObject) -> bool| outline.objects.iter().find(|o| pred(o)).map(|o| o.id.clone()).expect("object in outline");
    let mesh = id(&|o| o.kind == ObjectKind::Mesh && o.parent.is_some() && o.name != "title" && o.name != "card");
    let camera = id(&|o| o.name == "shot");
    let json = format!(
        r##"{{"overrides":[
          {{"id":"{mesh}","property":"material.color","value":"#ff5a36"}},
          {{"id":"{camera}","property":"position","keys":[[0,[-2.5,0.6,5.5]],[119,[2.5,1.4,4.0]]],"ease":"ease_in_out"}},
          {{"id":"{camera}","property":"camera.target","value":[0,0.2,0]}},
          {{"id":"{camera}","property":"camera.fov","keys":[[0,45],[119,32]]}}
        ]}}"##
    );
    Overrides::from_json(&json).expect("overrides")
}

fn render(h: &mut SceneHelper, n: u32) -> Frame {
    h.frame(n, W, H).unwrap_or_else(|e| panic!("frame {n}: {e}"))
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v.get(v.len() / 2).copied().unwrap_or(0.0)
}

#[test]
#[ignore = "end-to-end benchmark at 1080p; needs a GPU"]
fn step1_end_to_end() {
    let (assets, video) = fixtures();
    let ov = overrides(&assets, &video);

    // Steady state over the whole clip, in order: engine time vs transport (wall - engine).
    let mut h = helper();
    let t = Instant::now();
    h.load(scene(&assets, &video, Some(ov.clone()))).expect("load");
    let load_ms = t.elapsed().as_secs_f64() * 1000.0;
    let (mut engine, mut wall, mut keys) = (Vec::new(), Vec::new(), Vec::new());
    for n in 0..DURATION {
        let t = Instant::now();
        let f = render(&mut h, n);
        let w = t.elapsed().as_secs_f64() * 1000.0;
        if n > 0 {
            wall.push(w);
            engine.push(h.last_engine_ms());
        }
        if KEY_FRAMES.contains(&n) {
            keys.push(f.rgba);
        }
    }
    let transport: Vec<f64> = wall.iter().zip(&engine).map(|(w, e)| w - e).collect();
    println!(
        "1080p, frames 1-119: load {load_ms:.0} ms; median wall {:.2} ms, engine {:.2} ms, transport {:.2} ms (mean wall {:.2})",
        median(wall.clone()),
        median(engine),
        median(transport),
        wall.iter().sum::<f64>() / wall.len() as f64
    );

    // Same helper, reversed order with repeats.
    for (i, &n) in KEY_FRAMES.iter().enumerate().rev() {
        assert!(render(&mut h, n).rgba == keys[i], "frame {n} differs when rendered out of order");
    }
    assert!(render(&mut h, 60).rgba == keys[2], "frame 60 differs on repeat");

    // A fresh helper process, out of order.
    let mut fresh = helper();
    fresh.load(scene(&assets, &video, Some(ov))).expect("load fresh");
    for &i in &[2usize, 0, 3, 1] {
        assert!(render(&mut fresh, KEY_FRAMES[i]).rgba == keys[i], "frame {} differs in a fresh helper", KEY_FRAMES[i]);
    }

    // The overrides and the video both change the picture.
    let mut plain = helper();
    plain.load(scene(&assets, &video, None)).expect("load plain");
    assert!(render(&mut plain, 60).rgba != keys[2], "overrides had no effect");
    assert!(keys[1] != keys[2], "frames 30 and 60 are identical");

    // Key frames + contact sheet (2x2 at half size) to spike-out/.
    let out = crate_dir().join("../../spike-out/step1");
    std::fs::create_dir_all(&out).expect("out dir");
    let mut sheet = image::RgbaImage::new(W, H);
    for (i, (rgba, n)) in keys.into_iter().zip(KEY_FRAMES).enumerate() {
        let img = image::RgbaImage::from_raw(W, H, rgba).expect("frame image");
        img.save(out.join(format!("e2e-frame-{n:03}.png"))).expect("save frame");
        let half = image::imageops::resize(&img, W / 2, H / 2, image::imageops::FilterType::Triangle);
        image::imageops::overlay(&mut sheet, &half, i64::from((i as u32 % 2) * W / 2), i64::from((i as u32 / 2) * H / 2));
    }
    sheet.save(crate_dir().join("../../spike-out/step1-contact.png")).expect("save sheet");
}
