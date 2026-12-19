//! The wgpu compositor.
//!
//! Executes a [`FramePlan`](assembly_render::plan::FramePlan) on the GPU: every layer's source is
//! uploaded as textures (Y/Cb/Cr planes stay YUV — conversion to linear RGB happens per pixel in
//! the shader), drawn as a transformed quad with premultiplied "over" blending into a Rgba16Float
//! accumulator, then resolved over black into an sRGB `Rgba8UnormSrgb` texture that the UI
//! registers as a native texture. Uploads are cached by pixel-buffer identity, so a paused frame or
//! a still costs nothing.
//!
//! Every blend mode of [`assembly_render::Blend`] runs here. Normal and Dissolve (whose per-pixel
//! pattern is the CPU's 64-bit hash, reproduced in WGSL) use fixed-function "over" blending. The
//! other 25 modes need the colour under the layer: before such a layer is drawn, the accumulator
//! region under its quad is copied into a backdrop texture, and the fragment shader composites
//! with the CPU reference's math (`assembly_render::blend::composite`: sRGB-encoded straight
//! colour, W3C formulas, back to linear) and writes the result. Only those layers pay the copy.
//!
//! A layer carrying standard effects ([`assembly_render::plan::LayerFx`]) goes through the
//! effect stage ([`fx`]) first: its source is drawn into an `Rgba32Float` working image, the
//! effects run as compute passes in WGSL with the CPU reference's math
//! (`assembly_render::gpufx::FxOp::apply`), and the result is drawn like any RGBA layer. Layers
//! without effects take the single draw above. An adjustment layer (`LayerFx::backdrop`) runs the
//! same stage on the accumulator so far instead of a frame (`adjust.rs`).
//!
//! Layers that need converting before upload (linear f32 RGBA from CPU-rendered layers, 16-bit
//! YUV such as ProRes) are converted to half floats by [`prepare`], which frame workers run off the
//! UI thread; [`GpuCompositor::composite_prepared`] then only copies bytes into textures.
//!
//! The CPU plan executor (`assembly_render::plan::execute_cpu`) is the oracle; tests compare.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable))]

use std::collections::HashMap;
use std::sync::Arc;

use rayon::prelude::*;

use assembly_color::{Matrix, Range, Transfer};
use assembly_frame::{Chroma, PixelData, VideoFrame};
use assembly_render::Blend;
use assembly_render::plan::{FramePlan, PlanLayer};

pub mod adapter;
mod adjust;
mod color;
pub mod fx;
pub mod lut;
pub mod mask;
pub mod native;
pub mod seqcolor;
pub use lut::GpuLut;
pub use mask::GpuMask;
pub use native::{ImportedPlanes, SurfaceImporter, register_surface_importer, wanted_features};

/// Output texture format: gamma-encoded RGBA8 (what egui expects of native textures); the resolve
/// shader applies the sRGB encoding.
pub const OUTPUT_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const ACCUM_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

type Target = (wgpu::Texture, wgpu::TextureView, (u32, u32));

struct Uploaded {
    views: [wgpu::TextureView; 3],
    /// Plane textures from the [`TexturePool`], returned to it when the upload is evicted
    /// (imported textures are not pooled: they share a decoder's memory).
    pooled: Vec<PooledTexture>,
    kind: u32,
    code_scale: f32,
    chroma: (u32, u32),
    last_used: u64,
    /// The uploaded pixel buffers, kept alive while cached: the cache key is the buffer address,
    /// and a freed buffer's address can be reused by a different frame (stale texture).
    _pixels: PixelData,
}

pub struct GpuCompositor {
    device: wgpu::Device,
    queue: wgpu::Queue,
    layer_pipeline: wgpu::RenderPipeline,
    /// Blend modes that read the destination: `fs_blend`, no fixed-function blending.
    blend_pipeline: wgpu::RenderPipeline,
    final_pipeline: wgpu::RenderPipeline,
    layer_bgl: wgpu::BindGroupLayout,
    blend_bgl: wgpu::BindGroupLayout,
    final_bgl: wgpu::BindGroupLayout,
    /// Two-input transitions (`mix.wgsl`).
    mix_pipeline: wgpu::RenderPipeline,
    mix_bgl: wgpu::BindGroupLayout,
    /// Per transition (or nested sequence) in the frame, in drawing order: its A canvas, B
    /// canvas, mixed result and the first pass of a two-pass mix ([`MIX_SLOTS`] each).
    mix_pool: Vec<Option<Target>>,
    /// What each pooled mix result was drawn from: an identical mix reuses its texture.
    mix_drawn: Vec<Option<MixSig>>,
    /// The next mix of the frame being composited (index into the pool).
    mix_next: usize,
    accum: Option<Target>,
    /// Copy of the accumulator under a blend-mode layer (allocated on first use).
    backdrop: Option<(wgpu::Texture, wgpu::TextureView, (u32, u32))>,
    output: Option<(wgpu::Texture, wgpu::TextureView, (u32, u32))>,
    uploads: HashMap<(usize, u32, u32), Uploaded>,
    clock: u64,
    /// `clock` when the current composite began: uploads used since may still be drawn by it.
    frame_clock: u64,
    /// Plane textures of evicted uploads, reused for new uploads of the same size and format.
    pool: TexturePool,
    dummy: wgpu::TextureView,
    /// The effect stage (None on devices without compute shaders or storage textures: layers
    /// with effects are then rendered on the CPU here).
    fx: Option<fx::FxStage>,
    /// The colour stage of non-plain sequences (made on first use).
    seqcolor: Option<seqcolor::SeqColor>,
    /// The colour input stage of colour-managed layers (created on first use).
    color: Option<color::ColorStage>,
    /// Total bytes uploaded (stats).
    pub uploaded_bytes: u64,
    /// Transition / nested-sequence canvases drawn (stats; a reused one doesn't count).
    pub mixes_drawn: u64,
    /// Plane textures created / reused from the pool / imported without a copy (stats).
    pub textures_created: u64,
    pub textures_reused: u64,
    pub planes_imported: u64,
}

/// A plane texture with its key in the pool.
struct PooledTexture {
    key: (u32, u32, wgpu::TextureFormat),
    texture: wgpu::Texture,
    /// Its pixel bytes.
    bytes: usize,
}

/// Idle plane textures by (width, height, format). Playback uploads a new frame per refresh;
/// reusing the textures of frames evicted from the upload cache saves allocating (and the driver
/// zeroing) three textures per frame.
#[derive(Default)]
struct TexturePool {
    idle: HashMap<(u32, u32, wgpu::TextureFormat), Vec<(wgpu::Texture, usize)>>,
    /// Pixel bytes of the idle textures.
    bytes: usize,
}

/// Idle textures kept per (size, format).
const POOL_PER_KEY: usize = 8;
/// Most pixel bytes of idle textures kept in all: layers of many sizes (a LARP show's partly built pages, one size per
/// page) each kept up to [`POOL_PER_KEY`] before, so a long show piled up textures of sizes never asked for again.
const POOL_BYTES: usize = 512 << 20;

/// Uploads kept cached between composites (a frame drawing more keeps all of its own).
const MAX_UPLOADS: usize = 24;

impl TexturePool {
    fn take(&mut self, key: (u32, u32, wgpu::TextureFormat)) -> Option<wgpu::Texture> {
        let v = self.idle.get_mut(&key)?;
        let (t, bytes) = v.pop()?;
        if v.is_empty() {
            self.idle.remove(&key);
        }
        self.bytes = self.bytes.saturating_sub(bytes);
        Some(t)
    }

