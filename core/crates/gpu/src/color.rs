//! The colour input stage: a colour-managed layer ([`PlanLayer::color`]: HLG / PQ / BT.2020 /
//! Display P3 / camera log media) is converted from its uploaded planes into a linear
//! premultiplied `Rgba16Float` image of the frame's size, one fragment per source pixel
//! (`color.wgsl`, the maths of [`assembly_color::InputTransform`] with the same lookup tables),
//! and then drawn like any linear float layer (effects, blend modes, transitions included). The
//! CPU reference is [`assembly_render::plan::LayerColor::decode`].
//!
//! The tables of each transform are uploaded once ([`TABLE_W`]-wide `R32Float` rows); the last
//! few converted frames are kept, so a paused frame or a still converts once.

use std::collections::HashMap;

use assembly_color::{DecodeTable, InputGpu, SdrGpu};
use assembly_frame::{PixelData, VideoFrame};
use assembly_render::Blend;
use assembly_render::plan::LayerColor;

use crate::{ACCUM_FORMAT, GpuCompositor, SrcInfo, tex_entry};

/// Width of the table texture (WebGL2-class devices allow 2048).
const TABLE_W: usize = 2048;
/// Converted frames kept (a 4K one is 66 MB).
const KEEP: usize = 3;

struct Converted {
    key: ((usize, u32, u32), u64),
    tex: wgpu::Texture,
    view: wgpu::TextureView,
    last_used: u64,
    /// Keeps the source buffer alive while cached (its address is part of the key).
    _pixels: PixelData,
}

pub(crate) struct ColorStage {
    pipeline: wgpu::RenderPipeline,
    bgl: wgpu::BindGroupLayout,
    /// Per transform key: its tables and parameters.
    tables: HashMap<u64, (wgpu::TextureView, wgpu::Buffer)>,
    converted: Vec<Converted>,
    clock: u64,
}

/// Rows of the table texture: each table as (lo, hi, n, first row).
fn pack(tables: &[&DecodeTable]) -> (Vec<f32>, Vec<[f32; 4]>, u32) {
    let mut data = Vec::new();
    let mut desc = Vec::new();
    for t in tables {
        let row = data.len() / TABLE_W;
        desc.push([t.lo, t.hi, t.values.len() as f32, row as f32]);
        data.extend_from_slice(&t.values);
        data.resize(data.len().div_ceil(TABLE_W) * TABLE_W, 0.0);
    }
    let rows = (data.len() / TABLE_W) as u32;
    (data, desc, rows)
}

/// The `CP` uniform of `color.wgsl` and the table texture data.
fn params(g: &InputGpu) -> ([f32; 52], Vec<f32>, u32) {
    let empty = DecodeTable { lo: 0.0, hi: 1.0, values: vec![0.0, 0.0] };
    let tone = g.tone.as_ref().map_or(&empty, |t| &t.table);
    let (sdr_tone, disp) = match &g.sdr {
        Some((SdrGpu::Pq { tone, display }, _)) => (&tone.table, display),
        _ => (&empty, &empty),
    };
    let (data, desc, rows) = pack(&[&g.table, tone, sdr_tone, disp]);
    let mut u = [0f32; 52];
    for (i, d) in desc.iter().enumerate() {
        u[i * 4..i * 4 + 4].copy_from_slice(d);
    }
    let sdr_mode = match &g.sdr {
        None => 0.0,
        Some((SdrGpu::Pq { .. }, _)) => 1.0,
        Some((SdrGpu::Hlg, _)) => 2.0,
    };
    let b = |v: bool| if v { 1.0 } else { 0.0 };
    u[16..20].copy_from_slice(&[b(g.pixel_stage), b(g.identity_matrix), b(g.compress), sdr_mode]);
    let (ts, td) = g.tone.as_ref().map_or((0.0, 0.0), |t| (t.src_peak_nits, t.dst_peak_nits));
    let (ss, sd) = match &g.sdr {
        Some((SdrGpu::Pq { tone, .. }, _)) => (tone.src_peak_nits, tone.dst_peak_nits),
        _ => (0.0, 0.0),
    };
    u[20..24].copy_from_slice(&[ts, td, ss, sd]);
    if let Some((l, k)) = g.hlg {
        u[24..28].copy_from_slice(&[l[0], l[1], l[2], k]);
    }
    if let Some(l) = g.desaturate {
        u[28..32].copy_from_slice(&[l[0], l[1], l[2], 1.0]);
    }
    if let Some((_, l)) = &g.sdr {
        u[32..35].copy_from_slice(l);
    }
    for (r, row) in g.matrix.iter().enumerate() {
        u[36 + r * 4..39 + r * 4].copy_from_slice(row);
    }
    (u, data, rows)
}

