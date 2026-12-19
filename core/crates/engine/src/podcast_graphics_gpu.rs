//! Motion graphics on appa-motion's GPU compositor (`assembly-motion-gpu`).
//!
//! Layer content (text, shapes, CPU effects) still renders on the CPU into the pool's shared
//! layer cache; the GPU uploads each cached layer buffer once and composites it (transforms,
//! mattes, blend modes, motion blur, 8/16 bpc quantisation, GPU effects, Classic 3D), then
//! converts to straight-alpha RGBA8 on the GPU and reads back a quarter of the bytes a float
//! readback would. Anything the GPU declines renders on the CPU, the reference.
//!
//! The device is the process's own (headless), started in the background when the first graphic
//! source is made ([`warm_up`]; frames render on the CPU until it is ready, exports wait for it)
//! and kept for the life of the process, so uploaded layers and pooled textures survive across
//! frames. The editor's egui-wgpu device is not shared yet: frames come back to the CPU as RGBA8
//! either way, so a second device costs only its memory. Sharing it is the seam for GPU-resident
//! graphic frames (docs/perf-lanes/mograph.md).
//!
//! `APPA_GRAPHICS_GPU=0` (or `off`, `cpu`) keeps graphics on the CPU compositor.
//! So does a machine whose only adapter is a software rasteriser (Mesa llvmpipe, WARP).

use assembly_motion_engine as ec;

/// Graphic frames composited on the GPU (diagnostics and tests).
pub(crate) static GPU_FRAMES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[cfg(not(target_arch = "wasm32"))]
static GPU: std::sync::OnceLock<Option<assembly_motion_gpu::Gpu>> = std::sync::OnceLock::new();

/// The graphics GPU, if this machine has one and it is not turned off; starts it on first use
/// (blocking: ~35 ms on an M5 Pro, kernels compile on first use; longer the first time).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn gpu() -> Option<&'static assembly_motion_gpu::Gpu> {
    GPU.get_or_init(|| {
        let off = std::env::var("APPA_GRAPHICS_GPU").is_ok_and(|v| matches!(v.to_ascii_lowercase().as_str(), "0" | "off" | "cpu" | "false"));
        if off {
            return None;
        }
        // Linux / Windows without a GPU: llvmpipe or WARP composite graphics slower than the CPU
        // compositor (a 20 s podcast export: 27 s on llvmpipe vs 18 s on the CPU), so keep them there
        #[cfg(not(target_os = "macos"))]
        if assembly_export::gpu::no_hardware_adapter() {
            log::info!("graphics: no hardware GPU (only a software rasteriser); graphics composite on the CPU");
            return None;
        }
        let start = web_time::Instant::now();
        let g = assembly_motion_gpu::Gpu::headless();
        match &g {
            Some(g) => log::info!("graphics: GPU compositor on {} ({:.0} ms to start)", ec::render::Accelerator::name(g), start.elapsed().as_secs_f64() * 1e3),
            None => log::warn!(
                "graphics: the GPU compositor did not start (no adapter, or the device failed after {:.0} ms); graphics composite on the CPU",
                start.elapsed().as_secs_f64() * 1e3
            ),
        }
        g
    })
    .as_ref()
}

/// Start the graphics GPU in the background (called when a graphic source is made, i.e. when a
/// project with graphics opens), so no frame waits for the device: frames asked for before it is
/// ready render on the CPU.
pub(crate) fn warm_up() {
    #[cfg(not(target_arch = "wasm32"))]
    {
        static STARTED: std::sync::Once = std::sync::Once::new();
        STARTED.call_once(|| {
            set_warm_up(WarmUp::Running);
            let spawned = std::thread::Builder::new().name("assembly-graphics-gpu".into()).spawn(|| {
                let _ = gpu().is_some();
                set_warm_up(WarmUp::Done);
            });
            if spawned.is_err() {
                set_warm_up(WarmUp::Done);
                log::warn!("graphics: could not start the GPU in the background");
            }
        });
    }
}

