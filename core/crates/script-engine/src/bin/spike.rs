//! Spike driver. `spike <3d|2d|sandbox|runaway|broken|blank|contact> <out_dir>`
//! Each mode runs in its own process so peak-memory numbers are per mode.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use appa_script_engine::{Engine, EngineConfig, Frame};

const KEY_FRAMES: [u32; 5] = [0, 30, 60, 90, 119];

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mode = args.get(1).map(String::as_str).unwrap_or("");
    let out = PathBuf::from(args.get(2).map(String::as_str).unwrap_or("spike-out"));
    let res = match mode {
        "3d" => bench(&out, "scene3d.js", "{}", "3d"),
        "2d" => bench(&out, "particles2d.js", r##"{"count":300,"color":"#A3E5B5","speed":1.0}"##, "2d"),
        "sandbox" | "runaway" | "broken" | "blank" => probe(mode),
        "contact" => contact(&out, "3d").and_then(|_| contact(&out, "2d")),
        _ => Err("usage: spike <3d|2d|sandbox|runaway|broken|blank|contact> <out_dir>".into()),
    };
    if let Err(e) = res {
        eprintln!("ERROR: {e}");
        std::process::exit(1);
    }
}

fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn config() -> EngineConfig {
    EngineConfig {
        width: 1920,
        height: 1080,
        fps: 30,
        duration_frames: 120,
        seed: 1234,
        assets_dir: crate_dir().join("vendor/assets"),
        vendor_dir: crate_dir().join("vendor"),
        frame_limit: Duration::from_millis(2000),
        setup_limit: Duration::from_secs(30),
    }
}

fn bench(out: &Path, script: &str, controls: &str, kind: &str) -> Result<(), String> {
    let dir = out.join(kind);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let t0 = Instant::now();
    let mut eng = Engine::new(config())?;
    let cold = t0.elapsed();
    let t1 = Instant::now();
    eng.load(&crate_dir().join("scripts").join(script), controls)?;
    let setup = t1.elapsed();

    let mut times = Vec::new();
    let mut f60 = None;
    for n in 0..120u32 {
        let t = Instant::now();
        let f = eng.render(n)?;
        times.push(t.elapsed());
        if KEY_FRAMES.contains(&n) {
            save_png(&f, &dir.join(format!("frame-{n:03}.png")))?;
        }
        if n == 60 {
            f60 = Some(f.rgba);
        }
    }
    // Determinism: frame 60 again, out of order (after 119), then twice more.
    let again = eng.render(60)?;
    let again2 = eng.render(60)?;
    let same = f60.as_deref() == Some(again.rgba.as_slice()) && again.rgba == again2.rgba;
    let diff = f60.as_deref().map(|a| a.iter().zip(&again.rgba).filter(|(x, y)| x != y).count()).unwrap_or(usize::MAX);

    let first = times[0];
    let steady: Vec<_> = times[1..].to_vec();
    let avg_all = times.iter().sum::<Duration>() / times.len() as u32;
    let avg_steady = steady.iter().sum::<Duration>() / steady.len() as u32;
    let max = times.iter().max().copied().unwrap_or_default();
    let alpha_px = again.rgba.chunks_exact(4).filter(|p| p[3] > 0).count();
    let total_px = (again.width * again.height) as usize;
    println!("RESULT {kind}");
    println!("  engine cold start (V8 + extensions)  : {:.1} ms", ms(cold));
    println!("  script load + setup                  : {:.1} ms", ms(setup));
    println!("  frame 0 (first render)               : {:.1} ms", ms(first));
    println!("  avg ms/frame over 120 (incl. frame 0) : {:.2} ms", ms(avg_all));
    println!("  avg ms/frame frames 1..119           : {:.2} ms", ms(avg_steady));
    println!("  max ms/frame                         : {:.2} ms", ms(max));
    println!("  frame 60 re-render after 119 identical: {same} (differing bytes: {diff})");
    println!("  non-transparent pixels in frame 60   : {alpha_px} / {total_px}");
    println!("  peak RSS                             : {:.0} MB", peak_rss_mb());
    Ok(())
}

fn probe(mode: &str) -> Result<(), String> {
    let mut cfg = config();
    cfg.width = 64;
    cfg.height = 64;
    let script = match mode {
        "sandbox" => "sandbox.js",
        "runaway" => "runaway.js",
        "broken" => "broken.js",
        _ => "blank.js",
    };
    let mut eng = Engine::new(cfg)?;
    eng.load(&crate_dir().join("scripts").join(script), "{}")?;
    for n in 0..8u32 {
        let t = Instant::now();
        match eng.render(n) {
            Ok(_) => {}
            Err(e) => {
                println!("RESULT {mode}: frame {n} stopped after {:.0} ms -> {e}", ms(t.elapsed()));
                // Engine still usable afterwards?
                match eng.render(n + 1) {
                    Ok(_) => println!("RESULT {mode}: engine recovered, frame {} rendered OK", n + 1),
                    Err(e2) => println!("RESULT {mode}: next frame also failed -> {e2}"),
                }
                return Ok(());
            }
        }
    }
    println!("RESULT {mode}: all frames rendered");
    Ok(())
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn save_png(f: &Frame, path: &Path) -> Result<(), String> {
    image::save_buffer(path, &f.rgba, f.width, f.height, image::ExtendedColorType::Rgba8).map_err(|e| e.to_string())
}

/// 5 frames tiled left-to-right (3D at 1/4 size, 2D as a 1:1 center crop), over a checkerboard so transparency is visible.
fn contact(out: &Path, kind: &str) -> Result<(), String> {
    let (tw, th) = (480u32, 270u32);
    let mut sheet = image::RgbaImage::new(tw * 5, th);
    for (i, n) in KEY_FRAMES.iter().enumerate() {
        let full = image::open(out.join(kind).join(format!("frame-{n:03}.png"))).map_err(|e| e.to_string())?;
        // 3D: whole frame at 1/4 size. 2D: particles are a few px, so show a 1:1 center crop.
        let img =
            if kind == "2d" { full.crop_imm(720, 405, tw, th).to_rgba8() } else { full.resize_exact(tw, th, image::imageops::FilterType::Triangle).to_rgba8() };
        for (x, y, p) in img.enumerate_pixels() {
            let checker = if ((x / 16) + (y / 16)) % 2 == 0 { 70u32 } else { 40 };
            let a = p[3] as u32;
            let mix = |c: u8| ((c as u32 * a + checker * (255 - a)) / 255) as u8;
            sheet.put_pixel(i as u32 * tw + x, y, image::Rgba([mix(p[0]), mix(p[1]), mix(p[2]), 255]));
        }
    }
    sheet.save(out.join(format!("contact-{kind}.png"))).map_err(|e| e.to_string())
}

// ponytail: not measured on Windows (0); add GetProcessMemoryInfo if the spike is run there.
#[cfg(not(unix))]
fn peak_rss_mb() -> f64 {
    0.0
}

#[cfg(unix)]
fn peak_rss_mb() -> f64 {
    // ponytail: getrusage via libc; ru_maxrss is bytes on macOS, KiB on Linux.
    let mut u = std::mem::MaybeUninit::<libc::rusage>::zeroed();
    // SAFETY: getrusage writes into the provided struct.
    let ok = unsafe { libc::getrusage(libc::RUSAGE_SELF, u.as_mut_ptr()) } == 0;
    if !ok {
        return 0.0;
    }
    // SAFETY: initialized by getrusage on success (and zeroed before).
    let r = unsafe { u.assume_init() }.ru_maxrss as f64;
    if cfg!(target_os = "macos") { r / 1e6 } else { r / 1024.0 }
}