impl ColorStage {
    pub(crate) fn new(device: &wgpu::Device) -> Self {
        let src = format!("{}\n{}", include_str!("composite.wgsl"), include_str!("color.wgsl"));
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("assembly-color"), source: wgpu::ShaderSource::Wgsl(src.into()) });
        let uniform = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
            ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
            count: None,
        };
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("color-input"),
            entries: &[uniform(0), tex_entry(1), tex_entry(2), tex_entry(3), uniform(5), tex_entry(6)],
        });
        let pl =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("color-input"), bind_group_layouts: &[Some(&bgl)], immediate_size: 0 });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("color-input"),
            layout: Some(&pl),
            vertex: wgpu::VertexState { module: &shader, entry_point: Some("vs_full"), compilation_options: Default::default(), buffers: &[] },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_color"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState { format: ACCUM_FORMAT, blend: None, write_mask: wgpu::ColorWrites::ALL })],
            }),
            multiview_mask: None,
            cache: None,
        });
        ColorStage { pipeline, bgl, tables: HashMap::new(), converted: Vec::new(), clock: 0 }
    }

    fn tables(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, color: &LayerColor) -> (wgpu::TextureView, wgpu::Buffer) {
        if let Some(t) = self.tables.get(&color.key) {
            return t.clone();
        }
        let (u, data, rows) = params(&color.transform.gpu());
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("color-tables"),
            size: wgpu::Extent3d { width: TABLE_W as u32, height: rows.max(1), depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let bytes: Vec<u8> = data.iter().flat_map(|v| v.to_le_bytes()).collect();
        queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &tex, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            &bytes,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(TABLE_W as u32 * 4), rows_per_image: Some(rows) },
            wgpu::Extent3d { width: TABLE_W as u32, height: rows, depth_or_array_layers: 1 },
        );
        let ubytes: Vec<u8> = u.iter().flat_map(|v| v.to_le_bytes()).collect();
        let buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("color-params"),
            size: ubytes.len() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&buf, 0, &ubytes);
        // (a handful of transforms per project; drop them all if a session collects many)
        if self.tables.len() >= 64 {
            self.tables.clear();
        }
        let t = (tex.create_view(&Default::default()), buf);
        self.tables.insert(color.key, t.clone());
        t
    }
}

