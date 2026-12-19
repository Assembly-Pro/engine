//! Follow-ups of the 2026-11-20 performance lanes: the upload cache with more layers than its
//! limit, and nested layers converted by [`prepare`] off the compositing thread.

use super::*;
use assembly_geom::Affine;
use assembly_render::plan::{LayerMix, execute_cpu};

fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).ok()?;
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()
}

/// Opaque 4×4 tile `i` (a colour of its own).
fn tile(i: u32) -> Arc<VideoFrame> {
    let c = [(i * 6) as u8, (255 - i * 6) as u8, (40 + i * 4) as u8, 255];
    Arc::new(VideoFrame::rgba8(4, 4, c.repeat(16)))
}

/// 40 distinct tiles (more than [`MAX_UPLOADS`]) on an 8×5 grid of 8×8 cells.
fn grid(tiles: &[Arc<VideoFrame>]) -> FramePlan {
    let layers = tiles
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let (x, y) = ((i % 8) as f64 * 8.0, (i / 8) as f64 * 8.0);
            PlanLayer::new(f.clone(), Affine::translate(x, y).then_apply(&Affine::scale(2.0, 2.0)), 1.0, Blend::Normal)
        })
        .collect();
    FramePlan::Layers { width: 64, height: 40, layers }
}

/// Every cell's centre pixel: GPU vs CPU, and not the black of a missing (evicted) upload.
fn assert_cells(gpu: &[u8], cpu: &[u8], what: &str) {
    for i in 0..40usize {
        let (x, y) = ((i % 8) * 8 + 4, (i / 8) * 8 + 4);
        let o = (y * 64 + x) * 4;
        let (g, c) = (&gpu[o..o + 3], &cpu[o..o + 3]);
        let d = (0..3).map(|k| (g[k] as i32 - c[k] as i32).abs()).max().unwrap_or(0);
        assert!(d <= 2, "{what}: layer {i} drew {g:?}, CPU {c:?}");
        assert!(g.iter().any(|v| *v > 30), "{what}: layer {i} drew black");
    }
}

#[test]
fn frames_with_more_layers_than_the_upload_cache_draw_every_layer() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut c = GpuCompositor::new(&dev, &q);
    let tiles: Vec<_> = (0..40).map(tile).collect();
    let plan = grid(&tiles);
    let cpu = execute_cpu(&plan).over_black_rgba8();
    c.composite(&plan);
    assert_cells(&c.read_output().expect("readback").2, &cpu, "first composite");
    // again (all 40 cached from the frame before) and after a frame of 40 other tiles, which
    // makes room by evicting only the previous frame's uploads
    c.composite(&plan);
    assert_cells(&c.read_output().expect("readback").2, &cpu, "second composite");
    let others: Vec<_> = (0..40).map(|i| tile(39 - i)).collect();
    let other_plan = grid(&others);
    c.composite(&other_plan);
    assert_cells(&c.read_output().expect("readback").2, &execute_cpu(&other_plan).over_black_rgba8(), "new tiles");
    c.composite(&plan);
    assert_cells(&c.read_output().expect("readback").2, &cpu, "back to the first tiles");
    // the cache shrinks back to its limit with the next uploads of a frame that needs fewer
    let small: Vec<_> = (0..4).map(tile).collect();
    c.composite(&grid(&small));
    assert_eq!(c.uploads.len(), MAX_UPLOADS);
}

/// A nested sequence (a mix at p = 0 with nothing on B) holding `inner`, placed at `at`.
fn nest(inner: Vec<PlanLayer>, at: f64) -> PlanLayer {
    let effect = assembly_project::find_effect("cross_dissolve").expect("cross dissolve").instance();
    let gpu = assembly_render::transitions::gpu_mix(&effect, 0.0, 32, 24, 1.0).expect("gpu mix");
    let mix = LayerMix { size: (32, 24), a: inner, b: Vec::new(), effect, p: 0.0, scale: 1.0, gpu };
    let frame = Arc::new(VideoFrame::rgba_f32(1, 1, vec![0.0; 4]));
    PlanLayer { mix: Some(Arc::new(mix)), ..PlanLayer::new(frame, Affine::translate(at, 0.0), 1.0, Blend::Normal) }
}

