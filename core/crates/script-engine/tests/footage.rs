//! Footage lane: host-decoded video frames shown on a plane inside a Three.js scene.
//! Fixture: ffmpeg's `testsrc` (frame counter in hundredths of a second) written as PNGs into the
//! test temp dir. ffmpeg is only a fixture generator here, never linked.
//! Needs a GPU (Metal on mac) and `ffmpeg` on PATH.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::time::{Duration, Instant};

use appa_script_engine::{Engine, EngineConfig, VideoSource};

const W: u32 = 1920;
const H: u32 = 1080;
const FIXTURE_FRAMES: u32 = 62;

fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn engine() -> Engine {
    Engine::new(EngineConfig {
        width: W,
        height: H,
        fps: 30,
        duration_frames: 1000,
        seed: 1,
        assets_dir: crate_dir().join("vendor/assets"),
        vendor_dir: crate_dir().join("vendor"),
        frame_limit: Duration::from_secs(5),
        setup_limit: Duration::from_secs(30),
    })
    .expect("engine")
}

/// `<tmp>/footage-fixture/00000.png ..` = frames 0..FIXTURE_FRAMES of a 1080p30 counter video.
fn fixture() -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("footage-fixture");
    if dir.join(format!("{:05}.png", FIXTURE_FRAMES - 1)).exists() {
        return dir;
    }
    std::fs::create_dir_all(&dir).expect("fixture dir");
    let status = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i"])
        .arg(format!("testsrc=size={W}x{H}:rate=30:decimals=2"))
        .args(["-frames:v", &FIXTURE_FRAMES.to_string(), "-start_number", "0"])
        .arg(dir.join("%05d.png"))
        .status()
        .expect("ffmpeg must be on PATH to generate the footage fixture");
    assert!(status.success(), "ffmpeg fixture generation failed");
    dir
}

fn load_png(dir: &Path, n: u32) -> Result<Vec<u8>, String> {
    let img = image::open(dir.join(format!("{n:05}.png"))).map_err(|e| format!("frame {n}: {e}"))?.to_rgba8();
    if img.dimensions() != (W, H) {
        return Err(format!("frame {n}: size {:?}", img.dimensions()));
    }
    Ok(img.into_raw())
}

/// Stand-in for the app decoder: scene frame n = PNG n.
fn png_source(dir: PathBuf) -> VideoSource {
    VideoSource {
        width: W,
        height: H,
        read: Box::new(move |n, out| {
            out.copy_from_slice(&load_png(&dir, n)?);
            Ok(())
        }),
    }
}

/// Mean absolute RGB difference per channel (0..255).
fn mad(a: &[u8], b: &[u8]) -> f64 {
    let (sum, n) = a.chunks_exact(4).zip(b.chunks_exact(4)).fold((0u64, 0u64), |(s, n), (p, q)| {
        let d: u64 = (0..3).map(|i| p[i].abs_diff(q[i]) as u64).sum();
        (s + d, n + 3)
    });
    sum as f64 / n as f64
}

#[test]
fn plane_shows_the_exact_video_frame() {
    let dir = fixture();
    let mut eng = engine();
    eng.add_video("clip", png_source(dir.clone())).expect("add video");
    eng.load(&crate_dir().join("scripts/video3d.js"), "{}").expect("load");

    // Out of order on purpose: the picture must depend only on the frame number.
    let mut first_30 = None;
    for n in [60u32, 0, 30] {
        let out = eng.render(n).expect("render");
        let src = load_png(&dir, n).expect("src");
        let here = mad(&out.rgba, &src);
        assert!(here < 2.0, "frame {n}: rendered plane differs from source frame (MAD {here:.2})");
        for m in [n.saturating_sub(1), n + 1].into_iter().filter(|&m| m != n) {
            let other = mad(&out.rgba, &load_png(&dir, m).expect("src"));
            assert!(here < other, "frame {n} looks more like source frame {m} ({here:.2} vs {other:.2})");
        }
        if n == 30 {
            first_30 = Some(out.rgba);
        }
    }
    let again = eng.render(30).expect("render");
    assert!(first_30.as_deref() == Some(again.rgba.as_slice()), "frame 30 re-render differs");
}

#[test]
fn unknown_video_name_fails_setup_clearly() {
    let mut eng = engine();
    eng.add_video("clip", png_source(fixture())).expect("add video");
    let err = eng.load(&crate_dir().join("scripts/video3d.js"), r#"{"video":"nope"}"#).expect_err("must fail");
    assert!(err.contains("failed during setup") && err.contains(r#"unknown video "nope""#), "{err}");
}

#[test]
fn source_error_fails_that_frame_only() {
    let mut eng = engine();
    eng.add_video(
        "clip",
        VideoSource {
            width: 4,
            height: 4,
            read: Box::new(|n, out| {
                if n == 2 {
                    return Err("decoder hiccup".into());
                }
                out.fill(255);
                Ok(())
            }),
        },
    )
    .expect("add video");
    eng.load(&crate_dir().join("scripts/video3d.js"), "{}").expect("load");
    eng.render(1).expect("frame 1");
    let Err(err) = eng.render(2) else {
        panic!("frame 2 must fail");
    };
    assert!(err.contains(r#"failed at frame 2: Error: video "clip": decoder hiccup"#), "{err}");
    eng.render(3).expect("engine still usable");
}

/// `cargo test --release --test footage -- --ignored --nocapture bench`
/// Frames are preloaded in memory so decode cost is excluded: what is left is the copy into the
/// texture buffer plus the GPU upload, measured against the same scene with no video.
#[test]
#[ignore]
fn bench_1080p_upload_cost() {
    let dir = fixture();
    let frames: Vec<Vec<u8>> = (0..FIXTURE_FRAMES).map(|n| load_png(&dir, n).expect("src")).collect();
    let copy = Rc::new(Cell::new(Duration::ZERO));
    let (copy2, frames) = (copy.clone(), Rc::new(frames));

    let run = |controls: &str, with_video: bool| -> Duration {
        let mut eng = engine();
        if with_video {
            let (copy, frames) = (copy2.clone(), frames.clone());
            eng.add_video(
                "clip",
                VideoSource {
                    width: W,
                    height: H,
                    read: Box::new(move |n, out| {
                        let t = Instant::now();
                        let src = frames.get((n % FIXTURE_FRAMES) as usize).ok_or("no frame")?;
                        out.copy_from_slice(src);
                        copy.set(copy.get() + t.elapsed());
                        Ok(())
                    }),
                },
            )
            .expect("add video");
        }
        eng.load(&crate_dir().join("scripts/video3d.js"), controls).expect("load");
        eng.render(0).expect("warm-up");
        let t = Instant::now();
        for n in 1..=120 {
            eng.render(n).expect("render");
        }
        t.elapsed() / 120
    };
    let base = run(r#"{"video":""}"#, false);
    copy.set(Duration::ZERO);
    let video = run("{}", true);
    let per_copy = copy.get() / 120;
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    println!("RESULT footage 1080p (avg over 120 frames, release={})", !cfg!(debug_assertions));
    println!("  scene without video        : {:.2} ms/frame", ms(base));
    println!("  scene with 1080p video     : {:.2} ms/frame", ms(video));
    println!("  video cost (difference)    : {:.2} ms/frame", ms(video.saturating_sub(base)));
    println!("    of which host copy (Rust): {:.2} ms/frame", ms(per_copy));
}
