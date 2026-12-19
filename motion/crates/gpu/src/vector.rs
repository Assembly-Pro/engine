//! Text and shape layers rasterised on the GPU (kernel `vector_blend` in `shaders/vector.wgsl`).
//!
//! The CPU's direct path rasterises a text or shape layer at its output transform every time
//! that transform changes (a title sliding in, a shape turning): exact-area coverage, painted into
//! an RGBA f32 buffer, quantised, uploaded, then composited. Here the CPU only describes the
//! layer ([`Renderer::vector_layer`]: line segments, colours, pixel rectangles), and one kernel
//! computes each pixel's coverage of those segments, paints it and blends it onto the comp. The
//! description is kept per layer key ([`Renderer::vector_key`], which changes with anything the
//! pixels depend on), so a layer that holds still costs one dispatch and no CPU work.
//!
//! Parity with the CPU: the segments are the ones the CPU accumulates (same flattening), and the
//! kernel integrates the same exact area per pixel, so coverage agrees to float rounding. Layers
//! the description does not cover (masks, gradients, blending groups, per-character blur,
//! colour-converted projects, bicubic sampling, track mattes, Preserve Transparency, the stencil
//! and silhouette modes) take the CPU path.

use std::collections::HashMap;
use std::sync::Arc;

use assembly_motion_color::BlendMode;
use assembly_motion_project::{Layer, Sampling};
use assembly_motion_render::vector::{TEXT_EDGE_GAMMA, VectorLayer};
use assembly_motion_render::{EvalCtx, Renderer};

use crate::context::{Enc, GpuImage, Params};

/// Compute entry points in `vector.wgsl`.
pub(crate) const KERNELS: &[&str] = &["vector_blend"];

/// Values per draw in the data buffer (see `vector.wgsl`).
const DRAW_VALUES: usize = 12;

/// Most per-pixel work a description may ask of the kernel (segment visits plus draw tests,
/// summed over the layer's pixels): every pixel visits every draw and the segments of the draws
/// covering it, so a frame-filling paragraph of thousands of glyphs would cost more here than
/// on the CPU, whose cost grows with the outline length instead. Beyond this the CPU draws it.
const MAX_WORK: u64 = 400_000_000;

/// Layer descriptions kept on the GPU.
const MAX_PLANS: usize = 4096;
const PLAN_BUDGET: usize = 128 << 20;

/// A layer described for the kernel.
struct Plan {
    /// `None`: nothing to draw.
    data: Option<wgpu::Buffer>,
    /// Buffer origin in output pixels (whole) and size.
    origin: (i32, i32),
    size: (u32, u32),
    levels: Option<f32>,
}

struct Entry {
    /// `None`: the layer is not covered (draw it on the CPU path).
    plan: Option<Arc<Plan>>,
    bytes: usize,
    last_use: u64,
}

/// Described layers by [`Renderer::vector_key`].
#[derive(Default)]
pub(crate) struct Plans {
    map: HashMap<u64, Entry>,
    bytes: usize,
    clock: u64,
}

impl Plans {
    fn get(&mut self, key: u64) -> Option<Option<Arc<Plan>>> {
        self.clock += 1;
        let now = self.clock;
        let e = self.map.get_mut(&key)?;
        e.last_use = now;
        Some(e.plan.clone())
    }

    fn insert(&mut self, key: u64, plan: Option<Arc<Plan>>, bytes: usize) {
        let last_use = self.clock;
        if let Some(old) = self.map.insert(key, Entry { plan, bytes, last_use }) {
            self.bytes -= old.bytes;
        }
        self.bytes += bytes;
        if self.map.len() > MAX_PLANS || self.bytes > PLAN_BUDGET {
            // Drop the least recently used quarter.
            let mut uses: Vec<u64> = self.map.values().map(|e| e.last_use).collect();
            let (_, cut, _) = uses.select_nth_unstable(self.map.len() / 4);
            let cut = *cut;
            self.map.retain(|_, e| e.last_use > cut);
            self.bytes = self.map.values().map(|e| e.bytes).sum();
        }
    }
}

/// Whether the layer may be drawn here at all (the rest is up to its description).
fn eligible(r: &Renderer, ctx: &EvalCtx, layer: &Layer) -> bool {
    !layer.preserve_transparency
        && r.track_matte(ctx, layer).is_none()
        && layer.switches.sampling != Sampling::Bicubic
        && !matches!(layer.blend_mode, BlendMode::StencilAlpha | BlendMode::StencilLuma | BlendMode::SilhouetteAlpha | BlendMode::SilhouetteLuma)
}