    fn give(&mut self, t: PooledTexture) {
        if self.bytes.saturating_add(t.bytes) > POOL_BYTES {
            return;
        }
        let v = self.idle.entry(t.key).or_default();
        if v.len() < POOL_PER_KEY {
            v.push((t.texture, t.bytes));
            self.bytes = self.bytes.saturating_add(t.bytes);
        }
    }
}

fn tex_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: false },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

/// f32 → IEEE half (round to nearest even; subnormal halves round half up), no dependency needed.
/// Every case is computed and then selected, without branches, so the conversion loops vectorise
/// (P2: the same bits as the branchy version it replaced, checked for all 2^32 inputs by
/// `half_float_matches_the_reference_for_every_input`).
#[inline]
pub fn f32_to_f16(v: f32) -> u16 {
    let x = v.to_bits();
    let sign = (x >> 16) & 0x8000;
    let exp = (x >> 23) & 0xff;
    let mant = x & 0x7f_ffff;
    let e = exp as i32 - 112; // half exponent
    // normal: round to nearest even; a carry out of the mantissa moves into the exponent
    let normal = ((e.max(0) as u32) << 10).wrapping_add((mant + 0xfff + ((mant >> 13) & 1)) >> 13);
    // subnormal half: shift the full mantissa (shift clamped so lanes outside the range stay defined)
    let m = (mant | 0x80_0000) >> (1 - e).clamp(1, 31) as u32;
    let sub = (m >> 13) + ((m >> 12) & 1);
    let nan = 0x7c00 | if mant != 0 { 0x200 } else { 0 };
    let h = if exp == 0xff {
        nan
    } else if e >= 0x1f {
        0x7c00
    } else if e < -10 {
        0
    } else if e <= 0 {
        sub
    } else {
        normal
    };
    (sign | h) as u16
}

/// Half-float texel data for one frame (one byte vector per plane), converted off the UI thread.
/// 8-bit frames need no conversion and have none. A transition or nested-sequence layer also
/// carries its sides' layers, converted the same way ([`prepare`]).
#[derive(Clone, Debug, Default)]
pub struct Prepared {
    planes: Vec<Arc<[u8]>>,
    /// The A and B layers of the layer's mix (index-aligned with `LayerMix::a` / `b`).
    sides: Option<Arc<[Vec<Option<Prepared>>; 2]>>,
}

impl Prepared {
    pub fn bytes(&self) -> usize {
        let sides = self.sides.iter().flat_map(|s| s.iter().flatten()).flatten().map(Prepared::bytes).sum::<usize>();
        self.planes.iter().map(|p| p.len()).sum::<usize>() + sides
    }
}

/// [`Prepared`] data for every layer of a plan (index-aligned with its layers), or for the
/// fallback image of a [`FramePlan::Image`].
#[derive(Clone, Debug, Default)]
pub struct PreparedPlan {
    layers: Vec<Option<Prepared>>,
    image: Option<Prepared>,
}

impl PreparedPlan {
    pub fn bytes(&self) -> usize {
        self.layers.iter().flatten().chain(&self.image).map(Prepared::bytes).sum()
    }
}

/// Values per parallel chunk when converting.
const CHUNK: usize = 1 << 15;

fn f32_to_f16_bytes(v: &[f32]) -> Vec<u8> {
    let mut out = vec![0u8; v.len() * 2];
    out.par_chunks_mut(CHUNK * 2).zip(v.par_chunks(CHUNK)).for_each(|(o, s)| {
        for (o, x) in o.as_chunks_mut::<2>().0.iter_mut().zip(s) {
            o.copy_from_slice(&f32_to_f16(*x).to_le_bytes());
        }
    });
    out
}

/// Half floats of `code / 2^bits` for every 16-bit code (built once per bit depth).
fn code_table(bits: u32) -> &'static [[u8; 2]] {
    static TABLES: [std::sync::OnceLock<Vec<[u8; 2]>>; 17] = [const { std::sync::OnceLock::new() }; 17];
    let bits = bits.min(16);
    TABLES[bits as usize].get_or_init(|| {
        let scale = (1u32 << bits) as f32;
        (0..=u16::MAX as u32).map(|c| f32_to_f16(c as f32 / scale).to_le_bytes()).collect()
    })
}

/// `code / 2^bits` as half floats, through a per-code table (same values as converting each sample).
fn codes_to_f16_bytes(v: &[u16], bits: u32) -> Vec<u8> {
    let table = code_table(bits);
    let mut out = vec![0u8; v.len() * 2];
    out.par_chunks_mut(CHUNK * 2).zip(v.par_chunks(CHUNK)).for_each(|(o, s)| {
        for (o, c) in o.as_chunks_mut::<2>().0.iter_mut().zip(s) {
            o.copy_from_slice(&table[*c as usize]);
        }
    });
    out
}

/// Convert a frame's texels for upload (None when it uploads as it is).
pub fn prepare_frame(f: &VideoFrame) -> Option<Prepared> {
    match &f.data {
        PixelData::RgbaF32(d) => Some(Prepared { planes: vec![f32_to_f16_bytes(d).into()], sides: None }),
        PixelData::Yuv16 { planes, bits, .. } => Some(Prepared { planes: planes.iter().map(|p| codes_to_f16_bytes(p, *bits).into()).collect(), sides: None }),
        // (native pictures are imported, or read back and uploaded as 8-bit / converted then)
        PixelData::Rgba8(_) | PixelData::Yuv8 { .. } | PixelData::Native(_) => None,
    }
}

/// Convert every layer of a plan for upload, the layers of transitions and nested sequences
/// included (at any depth). Thread-safe and GPU-free: run it on a worker.
pub fn prepare(plan: &FramePlan) -> PreparedPlan {
    let none = |_: &Arc<VideoFrame>| None;
    match plan {
        FramePlan::Layers { layers, .. } => PreparedPlan { layers: layers.iter().map(|l| prepare_layer(l, &none, 0)).collect(), image: None },
        FramePlan::Image(img) => PreparedPlan { layers: Vec::new(), image: Some(Prepared { planes: vec![f32_to_f16_bytes(&img.px).into()], sides: None }) },
        FramePlan::Managed(m) => PreparedPlan { layers: m.all_layers().map(|l| prepare_layer(l, &none, 0)).collect(), image: None },
    }
}

/// One layer's [`Prepared`] data: its frame's (from `reuse` when that has it) and, for a mix,
/// its sides' (to [`MAX_MIX_DEPTH`] levels, as drawn).
fn prepare_layer(l: &PlanLayer, reuse: &dyn Fn(&Arc<VideoFrame>) -> Option<Option<Prepared>>, depth: u32) -> Option<Prepared> {
    let own = reuse(&l.frame).unwrap_or_else(|| prepare_frame(&l.frame));
    let Some(m) = l.mix.as_ref().filter(|_| depth <= MAX_MIX_DEPTH) else { return own };
    let side = |s: &[PlanLayer]| s.iter().map(|l| prepare_layer(l, reuse, depth + 1)).collect();
    Some(Prepared { sides: Some(Arc::new([side(&m.a), side(&m.b)])), ..own.unwrap_or_default() })
}

/// Every frame of `layers` (nested ones included) with its converted texels (without sides).
fn prepared_frames<'p>(layers: &'p [PlanLayer], prep: &'p [Option<Prepared>], out: &mut Vec<(&'p Arc<VideoFrame>, Option<Prepared>)>) {
    for (l, p) in layers.iter().zip(prep) {
        out.push((&l.frame, p.as_ref().map(|p| Prepared { planes: p.planes.clone(), sides: None })));
        if let (Some(m), Some(sides)) = (&l.mix, p.as_ref().and_then(|p| p.sides.as_ref())) {
            prepared_frames(&m.a, &sides[0], out);
            prepared_frames(&m.b, &sides[1], out);
        }
    }
}