fn float_frame(v: f32) -> Arc<VideoFrame> {
    Arc::new(VideoFrame::rgba_f32(16, 12, [v, v * 0.5, 0.25, 1.0].repeat(16 * 12)))
}

/// CPU pictures inside nested sequences (and nests in nests) are converted by [`prepare`], on
/// the worker, not while compositing; [`prepare_reusing`] keeps unchanged nested texels.
#[test]
fn nested_layers_are_prepared_off_the_compositing_thread() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let plan = |a: Arc<VideoFrame>, b: Arc<VideoFrame>| FramePlan::Layers {
        width: 64,
        height: 24,
        layers: vec![
            nest(vec![PlanLayer::new(a, Affine::scale(2.0, 2.0), 1.0, Blend::Normal)], 0.0),
            nest(vec![nest(vec![PlanLayer::new(b, Affine::scale(2.0, 2.0), 1.0, Blend::Normal)], 0.0)], 32.0),
        ],
    };
    let (dim, dim2, bright) = (float_frame(0.2), float_frame(0.3), float_frame(0.9));
    let p = plan(dim.clone(), dim2);
    let prep = prepare(&p);
    // both nested f32 frames converted: 16×12 texels × 8 bytes each (+ the 1×1 mix frames)
    assert!(prep.bytes() >= 2 * 16 * 12 * 8, "{} bytes prepared", prep.bytes());
    let mut c = GpuCompositor::new(&dev, &q);
    c.composite(&p);
    let inline = c.read_output().expect("readback").2;
    let mut c = GpuCompositor::new(&dev, &q);
    c.composite_prepared(&p, Some(&prep));
    let prepared = c.read_output().expect("readback").2;
    assert!(inline == prepared, "prepared nested upload differs from the inline conversion");
    // the compositor really takes the nested texels from `prep`: given the converted texels of a
    // plan of the same shape with brighter frames, it draws those
    let mut c = GpuCompositor::new(&dev, &q);
    c.composite_prepared(&p, Some(&prepare(&plan(bright.clone(), bright.clone()))));
    let swapped = c.read_output().expect("readback").2;
    let mut c = GpuCompositor::new(&dev, &q);
    c.composite(&plan(bright.clone(), bright));
    assert!(swapped == c.read_output().expect("readback").2, "nested texels not taken from prepare");
    // reusing: the unchanged nested frame keeps its converted bytes, the changed one is new
    let changed = plan(dim.clone(), float_frame(0.6));
    let reused = prepare_reusing(&changed, &p, &prep);
    let side = |pp: &PreparedPlan, i: usize| -> Option<Arc<[u8]>> {
        let mut s = pp.layers.get(i)?.as_ref()?.sides.clone()?;
        // (the second nest holds a nest)
        if i == 1 {
            s = s[0].first()?.as_ref()?.sides.clone()?;
        }
        Some(s[0].first()?.as_ref()?.planes.first()?.clone())
    };
    assert!(Arc::ptr_eq(&side(&prep, 0).unwrap(), &side(&reused, 0).unwrap()), "unchanged nested frame reconverted");
    assert!(!Arc::ptr_eq(&side(&prep, 1).unwrap(), &side(&reused, 1).unwrap()), "changed nested frame reused");
    let mut c = GpuCompositor::new(&dev, &q);
    c.composite_prepared(&changed, Some(&reused));
    let a = c.read_output().expect("readback").2;
    let mut c = GpuCompositor::new(&dev, &q);
    c.composite(&changed);
    assert!(a == c.read_output().expect("readback").2);
}
