//! Timing probes (ignored; run in release) for a busy title-sequence comp like Assembly Pro Engine's
//! `mograph` bench scenario: 16 text layers sliding and fading in, 24 shapes (fill + stroke)
//! turning, a full-frame background, rendered by several worker threads sharing one layer cache
//! (the editor's frame workers).
//!
//! `GPU_BENCH_MODE=gpu|cpu GPU_BENCH_SCALE=0.5 GPU_BENCH_WORKERS=6 GPU_BENCH_FRAMES=240 GPU_BENCH_FPS=24
//! cargo test --release -p assembly-motion-gpu --lib tests_perf -- --ignored --nocapture`
//! (run under `/usr/bin/time` for the process's CPU time).

use assembly_motion_keyframe::{Keyframe, TextDoc, Value};
use assembly_motion_project::build::{self, Ids};
use assembly_motion_project::{BitDepth, LayerSource};
use assembly_motion_render::{Backend, RenderOpts, Renderer};
use assembly_motion_time::Tick;

use crate::tests::{Pattern, Scene, gpu, set, v3};

fn secs(s: f64) -> Tick {
    Tick::from_seconds_f64(s)
}

/// The `mograph` scenario's comp (1920×1080, 8 bpc), without the badge precomps and effects.
pub(crate) fn mograph_scene() -> Scene {
    let mut s = Scene::new(BitDepth::Bpc8);
    let comp = s.p.comp_mut(s.cid).unwrap();
    comp.width = 1920;
    comp.height = 1080;
    comp.duration = secs(10.0);
    s.comp = comp.clone();
    let bg = s.solid([0.08, 0.08, 0.11], 1920, 1080);
    s.push(bg);
    for i in 0..24u32 {
        let (x, y) = (100.0 + (i % 8) as f64 * 240.0, 120.0 + (i / 8) as f64 * 380.0);
        let mut l = build::layer(&mut s.p, &s.comp, "Shape", LayerSource::Shape, (1920, 1080), None);
        let mut next = s.p.next_id;
        let mut ids = Ids(&mut next);
        let path =
            if i % 2 == 0 { build::shape_rect(&mut ids, [160.0, 90.0], [0.0, 0.0], 10.0) } else { build::shape_ellipse(&mut ids, [120.0, 120.0], [0.0, 0.0]) };
        let c = [(40 + i * 8) as f64 / 255.0, (200 - i * 6) as f64 / 255.0, 0.75, 1.0];
        let items = vec![path, build::shape_stroke(&mut ids, [1.0, 1.0, 1.0, 1.0], 3.0), build::shape_fill(&mut ids, c)];
        let g = build::shape_group(&mut ids, "Group", items);
        s.p.next_id = next;
        l.props.sub_mut("contents").unwrap().children.push(g.into());
        set(&mut l, "transform/anchor", v3(0.0, 0.0));
        set(&mut l, "transform/position", v3(x, y));
        set(&mut l, "transform/opacity", Value::Scalar(80.0));
        l.props.prop_mut("transform/rotation").unwrap().keys =
            vec![Keyframe::new(Tick::ZERO, Value::Scalar(0.0)), Keyframe::new(secs(10.0), Value::Scalar(360.0))];
        s.push(l);
    }
    for i in 0..16u32 {
        let (x, y) = (160.0 + (i % 4) as f64 * 420.0, 140.0 + (i / 4) as f64 * 220.0);
        let doc = TextDoc { text: format!("Headline number {i}"), size: 44.0, fill: [1.0; 4], ..Default::default() };
        let mut l = build::layer(&mut s.p, &s.comp, "Title", LayerSource::Text, (1920, 1080), None);
        l.props.sub_mut("text").unwrap().prop_mut("sourceText").unwrap().value = Value::Text(Box::new(doc));
        set(&mut l, "transform/anchor", v3(0.0, 0.0));
        l.props.prop_mut("transform/position").unwrap().keys = vec![Keyframe::new(Tick::ZERO, v3(x - 200.0, y)), Keyframe::new(secs(1.5), v3(x, y))];
        l.props.prop_mut("transform/opacity").unwrap().keys =
            vec![Keyframe::new(Tick::ZERO, Value::Scalar(0.0)), Keyframe::new(secs(1.0), Value::Scalar(100.0))];
        s.push(l);
    }
    s
}

fn env<T: std::str::FromStr>(k: &str, d: T) -> T {
    std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d)
}

#[test]
#[ignore]
fn mograph_timing() {
    let on_gpu = std::env::var("GPU_BENCH_MODE").map_or(true, |m| m != "cpu");
    let g = if on_gpu { gpu() } else { None };
    if on_gpu && g.is_none() {
        return;
    }
    crate::context::POISON_SCRATCH.store(false, std::sync::atomic::Ordering::Relaxed);
    let s = mograph_scene();
    let scale: f64 = env("GPU_BENCH_SCALE", 1.0);
    let workers: usize = env("GPU_BENCH_WORKERS", 6);
    let frames: usize = env("GPU_BENCH_FRAMES", 240);
    let start_s: f64 = env("GPU_BENCH_START", 0.0);
    // Frames per second of comp time (more frames over the same 10 s for profiling).
    let fps: f64 = env("GPU_BENCH_FPS", 24.0);
    let cache = assembly_motion_render::LayerCache::new(512 << 20);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let start = std::time::Instant::now();
    std::thread::scope(|sc| {
        for _ in 0..workers {
            sc.spawn(|| {
                loop {
                    let f = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if f >= frames {
                        break;
                    }
                    let t = secs(start_s + f as f64 / fps);
                    let opts = RenderOpts { scale, backend: if on_gpu { Backend::Gpu } else { Backend::Cpu }, ..Default::default() };
                    let mut r = Renderer::new(&s.p, &Pattern, opts);
                    r.cache = Some(&cache);
                    if let Some(g) = g {
                        r.accel = Some(g);
                        g.render_rgba8(&r, s.cid, t).expect("gpu frame");
                    } else {
                        let _ = r.comp_frame_cpu(s.cid, t).to_rgba8();
                    }
                }
            });
        }
    });
    let wall = start.elapsed().as_secs_f64() * 1e3;
    println!(
        "mograph {} scale {scale} workers {workers}: {frames} frames in {wall:.0} ms ({:.2} ms/frame wall)",
        if on_gpu { "GPU" } else { "CPU" },
        wall / frames as f64
    );
}