/// Where the background start ([`warm_up`]) is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub(crate) enum WarmUp {
    NotStarted,
    Running,
    Done,
}

static WARM_UP: (std::sync::Mutex<WarmUp>, std::sync::Condvar) = (std::sync::Mutex::new(WarmUp::NotStarted), std::sync::Condvar::new());

#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
fn set_warm_up(state: WarmUp) {
    let (lock, cv) = &WARM_UP;
    *lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = state;
    cv.notify_all();
}

/// Wait (at most `max`) for a background GPU start ([`warm_up`]) still in progress; returns at once
/// when none was started or it has finished. A process must not exit while that thread is inside the
/// GPU driver: on Linux, Mesa's Vulkan loader is still parsing its config in `vkCreateInstance`
/// when a quick command (one still) returns, and the C++ exit handlers then tear down state the
/// driver thread uses (SIGSEGV / "double free" after the command's own work succeeded).
pub(crate) fn wait_for_warm_up(max: std::time::Duration) -> WarmUp {
    let (lock, cv) = &WARM_UP;
    let state = lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let (state, _) = cv.wait_timeout_while(state, max, |s| *s == WarmUp::Running).unwrap_or_else(std::sync::PoisonError::into_inner);
    *state
}

/// Render `comp` at `t` as straight-alpha RGBA8 (`width`, `height`, pixels): on the GPU when
/// it is ready ([`warm_up`]) and handles the frame, on the CPU otherwise (`Image::to_rgba8` of
/// `Renderer::comp_frame_cpu`). During an export ([`assembly_media::cancel::exact_required`]) a
/// frame waits for the GPU to start instead: the export's pictures must not depend on how long
/// the device took (which first frames would otherwise be drawn on the CPU).
pub(crate) fn rgba8(renderer: &mut ec::render::Renderer, comp: ec::project::ItemId, t: ec::time::Tick, use_gpu: bool) -> (u32, u32, Vec<u8>) {
    #[cfg(not(target_arch = "wasm32"))]
    if use_gpu && let Some(g) = if assembly_media::cancel::exact_required() { gpu() } else { GPU.get().and_then(Option::as_ref) } {
        renderer.accel = Some(g);
        renderer.opts.backend = ec::render::Backend::Gpu;
        if let Some(frame) = g.render_rgba8(renderer, comp, t) {
            GPU_FRAMES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return frame;
        }
    }
    #[cfg(target_arch = "wasm32")]
    let _ = use_gpu;
    let image = renderer.comp_frame_cpu(comp, t);
    (image.width, image.height, image.to_rgba8())
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use assembly_media::FrameRequest;
    use assembly_project::ItemId;
    use assembly_time::Tick;
    use serde_json::json;

    use crate::Session;
    use crate::podcast_graphics::GraphicSource;

    /// Per channel, premultiplied (straight RGBA8 × alpha), in 8-bit steps: (channels over
    /// `tol`, largest difference, channels).
    fn diff(a: &[u8], b: &[u8], tol: f32) -> (usize, f32, usize) {
        let mut over = 0;
        let mut max = 0f32;
        for (p, q) in a.chunks_exact(4).zip(b.chunks_exact(4)) {
            let (pa, qa) = (f32::from(p[3]) / 255.0, f32::from(q[3]) / 255.0);
            for k in 0..4 {
                let (x, y) = if k == 3 { (f32::from(p[3]), f32::from(q[3])) } else { (f32::from(p[k]) * pa, f32::from(q[k]) * qa) };
                let d = (x - y).abs();
                max = max.max(d);
                over += usize::from(d > tol);
            }
        }
        (over, max, a.len())
    }

    /// Graphics composited on the GPU match the CPU reference within appa-motion's GPU parity
    /// tolerances (crates/gpu/src/tests.rs: one 8-bit step; at 8 bpc up to 0.3 % of values may
    /// differ by up to 4 steps from rounding-boundary flips), plus one step for the RGBA8 frame's
    /// straight colour (re-premultiplied here): text, shapes with fill and stroke, Gaussian Blur
    /// and Glow, animated transforms, a solid, at Full and Half.
    #[test]
    fn graphics_on_the_gpu_match_the_cpu_reference() {
        if super::gpu().is_none() {
            eprintln!("no GPU adapter: skipping the graphics GPU parity test");
            return;
        }
        let mut s = Session::default();
        s.execute("file.newSequence", json!({"width":640,"height":360,"fps":30})).unwrap();
        let spec = json!({"root": "R", "comps": {"R": {"size": [640, 360], "fps": 30, "duration": 2, "layers": [
            {"name": "T", "text": {"text": "GPU pixels", "size": 40, "fill": "#ffffff"}, "position": {"keys": [[0, [100, 100]], [1, [300, 200], "ease"]]},
             "opacity": {"keys": [[0, 0], [1, 100]]}},
            {"name": "S", "shape": [{"ellipse": {"size": [120, 80]}}, {"fill": {"color": "#e04020"}}, {"stroke": {"color": "#ffffff", "width": 3}}],
             "position": [320, 180], "rotation": {"keys": [[0, 0], [2, 90]]}, "effects": [{"Gaussian Blur": {"blurriness": 6}}, {"Glow": {}}]},
            {"name": "R2", "shape": [{"rect": {"size": [200, 60]}}, {"fill": {"color": "#2060e0"}}], "position": [200, 280], "scale": {"keys": [[0, [50, 50]], [2, [130, 130]]]}},
            {"name": "Bg", "solid": {"color": "#202030", "size": [640, 360]}, "opacity": 60}
        ]}}});
        let item = ItemId(s.execute("podcast.graphic.fromSpec", json!({"spec": spec, "time": 0})).unwrap()["item"].as_u64().unwrap());
        let graphic = &s.project.podcast_graphics[&item];
        let info = s.project.item(item).unwrap().as_media().unwrap().info.clone();
        let source = GraphicSource::new(graphic, info, &s.media, &*s.services).unwrap();
        for scale in [1.0, 0.5] {
            for secs in [0.0, 0.4, 0.9, 1.6] {
                let req = FrameRequest { scale, ..FrameRequest::full(Tick::from_seconds_f64(secs)) };
                let gpu = source.frame(req, true).unwrap();
                s.media.graphic_cache.clear();
                let cpu = source.frame(req, false).unwrap();
                s.media.graphic_cache.clear();
                assert_eq!((gpu.width, gpu.height), (cpu.width, cpu.height));
                let (over, max, total) = diff(&gpu.to_rgba8(), &cpu.to_rgba8(), 2.0 + 1e-3);
                eprintln!("scale {scale} t {secs}: {over} of {total} values over 2 steps, max {max:.2}");
                assert!(
                    over as f64 <= total as f64 * 0.003 && max <= 5.0 + 1e-3,
                    "scale {scale} t {secs}: {over} of {total} values over 2 steps (max {max:.2})"
                );
            }
        }
    }

    /// A command that opens a graphic starts the GPU in the background; before exiting, the command
    /// line waits for that start to leave the driver. Regression (Linux, Mesa Vulkan): a quick
    /// `render` exited while the background thread was still in vkCreateInstance, and the exit
    /// handlers crashed it (SIGSEGV / "double free or corruption") after the still was written.
    #[test]
    fn background_gpu_start_can_be_waited_for_before_exit() {
        let mut s = Session::default();
        s.execute("file.newSequence", json!({"width":320,"height":180,"fps":30})).unwrap();
        let spec = json!({"root": "R", "comps": {"R": {"size": [320, 180], "fps": 30, "duration": 1, "layers": [
            {"name": "Bg", "solid": {"color": "#202030", "size": [320, 180]}}
        ]}}});
        let item = ItemId(s.execute("podcast.graphic.fromSpec", json!({"spec": spec, "time": 0})).unwrap()["item"].as_u64().unwrap());
        let graphic = &s.project.podcast_graphics[&item];
        let info = s.project.item(item).unwrap().as_media().unwrap().info.clone();
        let _source = GraphicSource::new(graphic, info, &s.media, &*s.services).unwrap();
        assert_ne!(super::wait_for_warm_up(std::time::Duration::ZERO), super::WarmUp::NotStarted, "making a graphic starts the GPU in the background");
        assert!(crate::podcast_graphics::wait_for_background_gpu(std::time::Duration::from_secs(60)), "the background GPU start finished");
        assert_eq!(super::wait_for_warm_up(std::time::Duration::ZERO), super::WarmUp::Done);
    }

    /// A Gaussian Blur on a shape layer (Repeat Edge Pixels on, the default) spreads softly past
    /// the shape's own box on the GPU compositor and the CPU reference alike. Regression: the
    /// glow was cut off in a hard-edged box (open-bench m2 / m3, 2026-11-20).
    #[test]
    fn blurred_shapes_spread_past_their_box() {
        let mut s = Session::default();
        s.execute("file.newSequence", json!({"width":400,"height":400,"fps":30})).unwrap();
        let spec = json!({"root": "R", "comps": {"R": {"size": [400, 400], "fps": 30, "duration": 1, "layers": [
            {"name": "Glow", "shape": [{"ellipse": {"size": [120, 120]}}, {"fill": {"color": "#ff8800"}}],
             "position": [200, 200], "effects": [{"Gaussian Blur": {"Blurriness": 40}}]}
        ]}}});
        let item = ItemId(s.execute("podcast.graphic.fromSpec", json!({"spec": spec, "time": 0})).unwrap()["item"].as_u64().unwrap());
        let graphic = &s.project.podcast_graphics[&item];
        let info = s.project.item(item).unwrap().as_media().unwrap().info.clone();
        let source = GraphicSource::new(graphic, info, &s.media, &*s.services).unwrap();
        let req = FrameRequest::full(Tick::ZERO);
        let mut frames = vec![("cpu", source.frame(req, false).unwrap())];
        if super::gpu().is_some() {
            s.media.graphic_cache.clear();
            let before = super::GPU_FRAMES.load(std::sync::atomic::Ordering::Relaxed);
            frames.push(("gpu", source.frame(req, true).unwrap()));
            assert!(super::GPU_FRAMES.load(std::sync::atomic::Ordering::Relaxed) > before, "the GPU did not composite the frame");
        }
        for (what, f) in frames {
            let rgba = f.to_rgba8();
            // Row 200: the ellipse ends at x 260, its box a couple of pixels later.
            let a: Vec<u8> = (250..290).map(|x| rgba[(200 * f.width as usize + x) * 4 + 3]).collect();
            assert!(a[20] > 10, "{what}: nothing 10 px past the shape: {a:?}");
            for w in a.windows(2) {
                assert!(w[1] <= w[0] && w[0] - w[1] < 30, "{what}: hard edge or rise: {a:?}");
            }
        }
    }

    /// Timing (ignored; run in release): a 50-layer graphic like `graphics_preview_perf`'s,
    /// GPU and CPU interleaved frame by frame, with the GPU's transfer counts.
    /// `cargo test --release -p assembly-engine --lib gpu::tests::gpu_timing -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn gpu_timing() {
        use assembly_motion_engine as ec;
        let Some(g) = super::gpu() else { return };
        let mut c = ec::Session::new();
        c.execute("comp.new", json!({"width":1920,"height":1080,"duration":4,"frameRate":30})).unwrap();
        let comp = c.state.active_comp.unwrap();
        for i in 0..48u32 {
            let (x, y) = (100.0 + (i % 8) as f64 * 220.0, 120.0 + (i / 8) as f64 * 160.0);
            let layer = match i % 3 {
                0 => c.execute("layer.newShape", json!({"kind":"rect","size":[120,90],"fill":"#E04020","position":[x,y]})),
                1 => c.execute("layer.newShape", json!({"kind":"ellipse","size":[100,100],"fill":"#20A0E0","position":[x,y]})),
                _ => c.execute("layer.newText", json!({"text":format!("Layer {i}"),"size":40,"fill":"#FFFFFF","position":[x,y]})),
            }
            .unwrap()["layer"]
                .as_u64()
                .unwrap();
            if let Some(effect) = match i % 6 {
                0 => Some("ec.blur.gaussian"),
                1 => Some("ec.stylize.glow"),
                _ => None,
            } {
                c.execute("effect.apply", json!({"layers":[layer],"effect":effect})).unwrap();
            }
            let project = std::sync::Arc::make_mut(&mut c.project);
            let l = project.comp_mut(comp).unwrap().layer_mut(ec::project::LayerId(layer)).unwrap();
            l.props.prop_mut("transform/rotation").unwrap().expr = Some(ec::project::Expression { text: format!("time * {}", 20 + i), enabled: true });
        }
        // Two sessions, so each path has its own layer cache.
        let sessions: Vec<(Session, ItemId)> = (0..2)
            .map(|_| {
                let mut s = Session::default();
                s.execute("file.newSequence", json!({"width":1920,"height":1080,"fps":30})).unwrap();
                let r = crate::podcast_composition::import_composition(&mut s, &json!({"project":&*c.project,"comp":comp.0})).unwrap();
                let item = ItemId(r["item"].as_u64().unwrap());
                (s, item)
            })
            .collect();
        let sources: Vec<GraphicSource> = sessions
            .iter()
            .map(|(s, item)| {
                let info = s.project.item(*item).unwrap().as_media().unwrap().info.clone();
                GraphicSource::new(&s.project.podcast_graphics[item], info, &s.media, &*s.services).unwrap()
            })
            .collect();
        let frames: i32 = std::env::var("GRAPHIC_BENCH_FRAMES").ok().and_then(|v| v.parse().ok()).unwrap_or(30);
        let (mut gpu_ms, mut cpu_ms) = (0.0, 0.0);
        let t0 = g.context().transfer_stats();
        for f in 0..frames {
            let req = FrameRequest::full(Tick::from_seconds_f64(f64::from(f % 120) / 30.0));
            let start = std::time::Instant::now();
            sources[0].frame(req, true).unwrap();
            gpu_ms += start.elapsed().as_secs_f64() * 1e3;
            let start = std::time::Instant::now();
            sources[1].frame(req, false).unwrap();
            cpu_ms += start.elapsed().as_secs_f64() * 1e3;
        }
        let t1 = g.context().transfer_stats();
        // A held frame (layers cached and uploaded): compositing and readback only.
        let held = FrameRequest::full(Tick::from_seconds_f64(0.5));
        let (mut gpu_held, mut cpu_held) = (0.0, 0.0);
        for _ in 0..10 {
            let start = std::time::Instant::now();
            sources[0].frame(held, true).unwrap();
            gpu_held += start.elapsed().as_secs_f64() * 1e2;
            let start = std::time::Instant::now();
            sources[1].frame(held, false).unwrap();
            cpu_held += start.elapsed().as_secs_f64() * 1e2;
        }
        println!("held frame: GPU {gpu_held:.1} ms, CPU {cpu_held:.1} ms");
        println!(
            "48 layers 1080p, {frames} frames: GPU {:.1} ms/frame, CPU {:.1} ms/frame; per GPU frame {:.1} uploads ({:.1} MB), {:.1} readbacks ({:.1} MB)",
            gpu_ms / frames as f64,
            cpu_ms / frames as f64,
            (t1.uploads - t0.uploads) as f64 / frames as f64,
            (t1.upload_bytes - t0.upload_bytes) as f64 / frames as f64 / 1e6,
            (t1.readbacks - t0.readbacks) as f64 / frames as f64,
            (t1.readback_bytes - t0.readback_bytes) as f64 / frames as f64 / 1e6,
        );
    }
}
