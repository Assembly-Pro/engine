//! Adjustment layers ([`LayerFx::backdrop`]): the effect stage runs on the composite of the
//! layers under the adjustment layer instead of a decoded frame. The accumulator so far is drawn
//! into the working image (same source draw as a layer's frame, at the identity), the effects run
//! as compute passes, and the result is drawn back over the accumulator with the layer's opacity
//! and blend mode (`assembly_render::plan::execute_cpu` is the reference). Devices without an
//! effect stage read the composite back and run the effects on the CPU.
//!
//! With Composite in Linear Color off (`seqcolor`, a display-encoded accumulator) the adjustment
//! layer still works in linear light, as `render_seq_tracks` does: the source draw decodes the
//! accumulator (`composite.wgsl` `p3.z`), and the result is composited by `fs_blend` (which decodes
//! the backdrop and re-encodes) — for Normal too ([`reads_destination`]).

use std::sync::Arc;

use assembly_frame::VideoFrame;
use assembly_render::Blend;
use assembly_render::plan::{LayerFx, PlanLayer};

use crate::{GpuCompositor, Prepared, SrcInfo, Target, fx};

pub(crate) fn is_backdrop(l: &PlanLayer) -> bool {
    l.fx.as_ref().is_some_and(|f| f.backdrop)
}

/// Whether layer `l` is drawn by `fs_blend` (reading the accumulator under it): blend modes that
/// read the destination, and a Normal adjustment layer over a display-encoded (`gamma`)
/// accumulator, which composites in linear light.
pub(crate) fn reads_destination(l: &PlanLayer, gamma: bool) -> bool {
    l.blend.reads_destination() || gamma && l.blend == Blend::Normal && is_backdrop(l)
}

/// IEEE half → f32.
fn f16_to_f32(h: u16) -> f32 {
    let sign = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exp = ((h >> 10) & 0x1f) as i32;
    let mant = (h & 0x3ff) as f32;
    sign * match exp {
        0 => mant * (2.0f32).powi(-24),
        31 if mant == 0.0 => f32::INFINITY,
        31 => f32::NAN,
        _ => (1.0 + mant / 1024.0) * (2.0f32).powi(exp - 15),
    }
}

impl GpuCompositor {
    /// The effect-stage job of an adjustment layer: its source is the accumulator `accum`.
    /// `gamma`: the accumulator holds display-encoded colour (decoded as it is drawn).
    pub(crate) fn backdrop_job(&mut self, l: &PlanLayer, lfx: &LayerFx, accum: &wgpu::TextureView, out: (u32, u32), gamma: bool) -> Option<fx::FxJob> {
        let canvas = SrcInfo { kind: 1, code_scale: 1.0, chroma: out, size: out, color: l.frame.color, turns: 0 };
        let mut su = Self::uniforms(&canvas, &assembly_geom::Affine::IDENTITY, 1.0, Blend::Normal, (lfx.size.0.max(1), lfx.size.1.max(1)));
        su[26] = f32::from(u8::from(gamma));
        let sbuf = self.uniform_buffer(&su);
        let sbg = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("adjust-source"),
            layout: &self.layer_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: sbuf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(accum) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&self.dummy) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&self.dummy) },
            ],
        });
        self.fx.as_mut()?.job(&self.device, &self.queue, lfx, sbg, &self.dummy, 0)
    }

    /// Without an effect stage: composite the layers under adjustment layer `i`, read them back,
    /// run its effects and composite the result on the CPU (in linear light), and draw the plan
    /// with that picture in place of those layers (`gamma`: a display-encoded accumulator).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw_backdrop_on_cpu(
        &mut self,
        w: u32,
        h: u32,
        layers: &[PlanLayer],
        prep: Option<&[Option<Prepared>]>,
        accum: &mut Option<Target>,
        depth: u32,
        gamma: bool,
        i: usize,
    ) -> wgpu::TextureView {
        let (under, rest) = (layers.get(..i).unwrap_or_default(), layers.get(i..).unwrap_or_default());
        let mut tmp = None;
        self.draw_layers_with(w, h, under, prep.map(|p| p.get(..i).unwrap_or_default()), &mut tmp, depth, gamma, false);
        let n = (w as usize) * (h as usize) * 4;
        let px = tmp.as_ref().and_then(|t| self.read_rgba16f(&t.0, w, h)).filter(|px| px.len() == n).unwrap_or_else(|| vec![0.0; n]);
        let mut canvas = assembly_render::Image { w: w as usize, h: h as usize, px };
        if gamma {
            assembly_render::blend::decode_gamma(&mut canvas);
        }
        if let Some((l, fx)) = rest.first().and_then(|l| Some((l, l.fx.as_ref()?))) {
            let mut adjusted = canvas.clone();
            for op in &fx.ops {
                op.apply_with(&mut adjusted, fx.unclamped);
            }
            assembly_render::blend::composite(&mut canvas, &adjusted, l.opacity, l.blend);
        }
        let mut list = Vec::with_capacity(rest.len());
        list.push(PlanLayer::new(Arc::new(VideoFrame::rgba_f32(w, h, canvas.px)), assembly_geom::Affine::IDENTITY, 1.0, Blend::Normal));
        list.extend_from_slice(rest.get(1..).unwrap_or_default());
        let prep_list: Option<Vec<Option<Prepared>>> = prep.map(|p| std::iter::once(None).chain(p.get(i + 1..).unwrap_or_default().iter().cloned()).collect());
        self.draw_layers_with(w, h, &list, prep_list.as_deref(), accum, depth, gamma, false)
    }

    /// An `Rgba16Float` texture read back as f32 RGBA.
    fn read_rgba16f(&self, tex: &wgpu::Texture, w: u32, h: u32) -> Option<Vec<f32>> {
        let row = (w * 8).div_ceil(256) * 256;
        let buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("adjust-readback"),
            size: (row * h) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = self.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture: tex, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo { buffer: &buf, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(h) } },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        self.queue.submit([enc.finish()]);
        let slice = buf.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        rx.recv().ok()?.ok()?;
        let data = slice.get_mapped_range().ok()?;
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            let r = data.get((y * row) as usize..(y * row + w * 8) as usize)?;
            out.extend(r.as_chunks::<2>().0.iter().map(|b| f16_to_f32(u16::from_le_bytes(*b))));
        }
        drop(data);
        buf.unmap();
        Some(out)
    }
}

#[cfg(test)]
#[path = "adjust2_tests.rs"]
mod adjust2_tests;
