//! Sandboxed asset loading: textured glTF/GLB, standalone textures, HDR/EXR environments,
//! 3D text from typeface JSON and TTF, cube maps, page-style URLs, `<video>` footage, and denied
//! path escapes. Needs a GPU (Metal here).

use std::path::PathBuf;
use std::time::Duration;

use appa_script_engine::{Engine, EngineConfig, Frame, VideoSource};

const SIZE: u32 = 128;

fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn engine(assets: &str) -> Engine {
    let cfg = EngineConfig {
        width: SIZE,
        height: SIZE,
        fps: 30,
        duration_frames: 1000,
        seed: 1,
        assets_dir: crate_dir().join(assets),
        vendor_dir: crate_dir().join("vendor"),
        frame_limit: Duration::from_secs(10),
        setup_limit: Duration::from_secs(60),
    };
    Engine::new(cfg).expect("engine starts")
}

fn load(assets: &str, script: &str, controls: &str) -> Result<Engine, String> {
    let mut e = engine(assets);
    e.load(&crate_dir().join("tests/scripts").join(script), controls)?;
    Ok(e)
}

fn render(assets: &str, script: &str, controls: &str) -> Frame {
    let mut e = load(assets, script, controls).expect("setup succeeds");
    e.render(0).expect("frame 0 renders")
}

fn px(f: &Frame, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * f.width + x) * 4) as usize;
    [f.rgba[i], f.rgba[i + 1], f.rgba[i + 2], f.rgba[i + 3]]
}

fn opaque_fraction(f: &Frame) -> f64 {
    let n = f.rgba.chunks_exact(4).filter(|p| p[3] > 0).count();
    n as f64 / (f.width * f.height) as f64
}

/// Top-left red, top-right green, bottom-left blue, bottom-right white (the checker fixture).
fn assert_quadrants(f: &Frame, what: &str) {
    let (a, b) = (SIZE / 4, SIZE * 3 / 4);
    let near = |p: [u8; 4], want: [u8; 3]| p[3] == 255 && p.iter().zip(want).all(|(c, w)| c.abs_diff(w) < 24);
    assert!(near(px(f, a, a), [255, 0, 0]), "{what}: top-left {:?}", px(f, a, a));
    assert!(near(px(f, b, a), [0, 255, 0]), "{what}: top-right {:?}", px(f, b, a));
    assert!(near(px(f, a, b), [0, 0, 255]), "{what}: bottom-left {:?}", px(f, a, b));
    assert!(near(px(f, b, b), [255, 255, 255]), "{what}: bottom-right {:?}", px(f, b, b));
}

