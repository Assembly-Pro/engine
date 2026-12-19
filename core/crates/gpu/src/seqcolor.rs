//! Non-plain sequences on the GPU ([`assembly_render::plan_color::ManagedPlan`]): HDR and
//! wide-gamut working spaces, and Composite in Linear Color off.
//!
//! The layers composite into the Rgba16Float accumulator as usual, which then holds linear light
//! in the sequence's working space (layers needing colour management arrive converted). With
//! Composite in Linear Color off the accumulator holds display-encoded colour instead: every
//! layer's colour is sRGB-encoded as it is drawn, so fixed-function "over" mixes encoded values
//! exactly as `blend::composite_in` does, and blend modes that read the destination decode it
//! first (`composite.wgsl`).
//!
//! `seqcolor.wgsl` then converts the accumulator for the output (decode, monitor transform or
//! export encoding). Captions are drawn after the monitor transform: the accumulator is first
//! converted into a second float target, the captions are composited onto it, and the resolve
//! encodes that. Without captions the conversion and the encoding run in one pass.
//!
//! Outputs: [`PlanOutput::Display`] goes to the usual RGBA8 output (what the UI shows);
//! [`PlanOutput::Working`] and [`PlanOutput::Encoded`] go to an Rgba16Float output (HDR values
//! and 10-bit signals keep their precision) read with [`GpuCompositor::read_output_f32`].

use assembly_color::ColorPipeline;
use assembly_render::plan_color::{ManagedPlan, PlanOutput, encode_transform};

use crate::{ACCUM_FORMAT, GpuCompositor, OUTPUT_FORMAT, Prepared, Target, tex_entry};

/// The float output format of [`PlanOutput::Working`] / [`PlanOutput::Encoded`] plans.
pub const HDR_OUTPUT_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

/// Pipelines and targets of the colour stage (made on the first managed plan).
pub(crate) struct SeqColor {
    bgl: wgpu::BindGroupLayout,
    to_float: wgpu::RenderPipeline,
    to_rgba8: wgpu::RenderPipeline,
    /// The accumulator after the monitor transform, captions composited onto it.
    graded: Option<Target>,
    /// The float output.
    pub(crate) hdr: Option<Target>,
}

/// Encodings of `seqcolor.wgsl`.
#[derive(Clone, Copy, PartialEq)]
enum Encoding {
    None = 0,
    Monitor = 1,
    Sdr = 2,
    Pq = 3,
    Hlg = 4,
    Linear = 5,
}

/// One pass of `seqcolor.wgsl`.
#[derive(Clone, Copy)]
struct Pass {
    decode_gamma: bool,
    stages: Option<(assembly_color::transform::OutputStages, bool)>,
    encoding: Encoding,
}

impl Pass {
    fn uniforms(&self) -> [f32; 24] {
        let mut u = [0.0f32; 24];
        u[0] = f32::from(u8::from(self.decode_gamma));
        u[4] = self.encoding as u32 as f32;
        if let Some((s, straight)) = self.stages {
            if let Some((sp, dp)) = s.tone {
                (u[1], u[5], u[6]) = (1.0, sp as f32, dp as f32);
            }
            if let Some(m) = s.matrix {
                u[2] = 1.0;
                for (r, row) in m.iter().enumerate() {
                    u[8 + 4 * r..11 + 4 * r].copy_from_slice(row);
                }
            }
            if let Some(l) = s.compress {
                u[3] = 1.0;
                u[20..23].copy_from_slice(&l);
            }
            u[7] = f32::from(u8::from(straight));
        }
        u
    }

    fn is_noop(&self) -> bool {
        !self.decode_gamma && self.stages.is_none() && self.encoding == Encoding::None
    }
}

fn pipeline(device: &wgpu::Device, module: &wgpu::ShaderModule, layout: &wgpu::PipelineLayout, format: wgpu::TextureFormat) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("seq-color"),
        layout: Some(layout),
        vertex: wgpu::VertexState { module, entry_point: Some("vs_full"), compilation_options: Default::default(), buffers: &[] },
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some("fs_out"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL })],
        }),
        multiview_mask: None,
        cache: None,
    })
}

impl SeqColor {
    fn new(device: &wgpu::Device) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("assembly-seqcolor"),
            source: wgpu::ShaderSource::Wgsl(include_str!("seqcolor.wgsl").into()),
        });
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("seq-color"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                    count: None,
                },
                tex_entry(1),
            ],
        });
        let layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("seq-color"), bind_group_layouts: &[Some(&bgl)], immediate_size: 0 });
        let to_float = pipeline(device, &module, &layout, ACCUM_FORMAT);
        let to_rgba8 = pipeline(device, &module, &layout, OUTPUT_FORMAT);
        SeqColor { bgl, to_float, to_rgba8, graded: None, hdr: None }
    }
}

/// The encoding of `output` for the working space of `color`.
fn output_encoding(output: PlanOutput, color: &ColorPipeline) -> Encoding {
    match output {
        PlanOutput::Display => Encoding::Monitor,
        PlanOutput::Working => Encoding::None,
        PlanOutput::Encoded => match color.working.output_space().curve() {
            assembly_color::Curve::Pq => Encoding::Pq,
            assembly_color::Curve::Hlg => Encoding::Hlg,
            assembly_color::Curve::Linear => Encoding::Linear,
            _ => Encoding::Sdr,
        },
    }
}