/// The data buffer of a description (`None` with nothing to draw) and its size in bytes
/// (`usize::MAX`: too much for the kernel, see [`MAX_WORK`]).
fn data(e: &Enc, v: &VectorLayer) -> (Option<wgpu::Buffer>, usize) {
    if v.draws.is_empty() || v.size.0 == 0 || v.size.1 == 0 {
        return (None, 0);
    }
    let first = 1 + v.draws.len() * DRAW_VALUES;
    // Indices travel as f32: exact below 2^24 values (64 MB of segments).
    let area = |r: [u32; 4]| u64::from(r[2]) * u64::from(r[3]);
    let work = v.draws.iter().map(|d| area(d.rect) * d.segments.len() as u64).sum::<u64>() + u64::from(v.size.0) * u64::from(v.size.1) * v.draws.len() as u64;
    if first + v.segments.len() * 4 >= 1 << 24 || work > MAX_WORK {
        return (None, usize::MAX);
    }
    let mut vals = Vec::with_capacity(first + v.segments.len() * 4);
    vals.push(v.draws.len() as f32);
    for d in &v.draws {
        let flags = u32::from(d.even_odd) | (u32::from(d.text) << 1);
        vals.extend_from_slice(&d.color);
        vals.push(d.opacity);
        vals.extend(d.rect.map(|x| x as f32));
        vals.push((first + d.segments.start * 4) as f32);
        vals.push(d.segments.len() as f32);
        vals.push(flags as f32);
    }
    for s in &v.segments {
        vals.extend_from_slice(s);
    }
    let bytes = vals.len() * 4;
    (Some(e.data(&vals)), bytes)
}

/// Draw `layer` (a text or shape layer at its output transform) onto `canvas` with `opacity`,
/// rasterised on the GPU. `false` = not handled here (draw it through the CPU's layer buffer).
pub(crate) fn draw(e: &mut Enc, r: &Renderer, ctx: &EvalCtx, layer: &Layer, canvas: &mut GpuImage, opacity: f32) -> bool {
    if !eligible(r, ctx, layer) {
        return false;
    }
    let Some(key) = r.vector_key(ctx, layer) else { return false };
    let cached = e.g.vectors.lock().ok().and_then(|mut p| p.get(key));
    let plan = match cached {
        Some(p) => p,
        None => {
            let v = r.vector_layer(ctx, layer);
            let (plan, bytes) = match &v {
                Some(v) => {
                    let (buf, bytes) = data(e, v);
                    if e.failed() {
                        // No buffer (the frame renders on the CPU): nothing to keep.
                        return false;
                    }
                    if bytes == usize::MAX {
                        (None, 0)
                    } else {
                        let origin = (-v.offset[0] as i32, -v.offset[1] as i32);
                        (Some(Arc::new(Plan { data: buf, origin, size: v.size, levels: v.levels })), bytes)
                    }
                }
                None => (None, 0),
            };
            if let Ok(mut p) = e.g.vectors.lock() {
                p.insert(key, plan.clone(), bytes);
            }
            plan
        }
    };
    let Some(plan) = plan else { return false };
    let Some(buf) = &plan.data else { return true };
    composite(e, r, layer, &plan, buf, canvas, opacity);
    true
}

/// `vector_blend` over the layer's area (in place when the canvas allows, as `ops::warp_q`).
fn composite(e: &mut Enc, r: &Renderer, layer: &Layer, plan: &Plan, buf: &wgpu::Buffer, canvas: &mut GpuImage, opacity: f32) {
    let levels = r.pipe().levels;
    let (cw, ch) = (canvas.width as i64, canvas.height as i64);
    let (bx, by) = (plan.origin.0 as i64, plan.origin.1 as i64);
    let (x0, y0) = (bx.max(0), by.max(0));
    let (x1, y1) = ((bx + plan.size.0 as i64).min(cw), (by + plan.size.1 as i64).min(ch));
    if x1 <= x0 || y1 <= y0 || opacity <= 0.0 {
        return;
    }
    let mut p = Params::default();
    p.u[0] = [crate::ops::mode_id(layer.blend_mode), 0, layer.id.0 as u32, 0];
    p.u[2] = [plan.origin.0 as u32, plan.origin.1 as u32, plan.size.0, plan.size.1];
    p.f[3] = [opacity, 1.0, levels.unwrap_or(0.0), 0.0];
    p.f[4] = [plan.levels.unwrap_or(0.0), TEXT_EDGE_GAMMA, 0.0, 0.0];
    let dummy = e.zeros(1, 1);
    if (levels.is_none() || canvas.levels == levels) && canvas.unique() {
        let (w, h) = ((x1 - x0) as u32, (y1 - y0) as u32);
        p.u[1] = [x0 as u32, y0 as u32, 0, 0];
        let area = e.scratch_area(w, h);
        e.pixels("vector_blend", &p, &dummy, Some(canvas), &area, Some(buf));
        e.copy_part(&area, canvas, (x0 as u32, y0 as u32), (w, h));
        canvas.levels = levels;
        return;
    }
    let mut out = e.scratch(canvas.width, canvas.height);
    e.pixels("vector_blend", &p, &dummy, Some(canvas), &out, Some(buf));
    out.levels = levels;
    *canvas = out;
}