#[test]
fn gltf_with_external_texture_and_data_buffer() {
    let f = render("tests/assets", "gltf.js", r#"{"model":"models/quad.gltf"}"#);
    assert_quadrants(&f, "quad.gltf");
}

#[test]
fn glb_with_embedded_textures() {
    let f = render("vendor/assets", "gltf.js", r#"{"model":"Avocado.glb","fit":true}"#);
    assert!(opaque_fraction(&f) > 0.05, "avocado covers {:.3}", opaque_fraction(&f));
    // The base colour texture is green/brown; an untextured model would be grey.
    let green = f.rgba.chunks_exact(4).filter(|p| p[3] == 255 && p[1] as i32 > p[2] as i32 + 30).count();
    assert!(green > 100, "only {green} green pixels: texture missing?");
}

#[test]
fn standalone_textures_png_jpeg_webp() {
    for url in ["textures/checker.png", "textures/checker.jpg", "textures/checker.webp"] {
        for loader in ["texture", "bitmap"] {
            let f = render("tests/assets", "texture.js", &format!(r#"{{"url":"{url}","loader":"{loader}"}}"#));
            assert_quadrants(&f, &format!("{url} via {loader}"));
        }
    }
}

fn center_luma(f: &Frame) -> u32 {
    let p = px(f, SIZE / 2, SIZE / 2);
    assert_eq!(p[3], 255, "sphere not drawn");
    (p[0] as u32 + p[1] as u32 + p[2] as u32) / 3
}

#[test]
fn hdr_and_exr_environment_light_the_scene() {
    let dark = render("tests/assets", "env.js", r#"{"loader":"none"}"#);
    assert!(center_luma(&dark) < 5, "unlit sphere should be black, got {}", center_luma(&dark));
    for (loader, url) in [("hdr", "hdri/studio_small_09_1k.hdr"), ("rgbe", "hdri/studio_small_09_1k.hdr"), ("exr", "hdri/studio_small_09_1k.exr")] {
        let f = render("tests/assets", "env.js", &format!(r#"{{"loader":"{loader}","url":"{url}"}}"#));
        assert!(center_luma(&f) > 30, "{loader}: sphere not lit by environment ({})", center_luma(&f));
    }
}

#[test]
fn text_from_typeface_json_and_ttf() {
    for font in ["fonts/helvetiker_regular.typeface.json", "fonts/kenpixel.ttf"] {
        let f = render("tests/assets", "text.js", &format!(r#"{{"font":"{font}"}}"#));
        let cover = opaque_fraction(&f);
        assert!(cover > 0.05 && cover < 0.9, "{font}: text covers {cover:.3}");
    }
}

#[test]
fn path_escapes_are_denied() {
    let cases = [
        ("fetch", "../../Cargo.toml", "paths must stay inside"),
        ("fetch", "models/../../../Cargo.toml", "paths must stay inside"),
        ("fetch", "%2E%2E/%2E%2E/Cargo.toml", "paths must stay inside"),
        ("fetch", "/etc/hosts", "absolute paths are blocked"),
        ("fetch", "file:///etc/hosts", "file URLs must point inside"),
        ("fetch", "https://example.com/a.png", "no network in Assembly Pro code; copy the file into the project"),
        ("fetch", "//example.com/a.png", "no network in Assembly Pro code"),
        ("gltf", "../../Cargo.toml", "paths must stay inside"),
        ("gltf", "http://example.com/m.glb", "no network in Assembly Pro code"),
        ("texture", "../../Cargo.toml", "paths must stay inside"),
        ("texture", "https://example.com/a.png", "no network in Assembly Pro code"),
        ("image", "../../Cargo.toml", "paths must stay inside"),
        ("meta", "../../Cargo.toml", "file URLs must point inside"),
        ("video", "https://example.com/v.mp4", "no network in Assembly Pro code"),
    ];
    for (via, url, why) in cases {
        let controls = format!(r#"{{"via":"{via}","url":"{url}"}}"#);
        let err = load("tests/assets", "probe.js", &controls).err().unwrap_or_default();
        assert!(err.contains("asset access denied") && err.contains(why), "{via} {url}: {err}");
    }
}

/// Browser-style URLs that name a project file: `./`, `/assets/`, a file next to the script
/// (tests/scripts), a URL relative to `import.meta.url`, and `new Image()` + `decode()`.
#[test]
fn page_style_urls_resolve_inside_the_project() {
    let cases = [
        ("fetch", "./textures/checker.png"),
        ("fetch", "/assets/textures/checker.png"),
        ("fetch", "common.js"),
        ("meta", "common.js"),
        ("meta", "../assets/textures/checker.png"),
        ("image", "/assets/textures/checker.png"),
        ("texture", "./textures/checker.png"),
    ];
    for (via, url) in cases {
        let controls = format!(r#"{{"via":"{via}","url":"{url}"}}"#);
        let err = load("tests/assets", "probe.js", &controls).err().unwrap_or_default();
        assert!(err.contains(&format!("LOADED {url}")), "{via} {url}: {err}");
    }
}

#[test]
fn cube_texture_loader_by_url() {
    let f = render("tests/assets", "cube.js", "{}");
    let n = |want: [u8; 3]| f.rgba.chunks_exact(4).filter(|p| p[3] == 255 && p.iter().zip(want).all(|(c, w)| c.abs_diff(w) < 24)).count();
    assert!(n([255, 0, 0]) > 100 && n([0, 0, 255]) > 100, "red {} blue {}: cube faces missing?", n([255, 0, 0]), n([0, 0, 255]));
}

/// `<video src>` + `VideoTexture` shows the attached footage's frame n, in any render order.
#[test]
fn video_element_plays_attached_footage_frame_accurately() {
    let mut e = engine("tests/assets");
    let read = |n: u32, out: &mut [u8]| {
        for p in out.chunks_exact_mut(4) {
            p.copy_from_slice(&[(n * 20) as u8, 0, 255, 255]);
        }
        Ok(())
    };
    e.add_video("clip.mp4", VideoSource { width: 8, height: 8, read: Box::new(read) }).expect("add video");
    e.load(&crate_dir().join("tests/scripts/video.js"), r#"{"src":"./clip.mp4"}"#).expect("setup succeeds");
    for n in [7, 2, 7] {
        let f = e.render(n).expect("frame renders");
        let p = px(&f, SIZE / 2, SIZE / 2);
        assert!(p[0].abs_diff((n * 20) as u8) < 4 && p[2] > 250, "frame {n}: {p:?}");
    }
    let err = load("tests/assets", "video.js", r#"{"src":"missing.mp4"}"#).err().unwrap_or_default();
    assert!(err.contains(r#"<video src="missing.mp4">: no footage with that name is attached"#), "{err}");
}

/// Canvas 2D `drawImage(video)` reads the `<video>` frame through `[PIXELS]` (frame n is source
/// frame n, in any order), the same way a 3D `VideoTexture` does.
#[test]
fn canvas2d_draw_image_of_video_is_frame_accurate() {
    let mut e = engine("tests/assets");
    let read = |n: u32, out: &mut [u8]| {
        for p in out.chunks_exact_mut(4) {
            p.copy_from_slice(&[(n * 20) as u8, 255, 0, 255]);
        }
        Ok(())
    };
    e.add_video("clip.mp4", VideoSource { width: 8, height: 8, read: Box::new(read) }).expect("add video");
    e.load(&crate_dir().join("tests/scripts/video2d.js"), "{}").expect("setup succeeds");
    for n in [7, 2, 7] {
        let p = px(&e.render(n).expect("frame renders"), SIZE / 2, SIZE / 2);
        assert!(p[0].abs_diff((n * 20) as u8) < 4 && p[1] > 250 && p[3] == 255, "frame {n}: {p:?}");
    }
}

/// `video.src` changed inside render(n) shows the new footage's frame n at once (not black, not
/// order-dependent), and dropped footage is no longer refilled every frame.
#[test]
fn video_src_switched_in_render_is_frame_exact() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};
    let mut e = engine("tests/assets");
    let reads = Arc::new(AtomicU32::new(0));
    for (name, rgb) in [("a.mp4", [0u8, 0, 255]), ("b.mp4", [255, 255, 0])] {
        let reads = reads.clone();
        let read = move |_n: u32, out: &mut [u8]| {
            reads.fetch_add(1, Ordering::Relaxed);
            for p in out.chunks_exact_mut(4) {
                p.copy_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
            }
            Ok(())
        };
        e.add_video(name, VideoSource { width: 8, height: 8, read: Box::new(read) }).expect("add video");
    }
    e.load(&crate_dir().join("tests/scripts/video.js"), r#"{"src":"a.mp4","then":"b.mp4"}"#).expect("setup succeeds");
    for n in [3, 10, 10, 3, 3, 10, 11, 12, 13] {
        reads.store(0, Ordering::Relaxed);
        let p = px(&e.render(n).expect("frame renders"), SIZE / 2, SIZE / 2);
        let want = if n >= 5 { [255, 255, 0] } else { [0, 0, 255] };
        assert!(p[..3].iter().zip(want).all(|(c, w)| c.abs_diff(w) < 4), "frame {n}: {p:?}");
        assert!(reads.load(Ordering::Relaxed) <= 2, "frame {n}: {} footage reads", reads.load(Ordering::Relaxed));
    }
}

/// Like a page server: fetch of a missing file resolves 404 (reason in statusText); a denied
/// URL still rejects.
#[test]
fn fetch_missing_file_is_a_404_response() {
    let err = load("tests/assets", "probe.js", r#"{"via":"status","url":"nope.png"}"#).err().unwrap_or_default();
    assert!(err.contains(r#"STATUS 404 false asset not found: "nope.png""#), "{err}");
    let err = load("tests/assets", "probe.js", r#"{"via":"status","url":"C:\\x.png"}"#).err().unwrap_or_default();
    assert!(err.contains("absolute paths are blocked"), "{err}");
}

/// `t % video.duration` stays a number: the footage follows the clip clock and never ends.
#[test]
fn video_duration_and_current_time_are_numbers() {
    let mut e = engine("tests/assets");
    e.add_video("clip.mp4", VideoSource { width: 8, height: 8, read: Box::new(|_, _| Ok(())) }).expect("add video");
    let err = e.load(&crate_dir().join("tests/scripts/probe.js"), r#"{"via":"videotime","url":"clip.mp4"}"#).err().unwrap_or_default();
    assert!(err.contains("VIDEOTIME 0 0"), "{err}");
}

#[test]
fn missing_asset_is_a_clear_error() {
    let err = load("tests/assets", "probe.js", r#"{"via":"fetch","url":"nope/missing.png"}"#).err().unwrap_or_default();
    assert!(err.contains("asset not found: \"nope/missing.png\""), "{err}");
}