impl GpuCompositor {
    /// Composite a managed plan; returns the output view (RGBA8 for a Display output, else the
    /// Rgba16Float output) and its size.
    pub(crate) fn composite_managed(&mut self, m: &ManagedPlan, prep: Option<&[Option<Prepared>]>) -> (wgpu::TextureView, (u32, u32)) {
        let (w, h) = ((m.width as u32).max(1), (m.height as u32).max(1));
        let n = m.layers.len();
        let (lp, op) = match prep {
            Some(p) => (p.get(..n), p.get(n..)),
            None => (None, None),
        };
        self.mix_pool.clear();
        let mut accum = self.accum.take();
        let accum_view = self.draw_layers_with(w, h, &m.layers, lp, &mut accum, 0, !m.linear, false);
        let mut stage = self.seqcolor.take().unwrap_or_else(|| SeqColor::new(&self.device));
        // 1 + 2: what has to happen before the captions
        let display = m.display_transform().then(|| (assembly_render::colorman::display_transform(&m.color).stages(), true));
        let before = Pass { decode_gamma: !m.linear, stages: display, encoding: Encoding::None };
        // 2 (export) + 3: after them
        let encoded = (m.output == PlanOutput::Encoded).then(|| (encode_transform(&m.color).stages(), false));
        let after = Pass { decode_gamma: false, stages: encoded, encoding: output_encoding(m.output, &m.color) };
        let (source, pass) = if m.overlay.is_empty() {
            // one pass does it all
            (accum_view, Pass { decode_gamma: before.decode_gamma, stages: before.stages.or(after.stages), encoding: after.encoding })
        } else if before.is_noop() {
            // captions straight onto the accumulator
            (self.draw_layers_with(w, h, &m.overlay, op, &mut accum, 0, false, true), after)
        } else {
            let graded = GpuCompositor::target(&self.device, &mut stage.graded, w, h, ACCUM_FORMAT, wgpu::TextureUsages::empty());
            self.color_pass(&stage, &stage.to_float, &accum_view, &graded, before);
            let mut slot = stage.graded.take();
            let v = self.draw_layers_with(w, h, &m.overlay, op, &mut slot, 0, false, true);
            stage.graded = slot;
            (v, after)
        };
        self.accum = accum;
        let out = if m.output == PlanOutput::Display {
            let v = GpuCompositor::target(&self.device, &mut self.output, w, h, OUTPUT_FORMAT, wgpu::TextureUsages::COPY_SRC);
            self.color_pass(&stage, &stage.to_rgba8, &source, &v, pass);
            v
        } else {
            let v = GpuCompositor::target(&self.device, &mut stage.hdr, w, h, HDR_OUTPUT_FORMAT, wgpu::TextureUsages::COPY_SRC);
            self.color_pass(&stage, &stage.to_float, &source, &v, pass);
            v
        };
        self.seqcolor = Some(stage);
        (out, (w, h))
    }

    fn color_pass(&self, stage: &SeqColor, pipeline: &wgpu::RenderPipeline, src: &wgpu::TextureView, dst: &wgpu::TextureView, pass: Pass) {
        let buf = self.uniform_buffer(&pass.uniforms());
        let bg = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("seq-color"),
            layout: &stage.bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(src) },
            ],
        });
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("assembly-seq-color") });
        {
            let mut rp = crate::accum_pass(&mut enc, dst, wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT));
            rp.set_pipeline(pipeline);
            rp.set_bind_group(0, &bg, &[]);
            rp.draw(0..3, 0..1);
        }
        self.queue.submit([enc.finish()]);
    }

    /// Read the float output of the last [`PlanOutput::Working`] / [`PlanOutput::Encoded`] plan
    /// as RGBA f32 (premultiplied linear working-space light, or the encoded signal with alpha).
    pub fn read_output_f32(&self) -> Option<(u32, u32, Vec<f32>)> {
        let (tex, _, (w, h)) = self.seqcolor.as_ref()?.hdr.as_ref()?;
        let bytes = self.read_texture(tex, (*w, *h), 8)?;
        Some((*w, *h, bytes.as_chunks::<2>().0.iter().map(|b| f16_to_f32(u16::from_le_bytes(*b))).collect()))
    }

    /// The texels of a `w`×`h` texture with `bpp` bytes per pixel, rows packed.
    fn read_texture(&self, tex: &wgpu::Texture, (w, h): (u32, u32), bpp: u32) -> Option<Vec<u8>> {
        let row = (w * bpp).div_ceil(256) * 256;
        let buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback-f16"),
            size: u64::from(row) * u64::from(h),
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
        let mut out = Vec::with_capacity((w * h * bpp) as usize);
        for y in 0..h {
            out.extend_from_slice(data.get((y * row) as usize..(y * row + w * bpp) as usize)?);
        }
        drop(data);
        buf.unmap();
        Some(out)
    }
}

/// IEEE half → f32.
pub fn f16_to_f32(h: u16) -> f32 {
    let sign = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let e = i32::from((h >> 10) & 0x1f);
    let m = f32::from(h & 0x3ff);
    match e {
        0 => sign * m * 2f32.powi(-24),
        31 if m == 0.0 => sign * f32::INFINITY,
        31 => f32::NAN,
        _ => sign * (1.0 + m / 1024.0) * 2f32.powi(e - 15),
    }
}

#[cfg(test)]
#[path = "seqcolor_tests.rs"]
mod tests;