/// Convert changed layers only (nested ones included). Unchanged decoded frames retain both their
/// shared converted texels and the GPU compositor's existing upload-cache identity.
pub fn prepare_reusing(plan: &FramePlan, previous: &FramePlan, prepared: &PreparedPlan) -> PreparedPlan {
    let (FramePlan::Layers { layers, .. }, FramePlan::Layers { layers: old, .. }) = (plan, previous) else { return prepare(plan) };
    let mut known = Vec::new();
    prepared_frames(old, &prepared.layers, &mut known);
    let reuse = |f: &Arc<VideoFrame>| known.iter().find(|(k, _)| Arc::ptr_eq(k, f)).map(|(_, p)| p.clone());
    PreparedPlan { layers: layers.iter().map(|l| prepare_layer(l, &reuse, 0)).collect(), image: None }
}

impl GpuCompositor {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("assembly-composite"),
            source: wgpu::ShaderSource::Wgsl(include_str!("composite.wgsl").into()),
        });
        let layer_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("layer"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                    count: None,
                },
                tex_entry(1),
                tex_entry(2),
                tex_entry(3),
            ],
        });
        let blend_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("blend-layer"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                    count: None,
                },
                tex_entry(1),
                tex_entry(2),
                tex_entry(3),
                tex_entry(4),
            ],
        });
        let final_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("final"),
            entries: &[wgpu::BindGroupLayoutEntry { binding: 0, ..tex_entry(0) }],
        });
        let pl =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("layer"), bind_group_layouts: &[Some(&layer_bgl)], immediate_size: 0 });
        let layer_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("layer"),
            layout: Some(&pl),
            vertex: wgpu::VertexState { module: &shader, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: ACCUM_FORMAT,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let bpl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("blend-layer"),
            bind_group_layouts: &[Some(&blend_bgl)],
            immediate_size: 0,
        });
        let blend_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("blend-layer"),
            layout: Some(&bpl),
            vertex: wgpu::VertexState { module: &shader, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_blend"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState { format: ACCUM_FORMAT, blend: None, write_mask: wgpu::ColorWrites::ALL })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let fpl =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("final"), bind_group_layouts: &[Some(&final_bgl)], immediate_size: 0 });
        let final_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("final"),
            layout: Some(&fpl),
            vertex: wgpu::VertexState { module: &shader, entry_point: Some("vs_full"), compilation_options: Default::default(), buffers: &[] },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_full"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState { format: OUTPUT_FORMAT, blend: None, write_mask: wgpu::ColorWrites::ALL })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let mix_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("assembly-mix"),
            source: wgpu::ShaderSource::Wgsl(include_str!("mix.wgsl").into()),
        });
        let mix_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("mix"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                    count: None,
                },
                tex_entry(1),
                tex_entry(2),
            ],
        });
        let mpl =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("mix"), bind_group_layouts: &[Some(&mix_bgl)], immediate_size: 0 });
        let mix_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("mix"),
            layout: Some(&mpl),
            vertex: wgpu::VertexState { module: &mix_shader, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &mix_shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState { format: ACCUM_FORMAT, blend: None, write_mask: wgpu::ColorWrites::ALL })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let dummy_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("dummy"),
            size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let dummy = dummy_tex.create_view(&Default::default());
        let fx = fx::FxStage::supported(device).then(|| fx::FxStage::new(device, &shader, &layer_bgl));
        Self {
            device: device.clone(),
            queue: queue.clone(),
            layer_pipeline,
            blend_pipeline,
            final_pipeline,
            layer_bgl,
            blend_bgl,
            final_bgl,
            mix_pipeline,
            mix_bgl,
            mix_pool: Vec::new(),
            mix_drawn: Vec::new(),
            mix_next: 0,
            accum: None,
            backdrop: None,
            output: None,
            uploads: HashMap::new(),
            clock: 0,
            frame_clock: 0,
            pool: TexturePool::default(),
            dummy,
            fx,
            seqcolor: None,
            color: None,
            uploaded_bytes: 0,
            mixes_drawn: 0,
            textures_created: 0,
            textures_reused: 0,
            planes_imported: 0,
        }
    }

    fn target(device: &wgpu::Device, slot: &mut Option<Target>, w: u32, h: u32, format: wgpu::TextureFormat, extra: wgpu::TextureUsages) -> wgpu::TextureView {
        if let Some(s) = slot.as_ref().filter(|s| s.2 == (w, h)) {
            return s.1.clone();
        }
        let t = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("assembly-target"),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING | extra,
            view_formats: &[],
        });
        let v = t.create_view(&Default::default());
        *slot = Some((t, v.clone(), (w, h)));
        v
    }

    /// A plane texture holding `bytes` (from the pool when one of that size and format is idle),
    /// its view added to `pooled`.
    fn plane_texture(&mut self, w: u32, h: u32, format: wgpu::TextureFormat, bytes: &[u8], bpp: u32, pooled: &mut Vec<PooledTexture>) -> wgpu::TextureView {
        let key = (w, h, format);
        let t = match self.pool.take(key) {
            Some(t) => {
                self.textures_reused += 1;
                t
            }
            None => {
                self.textures_created += 1;
                self.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("assembly-plane"),
                    size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                })
            }
        };
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &t, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            bytes,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * bpp), rows_per_image: Some(h) },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        self.uploaded_bytes += bytes.len() as u64;
        let view = t.create_view(&Default::default());
        pooled.push(PooledTexture { key, texture: t, bytes: bytes.len() });
        view
    }

    /// Upload (or reuse) the textures of a frame, using `prep` when it was converted beforehand.
    fn upload(&mut self, f: &VideoFrame, prep: Option<&Prepared>) -> (usize, u32, u32) {
        let id = match &f.data {
            PixelData::Rgba8(d) => Arc::as_ptr(d) as *const u8 as usize,
            PixelData::RgbaF32(d) => Arc::as_ptr(d) as *const u8 as usize,
            PixelData::Yuv8 { planes, .. } => Arc::as_ptr(&planes[0]) as *const u8 as usize,
            PixelData::Yuv16 { planes, .. } => Arc::as_ptr(&planes[0]) as *const u8 as usize,
            // (+ the turn, < the surface's alignment: a turned picture of the same surface reads
            // back as other pixels)
            PixelData::Native(n) => Arc::as_ptr(n.surface()) as *const () as usize + n.turns() as usize,
        };
        let key = (id, f.width, f.height);
        self.clock += 1;
        if let Some(u) = self.uploads.get_mut(&key) {
            u.last_used = self.clock;
            return key;
        }
        let (w, h) = (f.width, f.height);
        let up = match &f.data {
            // (imported as decoded; a turned picture's turn is applied when it is placed, `src_info`)
            PixelData::Native(n) => match native::import(&self.device, n, n.surface_size().0, n.surface_size().1) {
                Some(p) => {
                    self.planes_imported += 2;
                    let chroma = (p.chroma.width(), p.chroma.height());
                    // range maths in code units as for the planar upload of the same depth
                    let code_scale = if n.bits() > 8 { (1u32 << n.bits().min(16)) as f32 } else { 255.0 };
                    let views = [p.luma.create_view(&Default::default()), p.chroma.create_view(&Default::default()), self.dummy.clone()];
                    Uploaded { views, pooled: Vec::new(), kind: 3, code_scale, chroma, last_used: self.clock, _pixels: f.data.clone() }
                }
                // not importable here: the CPU read-back, uploaded as a decoded frame
                None => self.upload_pixels(n.cpu(), w, h, None, f.data.clone()),
            },
            data => self.upload_pixels(data, w, h, prep, f.data.clone()),
        };
        self.uploads.insert(key, up);
        // keep the most recent uploads (enough for several stacked layers + playback lookahead).
        // Uploads the composite being recorded uses (`last_used >= frame_clock`) are pinned: a
        // frame with more layers than the limit keeps them all until its next composite.
        if self.uploads.len() > MAX_UPLOADS {
            let mut v: Vec<(u64, (usize, u32, u32))> =
                self.uploads.iter().filter(|(_, u)| u.last_used < self.frame_clock).map(|(k, u)| (u.last_used, *k)).collect();
            v.sort_unstable();
            for (_, k) in v.into_iter().take(self.uploads.len() - MAX_UPLOADS) {
                if let Some(old) = self.uploads.remove(&k) {
                    old.pooled.into_iter().for_each(|t| self.pool.give(t));
                }
            }
        }
        key
    }

    /// New textures for CPU pixels (`keep` is what the cache entry keeps alive).
    fn upload_pixels(&mut self, data: &PixelData, w: u32, h: u32, prep: Option<&Prepared>, keep: PixelData) -> Uploaded {
        let d0 = self.dummy.clone();
        let dummy = || d0.clone();
        let mut pooled = Vec::new();
        let clock = self.clock;
        match data {
            PixelData::Rgba8(d) => {
                let v = self.plane_texture(w, h, wgpu::TextureFormat::Rgba8UnormSrgb, d, 4, &mut pooled);
                Uploaded { views: [v, dummy(), dummy()], pooled, kind: 0, code_scale: 1.0, chroma: (w, h), last_used: clock, _pixels: keep }
            }
            PixelData::RgbaF32(d) => {
                let owned;
                let half: &[u8] = match prep {
                    Some(p) => &p.planes[0],
                    None => {
                        owned = f32_to_f16_bytes(d);
                        &owned
                    }
                };
                let v = self.plane_texture(w, h, wgpu::TextureFormat::Rgba16Float, half, 8, &mut pooled);
                Uploaded { views: [v, dummy(), dummy()], pooled, kind: 1, code_scale: 1.0, chroma: (w, h), last_used: clock, _pixels: keep }
            }
            PixelData::Yuv8 { planes, chroma, .. } => {
                let (sx, sy) = chroma.shifts();
                let (cw, ch) = (w.div_ceil(1 << sx), h.div_ceil(1 << sy));
                let y = self.plane_texture(w, h, wgpu::TextureFormat::R8Unorm, &planes[0], 1, &mut pooled);
                let u = self.plane_texture(cw, ch, wgpu::TextureFormat::R8Unorm, &planes[1], 1, &mut pooled);
                let v = self.plane_texture(cw, ch, wgpu::TextureFormat::R8Unorm, &planes[2], 1, &mut pooled);
                Uploaded { views: [y, u, v], pooled, kind: 2, code_scale: 255.0, chroma: (cw, ch), last_used: clock, _pixels: keep }
            }
            PixelData::Yuv16 { planes, chroma, bits, .. } => {
                let (sx, sy) = chroma.shifts();
                let (cw, ch) = (w.div_ceil(1 << sx), h.div_ceil(1 << sy));
                let scale = (1u32 << bits) as f32;
                let owned;
                let p = match prep {
                    Some(p) => p,
                    None => {
                        owned = Prepared { planes: planes.iter().map(|p| codes_to_f16_bytes(p, *bits).into()).collect(), sides: None };
                        &owned
                    }
                };
                let y = self.plane_texture(w, h, wgpu::TextureFormat::R16Float, &p.planes[0], 2, &mut pooled);
                let u = self.plane_texture(cw, ch, wgpu::TextureFormat::R16Float, &p.planes[1], 2, &mut pooled);
                let v = self.plane_texture(cw, ch, wgpu::TextureFormat::R16Float, &p.planes[2], 2, &mut pooled);
                let _ = Chroma::C420;
                Uploaded { views: [y, u, v], pooled, kind: 2, code_scale: scale, chroma: (cw, ch), last_used: clock, _pixels: keep }
            }
            // (`NativePixels::cpu` never returns a native picture; nothing to draw if it did)
            PixelData::Native(_) => {
                Uploaded { views: [dummy(), dummy(), dummy()], pooled, kind: 1, code_scale: 1.0, chroma: (1, 1), last_used: clock, _pixels: keep }
            }
        }
    }

    /// The source description of an uploaded frame. An imported picture shown turned (portrait
    /// phone video) is sampled as decoded, with the turn folded into its placement ([`turned`]).
    fn src_info(&self, f: &VideoFrame, key: (usize, u32, u32)) -> Option<SrcInfo> {
        let up = self.uploads.get(&key)?;
        let turns = match &f.data {
            PixelData::Native(n) if up.kind == 3 => n.turns(),
            _ => 0,
        };
        let size = if turns % 2 == 1 { (f.height, f.width) } else { (f.width, f.height) };
        Some(SrcInfo { kind: up.kind, code_scale: up.code_scale, chroma: up.chroma, size, color: f.color, turns })
    }

    fn uniforms(src: &SrcInfo, m: &assembly_geom::Affine, opacity: f32, blend: Blend, out: (u32, u32)) -> [f32; 28] {
        let turned_m;
        let m = if src.turns.is_multiple_of(4) {
            m
        } else {
            turned_m = m.then_apply(&turned(src.turns, src.size));
            &turned_m
        };
        let (kr, kb) = src.color.matrix.kr_kb();
        // code units relative to 8-bit (2^(bits − 8)) and the largest code, as
        // `assembly_color::normalize_y` / `normalize_c` (8-bit planes load as code / 255, deeper
        // ones as code / 2^bits)
        let eight = src.code_scale <= 255.0;
        let bits_scale = if eight { 1.0 } else { src.code_scale / 256.0 };
        let max_code = if eight { 255.0 } else { src.code_scale - 1.0 };
        let (yo, ys, co, cs) = match (src.color.range, src.kind) {
            (Range::Limited, 2 | 3) => (16.0 * bits_scale, 219.0 * bits_scale, 128.0 * bits_scale, 224.0 * bits_scale),
            (Range::Full, 2 | 3) => (0.0, max_code, (max_code + 1.0) / 2.0, max_code),
            _ => (0.0, 1.0, 0.0, 1.0),
        };
        let transfer = match src.color.transfer {
            Transfer::Linear => 1.0,
            Transfer::Pq => 2.0,
            Transfer::Hlg => 3.0,
            _ => 0.0,
        };
        // source pixels per output pixel → supersampling taps
        let sx = (m.a * m.a + m.b * m.b).sqrt();
        let sy = (m.c * m.c + m.d * m.d).sqrt();
        let footprint = (1.0 / sx.min(sy).max(1e-6)) as f32;
        let taps = if footprint > 1.25 { footprint.ceil().min(4.0) } else { 1.0 };
        let _ = Matrix::Bt709;
        [
            m.a as f32,
            m.b as f32,
            m.c as f32,
            m.d as f32,
            m.e as f32,
            m.f as f32,
            out.0 as f32,
            out.1 as f32,
            src.size.0 as f32,
            src.size.1 as f32,
            src.chroma.0 as f32,
            src.chroma.1 as f32,
            opacity,
            src.kind as f32,
            taps,
            transfer,
            yo,
            ys,
            co,
            cs,
            kr,
            kb,
            src.code_scale,
            footprint.max(1.0),
            blend.index() as f32,
            // p3.y: gamma accumulator (set by the caller, `seqcolor`); p3.z: unused
            0.0,
            0.0,
            // p3.w: biplanar (kind 3) load scale: normalised texel → code; deeper codes sit in the
            // high bits of 16-bit texels (texel = code · 2^(16 - bits) / 65535)
            if src.code_scale > 255.0 { src.code_scale * (65535.0 / 65536.0) } else { src.code_scale },
        ]
    }

    fn uniform_buffer(&self, u: &[f32]) -> wgpu::Buffer {
        let bytes: Vec<u8> = u.iter().flat_map(|v| v.to_le_bytes()).collect();
        let buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("layer-u"),
            size: bytes.len() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.queue.write_buffer(&buf, 0, &bytes);
        buf
    }

    /// (uploads cached, pixel bytes of idle pooled textures): `perf.stats`.
    pub fn memory(&self) -> (usize, usize) {
        (self.uploads.len(), self.pool.bytes)
    }

    /// Composite a plan; returns the output view (sRGB, over black) and its size.
    pub fn composite(&mut self, plan: &FramePlan) -> (wgpu::TextureView, (u32, u32)) {
        self.composite_prepared(plan, None)
    }

    /// [`composite`](Self::composite) with texel conversions already done by [`prepare`] (the
    /// result is identical; only the upload work on this thread differs).
    pub fn composite_prepared(&mut self, plan: &FramePlan, prep: Option<&PreparedPlan>) -> (wgpu::TextureView, (u32, u32)) {
        self.frame_clock = self.clock + 1;
        let owned;
        let (w, h, layers): (u32, u32, &[PlanLayer]) = match plan {
            FramePlan::Managed(m) => return self.composite_managed(m, prep.map(|p| p.layers.as_slice())),
            FramePlan::Layers { width, height, layers } => (*width as u32, *height as u32, layers.as_slice()),
            FramePlan::Image(img) => {
                let frame = match prep.and_then(|p| p.image.as_ref()) {
                    // The texels come from `prep`; the frame only carries size and colour.
                    Some(_) => VideoFrame {
                        width: img.w as u32,
                        height: img.h as u32,
                        data: PixelData::RgbaF32(Arc::new(Vec::new())),
                        ..VideoFrame::rgba_f32(1, 1, vec![0.0; 4])
                    },
                    None => VideoFrame::rgba_f32(img.w as u32, img.h as u32, img.px.clone()),
                };
                owned = [PlanLayer::new(Arc::new(frame), assembly_geom::Affine::IDENTITY, 1.0, Blend::Normal)];
                (img.w as u32, img.h as u32, &owned[..])
            }
        };
        let (w, h) = (w.max(1), h.max(1));
        if !layers.iter().any(|l| l.mix.is_some()) {
            self.mix_pool.clear();
            self.mix_drawn.clear();
        }
        self.mix_next = 0;
        let layer_prep = prep.map(|p| if matches!(plan, FramePlan::Image(_)) { std::slice::from_ref(&p.image) } else { p.layers.as_slice() });
        let mut accum = self.accum.take();
        let accum_view = self.draw_layers(w, h, layers, layer_prep, &mut accum, 0);
        self.accum = accum;
        let out_view = Self::target(&self.device, &mut self.output, w, h, OUTPUT_FORMAT, wgpu::TextureUsages::COPY_SRC);
        let final_bg = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("final"),
            layout: &self.final_bgl,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&accum_view) }],
        });
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("assembly-resolve") });
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("resolve"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &out_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.final_pipeline);
            pass.set_bind_group(0, &final_bg, &[]);
            pass.draw(0..3, 0..1);
        }
        self.queue.submit([enc.finish()]);
        (out_view, (w, h))
    }

    /// A transition's mixed track image (or a nested sequence's picture: a mix at p = 0 with
    /// nothing on B): both sides composited onto their canvases, then mixed (`mix.wgsl`). Uses
    /// slots `MIX_SLOTS·i..` of the pool; a mix drawn from exactly the same layers as the last
    /// time slot `i` was used returns that texture without drawing. `depth` bounds recursion
    /// (mixes inside nested sequences).
    fn mix_image(&mut self, m: &assembly_render::plan::LayerMix, i: usize, depth: u32, prep: Option<&[Vec<Option<Prepared>>; 2]>) -> wgpu::TextureView {
        let base = i.saturating_mul(MIX_SLOTS);
        if self.mix_pool.len() < base + MIX_SLOTS {
            self.mix_pool.resize_with(base + MIX_SLOTS, || None);
        }
        if self.mix_drawn.len() <= i {
            self.mix_drawn.resize_with(i + 1, || None);
        }
        let (w, h) = (m.size.0.max(1), m.size.1.max(1));
        let sig = MixSig::of(m);
        if let (Some(sig), Some(Some(old)), Some(Some(out))) = (&sig, self.mix_drawn.get(i), self.mix_pool.get(base + 2))
            && sig.same(old)
            && out.2 == (w, h)
        {
            return out.1.clone();
        }
        self.mixes_drawn += 1;
        let mut slots: [Option<Target>; MIX_SLOTS] = [0, 1, 2, 3].map(|k| self.mix_pool.get_mut(base + k).and_then(Option::take));
        let [sa, sb, so, sp] = &mut slots;
        let a = self.draw_layers(w, h, &m.a, prep.map(|p| p[0].as_slice()), sa, depth + 1);
        // (a nested sequence's B side is empty: its canvas is never sampled at p = 0)
        let b = if m.b.is_empty() && m.gpu.head[0] == 0.0 && m.gpu.v[0][0] == 0.0 {
            a.clone()
        } else {
            self.draw_layers(w, h, &m.b, prep.map(|p| p[1].as_slice()), sb, depth + 1)
        };
        let out = Self::target(&self.device, so, w, h, ACCUM_FORMAT, wgpu::TextureUsages::empty());
        // Blur Dissolve: each canvas blurred on the effect stage first (pooled textures 0..4 for
        // A, 4..8 for B). ponytail: without an effect stage (WebGL2-class devices) it mixes unblurred.
        let canvas = SrcInfo { kind: 1, code_scale: 1.0, chroma: (w, h), size: (w, h), color: VideoFrame::rgba_f32(1, 1, vec![0.0; 4]).color, turns: 0 };
        let mut blur_jobs = Vec::new();
        if let Some(ops) = &m.gpu.blur {
            for (k, (view, op)) in [&a, &b].into_iter().zip(ops).enumerate() {
                let su = Self::uniforms(&canvas, &assembly_geom::Affine::IDENTITY, 1.0, Blend::Normal, (w, h));
                let sbuf = self.uniform_buffer(&su);
                let sbg = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("blur-source"),
                    layout: &self.layer_bgl,
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: sbuf.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(view) },
                        wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&self.dummy) },
                        wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&self.dummy) },
                    ],
                });
                let lfx = assembly_render::plan::LayerFx { size: (w, h), decimation: 1, ops: vec![op.clone()], unclamped: false, backdrop: false };
                if let Some(f) = self.fx.as_mut() {
                    blur_jobs.push(f.job(&self.device, &self.queue, &lfx, sbg, &self.dummy, 4 * k));
                }
            }
        }
        let pick = |k: usize, v: &wgpu::TextureView| blur_jobs.get(k).and_then(Option::as_ref).map_or_else(|| v.clone(), |j| j.result.clone());
        let (a, b) = (pick(0, &a), pick(1, &b));
        // Whip: the mix goes to the first-pass texture, then its streak (kind 25) to `out`
        let first = match m.gpu.post {
            Some(_) => Self::target(&self.device, sp, w, h, ACCUM_FORMAT, wgpu::TextureUsages::empty()),
            None => out.clone(),
        };
        let mut passes = vec![(self.mix_bind_group(&m.gpu.head, &m.gpu.v, &m.gpu.samples, &a, &b), first.clone())];
        if let Some(post) = m.gpu.post {
            let z = [0.0; 4];
            let head = [25.0, 0.0, w as f32, h as f32];
            passes.push((self.mix_bind_group(&head, &[post, z, z, z], &[], &first, &first), out.clone()));
        }
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("assembly-mix") });
        if let Some(f) = self.fx.as_ref() {
            for j in blur_jobs.iter().flatten() {
                f.record(&mut enc, j);
            }
        }
        for (bg, target) in &passes {
            let mut pass = accum_pass(&mut enc, target, wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT));
            pass.set_pipeline(&self.mix_pipeline);
            pass.set_bind_group(0, bg, &[]);
            pass.draw(0..3, 0..1);
        }
        self.queue.submit([enc.finish()]);
        for (k, slot) in slots.into_iter().enumerate() {
            if let Some(dst) = self.mix_pool.get_mut(base + k) {
                *dst = slot;
            }
        }
        if let Some(d) = self.mix_drawn.get_mut(i) {
            *d = sig;
        }
        out
    }

    /// The bind group of one `mix.wgsl` pass: its uniforms and the A / B textures.
    fn mix_bind_group(&self, head: &[f32; 4], v: &[[f32; 4]; 4], samples: &[[f32; 4]], a: &wgpu::TextureView, b: &wgpu::TextureView) -> wgpu::BindGroup {
        let mut u = [0.0f32; 68];
        u[..4].copy_from_slice(head);
        for (k, v) in v.iter().enumerate() {
            u[4 + 4 * k..8 + 4 * k].copy_from_slice(v);
        }
        for (k, smp) in samples.iter().take(12).enumerate() {
            u[20 + 4 * k..24 + 4 * k].copy_from_slice(smp);
        }
        let buf = self.uniform_buffer(&u);
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("mix"),
            layout: &self.mix_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(a) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(b) },
            ],
        })
    }

    /// Composite `layers` into the `accum` target (cleared first) and submit; returns its view.
    /// Transitions and nested sequences are mixed first, each into its own pooled image (to
    /// [`MAX_MIX_DEPTH`] levels; deeper ones draw nothing).
    fn draw_layers(
        &mut self,
        w: u32,
        h: u32,
        layers: &[PlanLayer],
        prep: Option<&[Option<Prepared>]>,
        accum: &mut Option<Target>,
        depth: u32,
    ) -> wgpu::TextureView {
        self.draw_layers_with(w, h, layers, prep, accum, depth, false, false)
    }

    /// [`draw_layers`](Self::draw_layers) with the accumulator holding display-encoded colour
    /// (`gamma`: Composite in Linear Color off, [`seqcolor`]) and/or drawing over what `accum`
    /// already holds (`load`) instead of clearing it.
    #[allow(clippy::too_many_arguments)]
    fn draw_layers_with(
        &mut self,
        w: u32,
        h: u32,
        layers: &[PlanLayer],
        prep: Option<&[Option<Prepared>]>,
        accum: &mut Option<Target>,
        depth: u32,
        gamma: bool,
        load: bool,
    ) -> wgpu::TextureView {
        // Adjustment layers without an effect stage: the composite under one is read back
        if self.fx.is_none()
            && !load
            && let Some(i) = layers.iter().position(adjust::is_backdrop)
        {
            return self.draw_backdrop_on_cpu(w, h, layers, prep, accum, depth, gamma, i);
        }
        let accum_view = Self::target(&self.device, accum, w, h, ACCUM_FORMAT, wgpu::TextureUsages::COPY_SRC);
        let mut mixed: Vec<Option<wgpu::TextureView>> = Vec::with_capacity(layers.len());
        for (i, l) in layers.iter().enumerate() {
            let view = match &l.mix {
                Some(m) if depth <= MAX_MIX_DEPTH => {
                    let n = self.mix_next;
                    self.mix_next += 1;
                    // (its sides' texels converted by `prepare`, when they were)
                    let sides = prep.and_then(|p| p.get(i)).and_then(Option::as_ref).and_then(|p| p.sides.clone());
                    Some(self.mix_image(m, n, depth, sides.as_deref()))
                }
                _ => None,
            };
            mixed.push(view);
        }
        let backdrop_view = if layers.iter().any(|l| adjust::reads_destination(l, gamma)) {
            Some(Self::target(&self.device, &mut self.backdrop, w, h, ACCUM_FORMAT, wgpu::TextureUsages::COPY_DST))
        } else {
            None
        };
        // Layers whose effects the GPU stage can't run (no stage on this device, or a working image
        // larger than a texture) are rendered on the CPU here and drawn as plain RGBA layers.
        let max_side = self.device.limits().max_texture_dimension_2d;
        let cpu_fx: Vec<Option<PlanLayer>> = layers
            .iter()
            .map(|l| {
                let lfx = l.fx.as_ref()?;
                if lfx.backdrop || self.fx.is_some() && lfx.size.0.max(lfx.size.1) <= max_side {
                    return None;
                }
                // (a nested sequence with effects: its whole picture on the CPU)
                let img = match &l.mix {
                    Some(m) => assembly_render::plan::mix_image(m, Some(lfx)),
                    None => assembly_render::plan::effect_image_with(&l.frame, lfx, l.color.as_deref()),
                };
                Some(PlanLayer::new(Arc::new(VideoFrame::rgba_f32(img.w as u32, img.h as u32, img.px)), l.matrix, l.opacity, l.blend))
            })
            .collect();
        // (a nested sequence rendered there is drawn as that image, not as its GPU canvas)
        for (v, c) in mixed.iter_mut().zip(&cpu_fx) {
            if c.is_some() {
                *v = None;
            }
        }
        let resolved: Vec<&PlanLayer> = layers.iter().zip(&cpu_fx).map(|(l, c)| c.as_ref().unwrap_or(l)).collect();
        let layers = resolved;
        let keys: Vec<(usize, u32, u32)> = layers
            .iter()
            .enumerate()
            .map(|(i, l)| {
                let p = prep.and_then(|p| p.get(i).and_then(Option::as_ref));
                // (texels converted beforehand belong to the plan's own frame)
                let p = if cpu_fx.get(i).is_some_and(Option::is_some) { None } else { p };
                self.upload(&l.frame, p)
            })
            .collect();
        // colour-managed layers: converted to linear float first (`color`)
        let colored: Vec<Option<(SrcInfo, wgpu::TextureView)>> = layers
            .iter()
            .zip(&keys)
            .zip(&cpu_fx)
            .map(|((l, k), c)| if c.is_some() { None } else { self.color_input(&l.frame, *k, l.color.as_deref()?) })
            .collect();
        // (bind group, None for a fixed-function layer or Some(region of the accumulator to copy
        // into the backdrop) for a layer that reads the destination; Some(None): off the output)
        let mut bind_groups = Vec::with_capacity(layers.len());
        // the effect stage of each layer with effects (recorded right before its draw)
        let mut jobs: Vec<Option<fx::FxJob>> = Vec::with_capacity(layers.len());
        if let Some(f) = self.fx.as_mut() {
            f.begin_frame();
        }
        for (((l, k), mixv), colored) in layers.iter().zip(&keys).zip(&mixed).zip(colored) {
            // (every frame was just uploaded; a missing upload draws transparent texels)
            let (src, views) = match colored {
                Some((s, v)) => (Some(s), Some([v, self.dummy.clone(), self.dummy.clone()])),
                None => (None, None),
            };
            let src = src.or_else(|| self.src_info(&l.frame, *k)).unwrap_or(SrcInfo {
                kind: 1,
                code_scale: 1.0,
                chroma: (1, 1),
                size: (l.frame.width, l.frame.height),
                color: l.frame.color,
                turns: 0,
            });
            let views = views
                .unwrap_or_else(|| self.uploads.get(k).map_or_else(|| [self.dummy.clone(), self.dummy.clone(), self.dummy.clone()], |up| up.views.clone()));
            let job = match &l.fx {
                Some(lfx) if lfx.backdrop => self.backdrop_job(l, lfx, &accum_view, (w, h), gamma),
                Some(lfx) => {
                    // the source drawn onto the working image (box-decimated by n, as the CPU
                    // decodes), or a nested sequence's canvas (already the working image)
                    let n = lfx.decimation.max(1) as f64;
                    let canvas = mixv.as_ref().map(|_| SrcInfo { kind: 1, code_scale: 1.0, chroma: l.size(), size: l.size(), color: l.frame.color, turns: 0 });
                    let su = Self::uniforms(
                        canvas.as_ref().unwrap_or(&src),
                        &assembly_geom::Affine::scale(1.0 / n, 1.0 / n),
                        1.0,
                        Blend::Normal,
                        (lfx.size.0.max(1), lfx.size.1.max(1)),
                    );
                    let sbuf = self.uniform_buffer(&su);
                    let source = mixv.as_ref().unwrap_or(&views[0]);
                    let sbg = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("fx-source"),
                        layout: &self.layer_bgl,
                        entries: &[
                            wgpu::BindGroupEntry { binding: 0, resource: sbuf.as_entire_binding() },
                            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(source) },
                            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&views[1]) },
                            wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&views[2]) },
                        ],
                    });
                    match self.fx.as_mut() {
                        Some(f) => f.job(&self.device, &self.queue, lfx, sbg, &self.dummy, 0),
                        None => None,
                    }
                }
                None => None,
            };
            // what the layer draws: the effect result (linear premultiplied RGBA) or the frame
            let (u, tex) = match (&job, mixv) {
                (None, Some(v)) => {
                    let s = SrcInfo { kind: 1, code_scale: 1.0, chroma: l.size(), size: l.size(), color: l.frame.color, turns: 0 };
                    (Self::uniforms(&s, &l.matrix, l.opacity, l.blend, (w, h)), [v.clone(), self.dummy.clone(), self.dummy.clone()])
                }
                (Some(j), _) => {
                    let s = SrcInfo { kind: 1, code_scale: 1.0, chroma: l.size(), size: l.size(), color: l.frame.color, turns: 0 };
                    (Self::uniforms(&s, &l.matrix, l.opacity, l.blend, (w, h)), [j.result.clone(), self.dummy.clone(), self.dummy.clone()])
                }
                (None, None) => {
                    // (a layer with effects only gets here if its job failed, which the CPU
                    // fallback above rules out; it is then drawn without them, where the working
                    // image would be)
                    let m = match &l.fx {
                        Some(lfx) => {
                            let n = 1.0 / lfx.decimation.max(1) as f64;
                            l.matrix.then_apply(&assembly_geom::Affine::scale(n, n))
                        }
                        None => l.matrix,
                    };
                    (Self::uniforms(&src, &m, l.opacity, l.blend, (w, h)), views)
                }
            };
            jobs.push(job);
            let mut u = u;
            // (the accumulator holds display-encoded colour: `composite.wgsl` encodes the layer)
            u[25] = f32::from(u8::from(gamma));
            let buf = self.uniform_buffer(&u);
            let mut entries = vec![
                wgpu::BindGroupEntry { binding: 0, resource: buf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&tex[0]) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&tex[1]) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&tex[2]) },
            ];
            let (layout, region) = match (&backdrop_view, adjust::reads_destination(l, gamma)) {
                (Some(b), true) => {
                    entries.push(wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(b) });
                    (&self.blend_bgl, Some(quad_bounds(l, w, h)))
                }
                _ => (&self.layer_bgl, None),
            };
            let bg = self.device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some("layer"), layout, entries: &entries });
            bind_groups.push((bg, region));
        }
        if let Some(f) = self.fx.as_mut() {
            f.end_frame();
        }
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("assembly-composite") });
        // Runs of fixed-function layers draw in one pass. A layer that reads the destination
        // ends it, copies the accumulator under its quad into the backdrop and draws on its own.
        let accum_tex = accum.as_ref().map(|a| a.0.clone());
        let backdrop_tex = self.backdrop.as_ref().map(|b| b.0.clone());
        let mut cleared = load;
        let mut i = 0;
        while i < bind_groups.len() || !cleared {
            // a layer's effects run right before it is drawn (pooled working textures are reused
            // by the next layer with effects)
            if let (Some(Some(job)), Some(f)) = (jobs.get(i), self.fx.as_ref()) {
                // (an adjustment layer reads the accumulator: clear it first if nothing is under it)
                if !cleared && layers.get(i).is_some_and(|l| adjust::is_backdrop(l)) {
                    accum_pass(&mut enc, &accum_view, wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT));
                    cleared = true;
                }
                f.record(&mut enc, job);
            }
            if let Some((bg, Some(region))) = bind_groups.get(i) {
                i += 1;
                let (Some(rect), Some(src), Some(dst)) = (region, &accum_tex, &backdrop_tex) else { continue };
                if !cleared {
                    accum_pass(&mut enc, &accum_view, wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT));
                    cleared = true;
                }
                let origin = wgpu::Origin3d { x: rect.0, y: rect.1, z: 0 };
                enc.copy_texture_to_texture(
                    wgpu::TexelCopyTextureInfo { texture: src, mip_level: 0, origin, aspect: wgpu::TextureAspect::All },
                    wgpu::TexelCopyTextureInfo { texture: dst, mip_level: 0, origin, aspect: wgpu::TextureAspect::All },
                    wgpu::Extent3d { width: rect.2, height: rect.3, depth_or_array_layers: 1 },
                );
                let mut pass = accum_pass(&mut enc, &accum_view, wgpu::LoadOp::Load);
                pass.set_pipeline(&self.blend_pipeline);
                pass.set_bind_group(0, bg, &[]);
                pass.draw(0..6, 0..1);
                continue;
            }
            // a run of fixed-function layers, up to the next one that reads the destination or
            // has effects to run first
            let breaks = |j: &usize| bind_groups.get(*j).is_some_and(|(_, r)| r.is_some()) || jobs.get(*j).is_some_and(Option::is_some);
            let end = (i + 1..bind_groups.len()).find(breaks).unwrap_or(bind_groups.len()).max(i);
            let load = if cleared { wgpu::LoadOp::Load } else { wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT) };
            let mut pass = accum_pass(&mut enc, &accum_view, load);
            cleared = true;
            pass.set_pipeline(&self.layer_pipeline);
            for (bg, _) in bind_groups.get(i..end).unwrap_or_default() {
                pass.set_bind_group(0, bg, &[]);
                pass.draw(0..6, 0..1);
            }
            i = end;
        }
        self.queue.submit([enc.finish()]);
        accum_view
    }

    /// Run the effect stage of a layer alone: `frame` decoded into its working image and `fx`
    /// applied, read back as linear premultiplied RGBA f32 (what `LayerFx` ops produce on the
    /// CPU from the same frame). None when the working image does not fit in a texture.
    pub fn effect_image(&mut self, frame: &VideoFrame, fx: &assembly_render::plan::LayerFx) -> Option<(u32, u32, Vec<f32>)> {
        let key = self.upload(frame, None);
        let src = self.src_info(frame, key)?;
        let views = self.uploads.get(&key)?.views.clone();
        let n = fx.decimation.max(1) as f64;
        let (w, h) = (fx.size.0.max(1), fx.size.1.max(1));
        let su = Self::uniforms(&src, &assembly_geom::Affine::scale(1.0 / n, 1.0 / n), 1.0, Blend::Normal, (w, h));
        let sbuf = self.uniform_buffer(&su);
        let sbg = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("fx-source"),
            layout: &self.layer_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: sbuf.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&views[0]) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&views[1]) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&views[2]) },
            ],
        });
        let stage = self.fx.as_mut()?;
        stage.begin_frame();
        let job = stage.job(&self.device, &self.queue, fx, sbg, &self.dummy, 0)?;
        let row = (w * 16).div_ceil(256) * 256;
        let buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("fx-readback"),
            size: (row * h) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = self.device.create_command_encoder(&Default::default());
        stage.record(&mut enc, &job);
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture: &job.result_texture, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo { buffer: &buf, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(h) } },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        self.queue.submit([enc.finish()]);
        stage.end_frame();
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
            let r = data.get((y * row) as usize..(y * row + w * 16) as usize)?;
            out.extend(r.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)));
        }
        drop(data);
        buf.unmap();
        Some((w, h, out))
    }

    /// Read the output back as RGBA8 (tests / screenshots / thumbnails).
    pub fn read_output(&self) -> Option<(u32, u32, Vec<u8>)> {
        let (tex, _, (w, h)) = self.output.as_ref()?;
        let row = (w * 4).div_ceil(256) * 256;
        let buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback"),
            size: (row * h) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = self.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture: tex, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo { buffer: &buf, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(*h) } },
            wgpu::Extent3d { width: *w, height: *h, depth_or_array_layers: 1 },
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
        for y in 0..*h {
            out.extend_from_slice(&data[(y * row) as usize..(y * row + w * 4) as usize]);
        }
        drop(data);
        buf.unmap();
        Some((*w, *h, out))
    }
}