impl GpuCompositor {
    /// The uploaded frame `key` of a colour-managed layer converted to working linear
    /// premultiplied RGBA (cached), with the source description to draw it by.
    pub(crate) fn color_input(&mut self, frame: &VideoFrame, key: (usize, u32, u32), color: &LayerColor) -> Option<(SrcInfo, wgpu::TextureView)> {
        let src = self.src_info(frame, key)?;
        let views = self.uploads.get(&key)?.views.clone();
        let (w, h) = (frame.width.max(1), frame.height.max(1));
        let drawn = SrcInfo { kind: 1, code_scale: 1.0, chroma: (w, h), size: (w, h), color: frame.color, turns: 0 };
        let stage = self.color.get_or_insert_with(|| ColorStage::new(&self.device));
        stage.clock += 1;
        let ckey = (key, color.key);
        if let Some(c) = stage.converted.iter_mut().find(|c| c.key == ckey) {
            c.last_used = stage.clock;
            return Some((drawn, c.view.clone()));
        }
        // reuse the least recently used texture when it has this size
        let reuse = if stage.converted.len() >= KEEP {
            let i = stage.converted.iter().enumerate().min_by_key(|(_, c)| c.last_used).map(|(i, _)| i)?;
            Some(stage.converted.swap_remove(i)).filter(|c| c.tex.size().width == w && c.tex.size().height == h)
        } else {
            None
        };
        let (tex, view) = match reuse {
            Some(c) => (c.tex, c.view),
            None => {
                let tex = self.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("color-input"),
                    size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: ACCUM_FORMAT,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
                    view_formats: &[],
                });
                let view = tex.create_view(&Default::default());
                (tex, view)
            }
        };
        let (tables, params) = stage.tables(&self.device, &self.queue, color);
        // the frame's own uniforms with transfer = linear: `sample` returns the R'G'B' signal
        let mut u = Self::uniforms(&src, &assembly_geom::Affine::IDENTITY, 1.0, Blend::Normal, (w, h));
        u[15] = 1.0;
        let ubuf = self.uniform_buffer(&u);
        let stage = self.color.as_mut()?;
        let bg = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("color-input"),
            layout: &stage.bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: ubuf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&views[0]) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&views[1]) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&views[2]) },
                wgpu::BindGroupEntry { binding: 5, resource: params.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 6, resource: wgpu::BindingResource::TextureView(&tables) },
            ],
        });
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("assembly-color-input") });
        {
            let mut pass = crate::accum_pass(&mut enc, &view, wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT));
            pass.set_pipeline(&stage.pipeline);
            pass.set_bind_group(0, &bg, &[]);
            pass.draw(0..3, 0..1);
        }
        self.queue.submit([enc.finish()]);
        stage.converted.push(Converted { key: ckey, tex, view: view.clone(), last_used: stage.clock, _pixels: frame.data.clone() });
        Some((drawn, view))
    }
}

/// Convenience for tests: a frame's colour-managed conversion read back as linear premultiplied
/// RGBA f32 (the CPU reference is `LayerColor::decode(frame, 1)`).
#[cfg(test)]
pub(crate) fn convert_readback(c: &mut GpuCompositor, frame: &std::sync::Arc<VideoFrame>, color: &LayerColor) -> Option<Vec<f32>> {
    let key = c.upload(frame, None);
    let (_, view) = c.color_input(frame, key, color)?;
    let tex = view.texture();
    let (w, h) = (frame.width, frame.height);
    let row = (w * 8).div_ceil(256) * 256;
    let buf = c.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("color-readback"),
        size: (row * h) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut enc = c.device.create_command_encoder(&Default::default());
    enc.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo { texture: tex, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
        wgpu::TexelCopyBufferInfo { buffer: &buf, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(h) } },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
    c.queue.submit([enc.finish()]);
    let slice = buf.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    let _ = c.device.poll(wgpu::PollType::wait_indefinitely());
    rx.recv().ok()?.ok()?;
    let data = slice.get_mapped_range().ok()?;
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        let r = data.get((y * row) as usize..(y * row + w * 8) as usize)?;
        out.extend(r.as_chunks::<2>().0.iter().map(|b| f16_to_f32(u16::from_le_bytes(*b))));
    }
    Some(out)
}

#[cfg(test)]
fn f16_to_f32(h: u16) -> f32 {
    let s = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let e = ((h >> 10) & 0x1f) as i32;
    let m = (h & 0x3ff) as f32;
    if e == 0 {
        s * m * 2f32.powi(-24)
    } else if e == 31 {
        s * f32::INFINITY
    } else {
        s * (1.0 + m / 1024.0) * 2f32.powi(e - 15)
    }
}