/// Pooled textures per mix: A canvas, B canvas, result, first pass of a two-pass mix.
const MIX_SLOTS: usize = 4;

/// Nesting levels of mixes drawn (the plan stops nesting sequences deeper than 8, as the CPU does).
const MAX_MIX_DEPTH: u32 = 12;

/// What a pooled mix result was drawn from: the mix and every layer of both sides (frames by
/// identity, kept alive so an address cannot be reused by a different frame). None for a mix
/// with mixes inside (not reused).
struct MixSig {
    size: (u32, u32),
    gpu: assembly_render::transitions::GpuMix,
    layers: Vec<(Arc<VideoFrame>, assembly_geom::Affine, f32, Blend, Option<Arc<assembly_render::plan::LayerFx>>)>,
    split: usize,
}

impl MixSig {
    fn of(m: &assembly_render::plan::LayerMix) -> Option<Self> {
        if m.a.iter().chain(&m.b).any(|l| l.mix.is_some()) {
            return None;
        }
        let layers = m.a.iter().chain(&m.b).map(|l| (l.frame.clone(), l.matrix, l.opacity, l.blend, l.fx.clone())).collect();
        Some(Self { size: m.size, gpu: m.gpu.clone(), layers, split: m.a.len() })
    }

    fn same(&self, o: &Self) -> bool {
        self.size == o.size
            && self.split == o.split
            && self.gpu == o.gpu
            && self.layers.len() == o.layers.len()
            && self.layers.iter().zip(&o.layers).all(|(x, y)| Arc::ptr_eq(&x.0, &y.0) && x.1 == y.1 && x.2 == y.2 && x.3 == y.3 && x.4 == y.4)
    }
}

/// What a layer's shader samples: the texture kind (0 RGBA8 sRGB, 1 linear premultiplied RGBA
/// float, 2 YUV planes), code scale, chroma plane size, picture size and colour description.
struct SrcInfo {
    kind: u32,
    code_scale: f32,
    chroma: (u32, u32),
    /// Size of the texture sampled (a turned picture's surface as decoded).
    size: (u32, u32),
    color: assembly_color::ColorInfo,
    /// Clockwise quarter turns from the texture to the picture the layer's matrix places.
    turns: u8,
}

/// Surface pixels of a `size` texture → the picture turned clockwise by `turns` × 90°, as
/// `VideoFrame::rotated` turns pixels (pixel centres land on pixel centres).
fn turned(turns: u8, size: (u32, u32)) -> assembly_geom::Affine {
    let (w, h) = (size.0 as f64, size.1 as f64);
    let a = |a, b, c, d, e, f| assembly_geom::Affine { a, b, c, d, e, f };
    match turns % 4 {
        1 => a(0.0, 1.0, -1.0, 0.0, h, 0.0),
        2 => a(-1.0, 0.0, 0.0, -1.0, w, h),
        3 => a(0.0, -1.0, 1.0, 0.0, 0.0, w),
        _ => assembly_geom::Affine::IDENTITY,
    }
}

/// A render pass drawing into the accumulator.
fn accum_pass<'e>(enc: &'e mut wgpu::CommandEncoder, view: &wgpu::TextureView, load: wgpu::LoadOp<wgpu::Color>) -> wgpu::RenderPass<'e> {
    enc.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("layers"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: wgpu::Operations { load, store: wgpu::StoreOp::Store },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    })
}

/// The output pixels a layer's quad can touch, as (x, y, width, height) clamped to the `w`×`h`
/// output with a one-pixel margin; None when it touches none. A non-finite matrix covers it all.
fn quad_bounds(l: &PlanLayer, w: u32, h: u32) -> Option<(u32, u32, u32, u32)> {
    let m = &l.matrix;
    let (fw, fh) = (l.size().0 as f64, l.size().1 as f64);
    let pts = [(0.0, 0.0), (fw, 0.0), (0.0, fh), (fw, fh)].map(|(x, y)| (m.a * x + m.c * y + m.e, m.b * x + m.d * y + m.f));
    if pts.iter().any(|p| !p.0.is_finite() || !p.1.is_finite()) {
        return Some((0, 0, w, h));
    }
    let (mut x0, mut y0, mut x1, mut y1) = (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
    for (x, y) in pts {
        (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
    }
    // in range before the cast (`as` saturates anyway; NaN is excluded above)
    let px = |v: f64, hi: u32| v.max(0.0).min(hi as f64) as u32;
    let (x0, y0) = (px(x0.floor() - 1.0, w), px(y0.floor() - 1.0, h));
    let (x1, y1) = (px(x1.ceil() + 1.0, w), px(y1.ceil() + 1.0, h));
    (x1 > x0 && y1 > y0).then(|| (x0, y0, x1 - x0, y1 - y0))
}

#[cfg(test)]
mod adjust_tests;
#[cfg(test)]
mod blend_tests;
#[cfg(test)]
mod chroma_tests;
#[cfg(test)]
mod color_tests;
#[cfg(test)]
mod fx_tests;
#[cfg(test)]
mod mask_fx_tests;
#[cfg(test)]
mod native_tests;
#[cfg(test)]
mod nest_tests;
#[cfg(test)]
mod polish_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod ultrakey_tests;
