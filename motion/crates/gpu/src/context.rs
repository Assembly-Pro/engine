//! Device, pipelines, textures, uploads and readback.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, Weak};

use assembly_motion_effects::Buf;
use assembly_motion_raster::Image;
use wgpu::util::DeviceExt;

/// Compute entry points in `kernels.wgsl` (one pipeline each).
const ENTRIES: &[&str] = &[
    "warp_blend",
    "blend_full",
    "matte",
    "knockout",
    "channel_mix",
    "quantize",
    "convert",
    "half",
    "box_h",
    "box_v",
    "directional",
    "glow_bright",
    "shadow_make",
    "shadow_combine",
    "pointwise",
    "adjust_mix",
    "bokeh_boost",
    "bokeh_prefix",
    "bokeh_gather",
    "fill",
    "copy_area",
];

/// Entry points that also bind group 1 (four read-only storage buffers; see
/// [`Enc::dispatch_ext`]).
const EXT_ENTRIES: &[&str] = &["classic3d"];

/// Pixel format of every working texture: premultiplied RGBA, 32-bit float (32 bpc headroom;
/// 8/16 bpc are emulated by clamping and quantising, as on the CPU).
pub const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba32Float;

/// Uploaded layer buffers kept on the GPU (bytes).
const UPLOAD_BUDGET: usize = 1536 << 20;

/// Working textures kept for reuse once their last image is dropped (bytes).
const POOL_BUDGET: usize = 768 << 20;

/// A GPU image: premultiplied RGBA f32 in a texture (cheap to clone; immutable once written).
/// Working images come from the context's texture pool and go back to it when the last clone
/// is dropped.
#[derive(Clone, Debug)]
pub struct GpuImage {
    pub texture: wgpu::Texture,
    /// The texture's default view (made once: kernels bind it on every dispatch).
    pub(crate) view: wgpu::TextureView,
    pub width: u32,
    pub height: u32,
    _lease: Option<Arc<Lease>>,
    /// Already clamped and quantised to this many levels (8/16 bpc), so quantising again is a
    /// no-op (see `ops::quantize`).
    pub(crate) levels: Option<f32>,
}

impl GpuImage {
    /// A pooled working image that no other `GpuImage` shares, so writing into it in place
    /// cannot change what anything else reads (uploads, shared zeros and other unpooled
    /// textures are never unique).
    pub(crate) fn unique(&self) -> bool {
        self._lease.as_ref().is_some_and(|l| Arc::strong_count(l) == 1)
    }

    /// An image on a texture of its own (not pooled).
    pub fn new(texture: wgpu::Texture, width: u32, height: u32) -> GpuImage {
        let view = texture.create_view(&Default::default());
        GpuImage { texture, view, width, height, _lease: None, levels: None }
    }
}

/// Hands a pooled texture back to its [`Pool`] when the last [`GpuImage`] holding it drops.
struct Lease {
    texture: Pooled,
    pool: Weak<Mutex<Pool>>,
}

impl std::fmt::Debug for Lease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Lease")
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if let Some(pool) = self.pool.upgrade()
            && let Ok(mut p) = pool.lock()
        {
            p.release(self.texture.clone());
        }
    }
}

/// Recycled working textures: allocating (and zero-initialising) a 1080p RGBA f32 texture
/// costs more than compositing a small layer into it, and a frame makes several per layer.
///
/// A released texture may still be read by commands recorded in an encoder that has not been
/// submitted yet. Reusing it in another encoder that is submitted first would overwrite it
/// before those reads run, so a released texture waits until every encoder that was open when
/// it was released has been submitted (or dropped).
#[derive(Default)]
pub(crate) struct Pool {
    free: HashMap<(u32, u32), Vec<Pooled>>,
    /// (texture, newest encoder open at its release).
    released: Vec<(Pooled, u64)>,
    /// Encoders with recorded, unsubmitted work.
    open: BTreeSet<u64>,
    next: u64,
    bytes: usize,
    /// Working textures reused / newly allocated (diagnostics, tests).
    hits: u64,
    misses: u64,
}

/// Counts of uploads (CPU → GPU) and readbacks (GPU → CPU).
#[derive(Default)]
pub(crate) struct Transfers {
    ups: std::sync::atomic::AtomicU64,
    up_bytes: std::sync::atomic::AtomicU64,
    downs: std::sync::atomic::AtomicU64,
    down_bytes: std::sync::atomic::AtomicU64,
}

/// A snapshot of [`GpuContext::transfer_stats`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TransferStats {
    pub uploads: u64,
    pub upload_bytes: u64,
    pub readbacks: u64,
    pub readback_bytes: u64,
}

impl Transfers {
    fn count(&self, up: bool, bytes: usize) {
        use std::sync::atomic::Ordering::Relaxed;
        let (n, b) = if up { (&self.ups, &self.up_bytes) } else { (&self.downs, &self.down_bytes) };
        n.fetch_add(1, Relaxed);
        b.fetch_add(bytes as u64, Relaxed);
    }
}

/// A pooled working texture and its default view.
type Pooled = (wgpu::Texture, wgpu::TextureView);

fn tex_bytes(t: &wgpu::Texture) -> usize {
    t.width() as usize * t.height() as usize * 16
}

impl Pool {
    fn release(&mut self, t: Pooled) {
        match self.open.last() {
            Some(&newest) => self.released.push((t, newest)),
            None => self.make_free(t),
        }
    }

    fn make_free(&mut self, t: Pooled) {
        let b = tex_bytes(&t.0);
        if self.bytes + b > POOL_BUDGET {
            return;
        }
        self.bytes += b;
        self.free.entry((t.0.width(), t.0.height())).or_default().push(t);
    }

    fn open(&mut self) -> u64 {
        self.next += 1;
        self.open.insert(self.next);
        self.next
    }

    /// Encoder `id` was submitted or dropped: free what no open encoder can still read.
    fn close(&mut self, id: u64) {
        self.open.remove(&id);
        let oldest = self.open.first().copied().unwrap_or(u64::MAX);
        if self.released.iter().all(|(_, w)| *w >= oldest) {
            return;
        }
        let (ready, wait): (Vec<_>, Vec<_>) = std::mem::take(&mut self.released).into_iter().partition(|(_, w)| *w < oldest);
        self.released = wait;
        for (t, _) in ready {
            self.make_free(t);
        }
    }

    fn take(&mut self, w: u32, h: u32) -> Option<Pooled> {
        let t = self.free.get_mut(&(w, h)).and_then(Vec::pop);
        match &t {
            Some(t) => {
                self.bytes -= tex_bytes(&t.0);
                self.hits += 1;
            }
            None => self.misses += 1,
        }
        t
    }

    fn clear(&mut self) {
        self.free.clear();
        self.bytes = 0;
    }
}

/// Size of [`Params`] in bytes.
const PARAMS_SIZE: u64 = 256;

/// Uniform parameter block shared by every kernel (see `shaders/common.wgsl`).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Params {
    pub u: [[u32; 4]; 4],
    pub f: [[f32; 4]; 12],
}

impl Params {
    /// Append the block's bytes to `v`.
    fn write(&self, v: &mut Vec<u8>) {
        for r in &self.u {
            for x in r {
                v.extend_from_slice(&x.to_le_bytes());
            }
        }
        for r in &self.f {
            for x in r {
                v.extend_from_slice(&x.to_le_bytes());
            }
        }
    }
}

struct Upload {
    buf: Weak<Buf>,
    img: GpuImage,
    bytes: usize,
    last_use: u64,
}

#[derive(Default)]
struct Uploads {
    map: HashMap<usize, Upload>,
    bytes: usize,
    clock: u64,
}

/// The device and everything compiled for it.
pub struct GpuContext {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub(crate) name: String,
    pub(crate) max_dim: u32,
    bgl: wgpu::BindGroupLayout,
    bgl_ext: wgpu::BindGroupLayout,
    /// The kernels' shader module and pipeline layouts; each kernel's pipeline is compiled on
    /// its first dispatch ([`GpuContext::pipeline`]), so starting the device does not compile
    /// the hundreds a project never uses (~0.3 s on an M5 Pro).
    module: wgpu::ShaderModule,
    layout: wgpu::PipelineLayout,
    layout_ext: wgpu::PipelineLayout,
    pipelines: HashMap<&'static str, std::sync::OnceLock<wgpu::ComputePipeline>>,
    display_bgl: wgpu::BindGroupLayout,
    display: wgpu::ComputePipeline,
    /// Straight-alpha RGBA8 (`display.wgsl` `straight`, see [`Enc::straight_rgba8`]).
    straight: wgpu::ComputePipeline,
    dummy: wgpu::Texture,
    dummy_tex: wgpu::TextureView,
    dummy_buf: wgpu::Buffer,
    /// Distance between parameter blocks in a batch's uniform buffer (`PARAMS_SIZE` rounded
    /// up to the device's uniform offset alignment).
    ustride: usize,
    uploads: Mutex<Uploads>,
    /// Text and shape layers described for the GPU rasteriser (`crate::vector`).
    pub(crate) vectors: Mutex<crate::vector::Plans>,
    pool: Arc<Mutex<Pool>>,
    /// CPU ↔ GPU traffic (diagnostics: `bench --gpu`).
    pub(crate) transfers: Transfers,
    /// Readback staging buffers by size.
    staging: Mutex<HashMap<u64, Vec<wgpu::Buffer>>>,
    /// Transparent read-only images by size (see [`Enc::zeros`]).
    zeros: Mutex<HashMap<(u32, u32), GpuImage>>,
    /// Advanced 3D render pipelines (built on first use).
    pub(crate) adv3d: std::sync::OnceLock<crate::adv3d::Pipes>,
    /// The adapter can run the Advanced 3D rasteriser (`adv3d::raster_unsupported`); without
    /// it Advanced 3D scenes render on the CPU.
    pub(crate) adv3d_raster: bool,
    /// GPU particle pipeline (built on first use) and simulation checkpoints.
    pub(crate) particles: crate::particles::PipesCell,
    pub(crate) particle_states: crate::particles::StatesCell,
    /// Deferred readbacks (a browser worker's WebGPU device), see [`crate::deferred`].
    pub(crate) deferred: Option<Arc<crate::deferred::Deferred>>,
    /// The device was lost or stopped answering ([`GpuContext::lost`]).
    pub(crate) lost: Arc<std::sync::atomic::AtomicBool>,
}

fn tex_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: false },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

fn storage_tex_entry(binding: u32, format: wgpu::TextureFormat) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::StorageTexture { access: wgpu::StorageTextureAccess::WriteOnly, format, view_dimension: wgpu::TextureViewDimension::D2 },
        count: None,
    }
}

impl GpuContext {
    /// Build on an existing device (the desktop app shares egui-wgpu's). `Err` when the
    /// adapter cannot run the compositor (no compute shaders, e.g. WebGL2; no float storage
    /// textures) or the device was created with limits below what its pipelines bind.
    pub fn new(adapter: &wgpu::Adapter, device: wgpu::Device, queue: wgpu::Queue) -> Result<GpuContext, String> {
        let info = adapter.get_info();
        if !adapter.get_downlevel_capabilities().flags.contains(wgpu::DownlevelFlags::COMPUTE_SHADERS) {
            return Err(format!("{} ({:?}): no compute shaders", info.name, info.backend));
        }
        // egui-wgpu asks for WebGL2's limits on GL (no storage buffers at all): building the
        // pipelines there would be a validation error, which release builds only log.
        let l = device.limits();
        let needs = [
            // `adv3d`'s post kernels bind 7 (its rasteriser's fragment stage 6).
            ("max_storage_buffers_per_shader_stage", l.max_storage_buffers_per_shader_stage, 7),
            ("max_storage_textures_per_shader_stage", l.max_storage_textures_per_shader_stage, 1),
            ("max_bind_groups", l.max_bind_groups, 2),
            ("max_compute_workgroup_size_x", l.max_compute_workgroup_size_x, 64),
            ("max_compute_workgroup_size_y", l.max_compute_workgroup_size_y, 16),
            ("max_compute_invocations_per_workgroup", l.max_compute_invocations_per_workgroup, 256),
        ];
        if let Some((limit, have, need)) = needs.iter().find(|(_, have, need)| have < need) {
            return Err(format!("{} ({:?}): device limit {limit} is {have}, needs {need}", info.name, info.backend));
        }
        for f in [FORMAT, wgpu::TextureFormat::Rgba8Unorm] {
            if !adapter.get_texture_format_features(f).allowed_usages.contains(wgpu::TextureUsages::STORAGE_BINDING) {
                return Err(format!("{} ({:?}): {f:?} storage textures unsupported", info.name, info.backend));
            }
        }
        let name = format!("{} ({:?})", info.name, info.backend);
        let adv3d_unsupported = crate::adv3d::raster_unsupported(adapter);
        if let Some(why) = &adv3d_unsupported {
            log::info!("gpu {name}: Advanced 3D renders on the CPU ({why})");
        }
        let src = [
            include_str!("shaders/common.wgsl"),
            include_str!("shaders/kernels.wgsl"),
            include_str!("shaders/classic3d.wgsl"),
            include_str!("shaders/fx_color.wgsl"),
            include_str!("shaders/fx_distort.wgsl"),
            include_str!("shaders/fx_generate.wgsl"),
            include_str!("shaders/fx_key.wgsl"),
            include_str!("shaders/fx_stylize.wgsl"),
            include_str!("shaders/fx_noise.wgsl"),
            include_str!("shaders/fx_tone.wgsl"),
            include_str!("shaders/fx_warp.wgsl"),
            include_str!("shaders/fx_extra.wgsl"),
            include_str!("shaders/fx_depth.wgsl"),
            include_str!("shaders/fx_lut.wgsl"),
            include_str!("shaders/fx_sim.wgsl"),
            include_str!("shaders/fx_particles.wgsl"),
            include_str!("shaders/fx_vr.wgsl"),
            include_str!("shaders/fx_light.wgsl"),
            include_str!("shaders/fx_transition.wgsl"),
            include_str!("shaders/fx_text.wgsl"),
            include_str!("shaders/fx_time.wgsl"),
            include_str!("shaders/fx_pixel2.wgsl"),
            include_str!("shaders/fx_gen2.wgsl"),
            include_str!("shaders/sky.wgsl"),
            include_str!("shaders/vector.wgsl"),
        ]
        .concat();
        let module =
            device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("effectcraft kernels"), source: wgpu::ShaderSource::Wgsl(src.into()) });
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("effectcraft kernels"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    // One uniform buffer per batch of dispatches, each at its own offset.
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: wgpu::BufferSize::new(PARAMS_SIZE),
                    },
                    count: None,
                },
                tex_entry(1),
                tex_entry(2),
                storage_tex_entry(3, FORMAT),
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("effectcraft kernels"),
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });
        let storage = |binding: u32| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: true }, has_dynamic_offset: false, min_binding_size: None },
            count: None,
        };
        let bgl_ext = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("effectcraft kernels (ext)"),
            entries: &[storage(0), storage(1), storage(2), storage(3)],
        });
        let layout_ext = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("effectcraft kernels (ext)"),
            bind_group_layouts: &[Some(&bgl), Some(&bgl_ext)],
            immediate_size: 0,
        });
        let pipelines = ENTRIES
            .iter()
            .chain(crate::fx_color::KERNELS)
            .chain(crate::fx_distort::KERNELS)
            .chain(crate::fx_generate::KERNELS)
            .chain(crate::fx_key::KERNELS)
            .chain(crate::fx_stylize::KERNELS)
            .chain(crate::fx_noise::KERNELS)
            .chain(crate::fx_tone::KERNELS)
            .chain(crate::fx_warp::KERNELS)
            .chain(crate::fx_extra::KERNELS)
            .chain(crate::fx_depth::KERNELS)
            .chain(crate::fx_lut::KERNELS)
            .chain(crate::fx_sim::KERNELS)
            .chain(crate::fx_particles::KERNELS)
            .chain(crate::fx_vr::KERNELS)
            .chain(crate::fx_light::KERNELS)
            .chain(crate::fx_transition::KERNELS)
            .chain(crate::fx_text::KERNELS)
            .chain(crate::fx_time::KERNELS)
            .chain(crate::fx_pixel2::KERNELS)
            .chain(crate::fx_gen2::KERNELS)
            .chain(crate::adv3d::SKY_KERNELS)
            .chain(crate::vector::KERNELS)
            .chain(EXT_ENTRIES)
            .map(|e| (*e, std::sync::OnceLock::new()))
            .collect();
        let dmodule = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("effectcraft display"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/display.wgsl").into()),
        });
        let display_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("effectcraft display"),
            entries: &[tex_entry(1), storage_tex_entry(3, wgpu::TextureFormat::Rgba8Unorm)],
        });
        let dlayout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("effectcraft display"),
            bind_group_layouts: &[Some(&display_bgl)],
            immediate_size: 0,
        });
        let dpipe = |entry: &'static str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&dlayout),
                module: &dmodule,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let (display, straight) = (dpipe("display"), dpipe("straight"));
        let dummy = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("dummy"),
            size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let dummy_buf =
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some("dummy"), contents: &[0u8; 16], usage: wgpu::BufferUsages::STORAGE });
        let max_dim = device.limits().max_texture_dimension_2d;
        let ustride = (PARAMS_SIZE as usize).next_multiple_of(device.limits().min_uniform_buffer_offset_alignment.max(1) as usize);
        Ok(GpuContext {
            device,
            queue,
            name,
            max_dim,
            bgl,
            bgl_ext,
            module,
            layout,
            layout_ext,
            pipelines,
            display_bgl,
            display,
            straight,
            dummy_tex: dummy.create_view(&Default::default()),
            dummy,
            dummy_buf,
            ustride,
            uploads: Mutex::new(Uploads::default()),
            vectors: Default::default(),
            pool: Default::default(),
            staging: Default::default(),
            transfers: Default::default(),
            zeros: Default::default(),
            adv3d: std::sync::OnceLock::new(),
            adv3d_raster: adv3d_unsupported.is_none(),
            particles: Default::default(),
            particle_states: Default::default(),
            deferred: None,
            lost: Default::default(),
        })
    }

    /// Kernel `entry`'s pipeline, compiled on first use (`None`: no such kernel). A kernel
    /// compiles to the same pipeline whenever it is first used, so pictures do not depend on it.
    fn pipeline(&self, entry: &str) -> Option<&wgpu::ComputePipeline> {
        let (entry, cell) = self.pipelines.get_key_value(entry)?;
        Some(cell.get_or_init(|| {
            let layout = if EXT_ENTRIES.contains(entry) { &self.layout_ext } else { &self.layout };
            self.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(layout),
                module: &self.module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        }))
    }

    /// Compile every kernel's pipeline now (tests: a kernel that fails to compile fails loudly).
    #[cfg(test)]
    pub(crate) fn compile_all(&self) -> usize {
        self.pipelines.keys().filter(|e| self.pipeline(e).is_some()).count()
    }

    #[cfg(test)]
    pub(crate) fn pipelines_len(&self) -> usize {
        self.pipelines.len()
    }

    /// Switch to deferred readbacks (see [`crate::deferred`]): readbacks are never waited for.
    pub fn set_deferred(&mut self, on: bool) {
        self.deferred = on.then(Default::default);
    }

    pub fn deferred(&self) -> Option<&Arc<crate::deferred::Deferred>> {
        self.deferred.as_ref()
    }

    /// A device of its own on the best adapter, without blocking (a browser worker: WebGPU
    /// only; natively any backend). `Err` says why there is none.
    pub async fn request() -> Result<GpuContext, String> {
        #[allow(unused_mut)]
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        #[cfg(target_arch = "wasm32")]
        {
            desc.backends = wgpu::Backends::BROWSER_WEBGPU;
        }
        let instance = wgpu::Instance::new(desc);
        // Windows: DX12 before Vulkan, discrete before integrated ([`adapter_rank`]); wgpu alone
        // takes Vulkan over DX12 on the same card.
        #[cfg(windows)]
        let adapter = {
            let adapters = instance.enumerate_adapters(wgpu::Backends::all()).await;
            let best = adapters.iter().enumerate().min_by_key(|(i, a)| {
                let info = a.get_info();
                (adapter_rank(info.backend, info.device_type), *i)
            });
            best.map(|(_, a)| a.clone()).ok_or_else(|| "no adapter: none found".to_string())?
        };
        #[cfg(not(windows))]
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions { power_preference: wgpu::PowerPreference::HighPerformance, ..Default::default() })
            .await
            .map_err(|e| format!("no adapter: {e}"))?;
        let limits = adapter.limits();
        let required_limits = wgpu::Limits {
            max_texture_dimension_2d: limits.max_texture_dimension_2d.min(16384),
            max_buffer_size: limits.max_buffer_size,
            ..wgpu::Limits::default()
        };
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor { label: Some("effectcraft gpu"), required_limits, ..Default::default() })
            .await
            .map_err(|e| format!("no device: {e}"))?;
        device.on_uncaptured_error(Arc::new(|e| {
            // Under test a validation error (a WGSL typo invalidates every kernel) fails loudly.
            #[cfg(test)]
            #[allow(clippy::panic)] // test builds only
            {
                panic!("wgpu: {e}")
            }
            #[cfg(not(test))]
            log::error!("wgpu: {e}")
        }));
        let ctx = GpuContext::new(&adapter, device, queue)?;
        // A lost device (driver reset, out of memory, a stuck kernel) can't render: every later
        // frame goes to the CPU at once instead of failing or waiting on the GPU.
        let lost = ctx.lost.clone();
        ctx.device.set_device_lost_callback(move |reason, msg| {
            log::error!("gpu: device lost ({reason:?}: {msg}); rendering on the CPU");
            lost.store(true, std::sync::atomic::Ordering::Relaxed);
        });
        Ok(ctx)
    }

    /// A device of its own on the best adapter (CLI, tests, benchmarks). `None` when no
    /// adapter qualifies.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn headless() -> Option<GpuContext> {
        pollster::block_on(GpuContext::request()).map_err(|e| log::info!("gpu: {e}")).ok()
    }

    /// Readbacks (GPU → CPU) are possible: waited for natively, or deferred (a browser
    /// worker, [`crate::deferred`]). Impossible on the browser's main thread.
    pub fn can_readback(&self) -> bool {
        self.can_wait() || (self.deferred.is_some() && !self.lost())
    }

    /// The device was lost, or a wait for it timed out ([`GPU_WAIT`]): nothing renders on it any more.
    pub fn lost(&self) -> bool {
        self.lost.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Readbacks can be waited for (natively, unless deferred). Steps that read back without a
    /// key ([`crate::deferred`]) need this.
    pub fn can_wait(&self) -> bool {
        cfg!(not(target_arch = "wasm32")) && self.deferred.is_none() && !self.lost()
    }

    pub(crate) fn fits(&self, w: u32, h: u32) -> bool {
        w > 0 && h > 0 && w <= self.max_dim && h <= self.max_dim
    }

    /// A new (zeroed) texture of its own (not pooled).
    pub(crate) fn image(&self, w: u32, h: u32) -> GpuImage {
        GpuImage::new(self.texture(w, h), w, h)
    }

    fn texture(&self, w: u32, h: u32) -> wgpu::Texture {
        self.device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d { width: w.max(1), height: h.max(1), depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        })
    }

    /// A pooled working texture: (image, reused). A reused texture holds old pixels; a new
    /// one is zeroed.
    fn pooled(&self, w: u32, h: u32) -> (GpuImage, bool) {
        let (w, h) = (w.max(1), h.max(1));
        let reused = self.pool.lock().ok().and_then(|mut p| p.take(w, h));
        let was_reused = reused.is_some();
        let (texture, view) = reused.unwrap_or_else(|| {
            let t = self.texture(w, h);
            let v = t.create_view(&Default::default());
            (t, v)
        });
        let lease = Arc::new(Lease { texture: (texture.clone(), view.clone()), pool: Arc::downgrade(&self.pool) });
        (GpuImage { texture, view, width: w, height: h, _lease: Some(lease), levels: None }, was_reused)
    }

    /// Uploads and readbacks so far (images; uploads of cached layers count once).
    pub fn transfer_stats(&self) -> TransferStats {
        use std::sync::atomic::Ordering::Relaxed;
        let t = &self.transfers;
        TransferStats {
            uploads: t.ups.load(Relaxed),
            upload_bytes: t.up_bytes.load(Relaxed),
            readbacks: t.downs.load(Relaxed),
            readback_bytes: t.down_bytes.load(Relaxed),
        }
    }

    /// Texture pool counters: (working textures reused, newly allocated).
    pub fn pool_stats(&self) -> (u64, u64) {
        self.pool.lock().map(|p| (p.hits, p.misses)).unwrap_or_default()
    }

    /// Upload a CPU image (`None` when it does not fit the device).
    pub fn upload_image(&self, img: &Image) -> Option<GpuImage> {
        if !self.fits(img.width, img.height) {
            return None;
        }
        self.transfers.count(true, img.data.len() * 16);
        let g = self.image(img.width, img.height);
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &g.texture, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            bytemuck::cast_slice(&img.data),
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(img.width * 16), rows_per_image: Some(img.height) },
            wgpu::Extent3d { width: img.width, height: img.height, depth_or_array_layers: 1 },
        );
        Some(g)
    }

    /// The uploaded texture of a (layer cache) buffer while the same `Arc` is alive: static
    /// layers upload once, not every frame (see [`Enc::upload_buf`]).
    fn uploaded(&self, buf: &Arc<Buf>) -> Option<GpuImage> {
        let key = Arc::as_ptr(buf) as usize;
        let mut u = self.uploads.lock().ok()?;
        u.clock += 1;
        let now = u.clock;
        let e = u.map.get_mut(&key)?;
        if !e.buf.upgrade().is_some_and(|b| Arc::ptr_eq(&b, buf)) {
            return None;
        }
        e.last_use = now;
        Some(e.img.clone())
    }

    /// Remember `img` as the upload of `buf` (once the commands writing it are submitted).
    fn remember_upload(&self, buf: &Arc<Buf>, img: GpuImage) {
        let key = Arc::as_ptr(buf) as usize;
        if let Ok(mut u) = self.uploads.lock() {
            let bytes = buf.img.data.len() * 16;
            let now = u.clock;
            if let Some(old) = u.map.insert(key, Upload { buf: Arc::downgrade(buf), img, bytes, last_use: now }) {
                u.bytes -= old.bytes;
            }
            u.bytes += bytes;
            // Drop textures of freed buffers, then the least recently used over budget.
            if u.bytes > UPLOAD_BUDGET {
                let dead: Vec<usize> = u.map.iter().filter(|(_, e)| e.buf.strong_count() == 0).map(|(k, _)| *k).collect();
                for k in dead {
                    if let Some(e) = u.map.remove(&k) {
                        u.bytes -= e.bytes;
                    }
                }
            }
            while u.bytes > UPLOAD_BUDGET {
                let Some(k) = u.map.iter().min_by_key(|(_, e)| e.last_use).map(|(k, _)| *k) else { break };
                if let Some(e) = u.map.remove(&k) {
                    u.bytes -= e.bytes;
                }
            }
        }
    }

    /// Forget uploaded layer textures.
    pub fn clear_uploads(&self) {
        if let Ok(mut u) = self.uploads.lock() {
            u.map.clear();
            u.bytes = 0;
        }
        if let Ok(mut p) = self.pool.lock() {
            p.clear();
        }
        if let Ok(mut s) = self.staging.lock() {
            s.clear();
        }
        if let Ok(mut v) = self.vectors.lock() {
            *v = Default::default();
        }
    }
}

/// Records GPU work for one render (a command encoder submitted at readback or the end).
///
/// Kernel dispatches and texture copies are batched: [`Enc::dispatch`] only notes the dispatch
/// and its parameters; the batch is recorded when anything needs the encoder itself, before a
/// submission, or every [`BATCH`] steps. A batch's parameter blocks share one uniform buffer
/// (bound at dynamic offsets) and its consecutive dispatches one compute pass, so a small layer
/// costs a bind group and a few bytes rather than a buffer, a pass and the queue's lock.
pub(crate) struct Enc<'g> {
    pub g: &'g GpuContext,
    /// The open command encoder and its id in the texture pool.
    enc: Option<(wgpu::CommandEncoder, u64)>,
    /// Steps noted but not yet recorded, and their parameter blocks (`ustride` apart).
    ops: Vec<Op<'g>>,
    params: Vec<u8>,
    /// Layer buffers uploaded by this encoder's commands: shared with other renders
    /// ([`GpuContext::remember_upload`]) once submitted, so no other thread can read a texture
    /// before the copy that fills it.
    fresh: Vec<(Arc<Buf>, GpuImage)>,
    /// Steps recorded or noted since the last submission.
    pending: usize,
    /// Compute passes noted since the last submission (see [`MAX_PASSES`]).
    passes: usize,
    /// The last submission of this encoder (readbacks wait for it, not for other threads' work).
    submitted: Option<wgpu::SubmissionIndex>,
    /// A step could not get its GPU resources (see [`Enc::failed`]).
    failed: std::cell::Cell<bool>,
}

/// Longest wait for one render's GPU work before the device counts as stuck
/// ([`GpuContext::lost`]): a frame takes milliseconds, so this only trips on a hung GPU.
const GPU_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// Size step of [`Enc::scratch_area`] textures.
const AREA_STEP: u32 = 32;

/// Steps per submission (bounds command buffers and the transient textures they hold).
const BATCH: usize = 256;

/// Compute passes per submission. wgpu-core records each compute pass in command buffers of its
/// own (the pass and the barriers before it), and Metal refuses a queue more than 4096 command
/// buffers made and not yet submitted, reporting the device lost. 256 steps that alternate
/// copies and dispatches make ~400 of them, so 16 frames rendering at once (an export's
/// graphics pool) crossed the limit on long motion-graphics exports. This keeps an encoder to a
/// few dozen.
pub(crate) const MAX_PASSES: usize = 16;

/// A batched step (see [`Enc`]).
// Nearly every step is a dispatch, kept in a short-lived Vec: boxing it would only add an
// allocation per dispatch.
#[allow(clippy::large_enum_variant)]
enum Op<'g> {
    Dispatch {
        pipe: &'g wgpu::ComputePipeline,
        /// Offset of its parameter block in the batch's uniform buffer.
        offset: u32,
        src: wgpu::TextureView,
        aux: Option<wgpu::TextureView>,
        out: wgpu::TextureView,
        data: Option<wgpu::Buffer>,
        ext: Option<[wgpu::Buffer; 4]>,
        groups: (u32, u32),
    },
    Copy {
        src: wgpu::Texture,
        dst: wgpu::Texture,
        at: (u32, u32),
        size: (u32, u32),
    },
    /// Staging buffer (rows `bytes_per_row` apart) → texture.
    Upload {
        src: wgpu::Buffer,
        bytes_per_row: u32,
        dst: wgpu::Texture,
        size: (u32, u32),
    },
}

impl Drop for Enc<'_> {
    fn drop(&mut self) {
        // Unsubmitted work is discarded, so nothing recorded will read pooled textures.
        if let Some((_, id)) = self.enc.take()
            && let Ok(mut p) = self.g.pool.lock()
        {
            p.close(id);
        }
    }
}

impl<'g> Enc<'g> {
    pub fn new(g: &'g GpuContext) -> Enc<'g> {
        Enc { g, enc: None, ops: Vec::new(), params: Vec::new(), fresh: Vec::new(), pending: 0, passes: 0, submitted: None, failed: Default::default() }
    }

    /// The command encoder, with every batched step recorded into it.
    pub(crate) fn encoder(&mut self) -> &mut wgpu::CommandEncoder {
        self.flush();
        self.raw()
    }

    /// The open command encoder (opened in the texture pool on first use, so textures released
    /// while steps are noted wait for this encoder's submission).
    fn raw(&mut self) -> &mut wgpu::CommandEncoder {
        let g = self.g;
        &mut self
            .enc
            .get_or_insert_with(|| {
                let id = g.pool.lock().map(|mut p| p.open()).unwrap_or(0);
                (g.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("effectcraft") }), id)
            })
            .0
    }

    /// Record the batched steps: one uniform buffer for their parameters, one compute pass per
    /// run of dispatches, copies between them.
    fn flush(&mut self) {
        if self.ops.is_empty() {
            return;
        }
        let g = self.g;
        // Uploads first: each fills a texture of its own that only later steps read, so moving
        // them ahead keeps the batch's dispatches in one compute pass.
        let (mut ops, rest): (Vec<Op<'g>>, Vec<Op<'g>>) = std::mem::take(&mut self.ops).into_iter().partition(|o| matches!(o, Op::Upload { .. }));
        ops.extend(rest);
        let ub = g.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("params"),
            contents: &self.params,
            usage: wgpu::BufferUsages::UNIFORM,
        });
        self.params.clear();
        let uniform = wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: &ub, offset: 0, size: wgpu::BufferSize::new(PARAMS_SIZE) });
        let enc = self.raw();
        let mut i = 0;
        while i < ops.len() {
            match &ops[i] {
                Op::Copy { src, dst, at, size } => {
                    enc.copy_texture_to_texture(
                        wgpu::TexelCopyTextureInfo { texture: src, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                        wgpu::TexelCopyTextureInfo {
                            texture: dst,
                            mip_level: 0,
                            origin: wgpu::Origin3d { x: at.0, y: at.1, z: 0 },
                            aspect: wgpu::TextureAspect::All,
                        },
                        wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
                    );
                    i += 1;
                    continue;
                }
                Op::Upload { src, bytes_per_row, dst, size } => {
                    enc.copy_buffer_to_texture(
                        wgpu::TexelCopyBufferInfo {
                            buffer: src,
                            layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(*bytes_per_row), rows_per_image: Some(size.1) },
                        },
                        wgpu::TexelCopyTextureInfo { texture: dst, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                        wgpu::Extent3d { width: size.0, height: size.1, depth_or_array_layers: 1 },
                    );
                    i += 1;
                    continue;
                }
                Op::Dispatch { .. } => {}
            }
            let j = ops[i..].iter().position(|o| !matches!(o, Op::Dispatch { .. })).map_or(ops.len(), |k| i + k);
            let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("effectcraft"), timestamp_writes: None });
            for op in &ops[i..j] {
                let Op::Dispatch { pipe, offset, src, aux, out, data, ext, groups } = op else { continue };
                let bg = g.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: None,
                    layout: &g.bgl,
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: uniform.clone() },
                        wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(src) },
                        wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(aux.as_ref().unwrap_or(&g.dummy_tex)) },
                        wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(out) },
                        wgpu::BindGroupEntry { binding: 4, resource: data.as_ref().unwrap_or(&g.dummy_buf).as_entire_binding() },
                    ],
                });
                pass.set_pipeline(pipe);
                pass.set_bind_group(0, &bg, &[*offset]);
                if let Some(b) = ext {
                    let bg_ext = g.device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: None,
                        layout: &g.bgl_ext,
                        entries: &[
                            wgpu::BindGroupEntry { binding: 0, resource: b[0].as_entire_binding() },
                            wgpu::BindGroupEntry { binding: 1, resource: b[1].as_entire_binding() },
                            wgpu::BindGroupEntry { binding: 2, resource: b[2].as_entire_binding() },
                            wgpu::BindGroupEntry { binding: 3, resource: b[3].as_entire_binding() },
                        ],
                    });
                    pass.set_bind_group(1, &bg_ext, &[]);
                }
                pass.dispatch_workgroups(groups.0.max(1), groups.1.max(1), 1);
            }
            drop(pass);
            i = j;
        }
    }

    /// Note a step; submit every [`BATCH`] steps or [`MAX_PASSES`] compute passes.
    fn note(&mut self, op: Op<'g>) {
        self.raw();
        // A dispatch after anything else (or after a flush) starts a compute pass.
        // Uploads are recorded ahead of the batch (see `flush`), so they don't split a pass.
        if matches!(op, Op::Dispatch { .. }) && !matches!(self.ops.iter().rev().find(|o| !matches!(o, Op::Upload { .. })), Some(Op::Dispatch { .. })) {
            self.passes += 1;
        }
        self.ops.push(op);
        self.pending += 1;
        if self.pending >= BATCH || self.passes >= MAX_PASSES {
            self.submit();
        }
    }

    /// A new zeroed image (pooled; a reused texture is cleared by a kernel).
    pub fn image(&mut self, w: u32, h: u32) -> GpuImage {
        let (img, reused) = self.g.pooled(w, h);
        if reused {
            self.fill(&img, 0.0);
        }
        img
    }

    /// A new image for a kernel that writes every pixel of it (pooled; contents undefined).
    /// Under test it starts out as NaNs, so a kernel that skips pixels fails the CPU oracle.
    pub fn scratch(&mut self, w: u32, h: u32) -> GpuImage {
        let (img, _) = self.g.pooled(w, h);
        if cfg!(test) && poison_scratch() {
            self.fill(&img, f32::NAN);
        }
        img
    }

    /// A transparent image to read from (shared per size; never written).
    pub fn zeros(&self, w: u32, h: u32) -> GpuImage {
        let (w, h) = (w.max(1), h.max(1));
        let Ok(mut z) = self.g.zeros.lock() else { return self.g.image(w, h) };
        if z.len() > 8 && !z.contains_key(&(w, h)) {
            z.clear();
        }
        z.entry((w, h)).or_insert_with(|| self.g.image(w, h)).clone()
    }

    /// Set every pixel of `img` to `v`.
    fn fill(&mut self, img: &GpuImage, v: f32) {
        let mut p = Params::default();
        p.f[0] = [v; 4];
        let dummy = GpuImage { texture: self.g.dummy.clone(), view: self.g.dummy_tex.clone(), width: 1, height: 1, _lease: None, levels: None };
        self.pixels("fill", &p, &dummy, None, img, None);
    }

    /// Run kernel `entry` writing `out` (dispatched over `groups` workgroups).
    pub fn dispatch(
        &mut self,
        entry: &str,
        p: &Params,
        src: &GpuImage,
        aux: Option<&GpuImage>,
        out: &GpuImage,
        data: Option<&wgpu::Buffer>,
        groups: (u32, u32),
    ) {
        self.dispatch_ext(entry, p, src, aux, out, data, groups, None);
    }

    /// [`Enc::dispatch`] for the kernels in `EXT_ENTRIES`, with their group 1 storage buffers.
    #[allow(clippy::too_many_arguments)]
    pub fn dispatch_ext(
        &mut self,
        entry: &str,
        p: &Params,
        src: &GpuImage,
        aux: Option<&GpuImage>,
        out: &GpuImage,
        data: Option<&wgpu::Buffer>,
        groups: (u32, u32),
        ext: Option<[&wgpu::Buffer; 4]>,
    ) {
        let g = self.g;
        let Some(pipe) = g.pipeline(entry) else {
            log::error!("gpu: no kernel {entry}");
            return;
        };
        let offset = self.params.len();
        p.write(&mut self.params);
        self.params.resize(offset + g.ustride, 0);
        self.note(Op::Dispatch {
            pipe,
            offset: offset as u32,
            src: src.view.clone(),
            aux: aux.map(|a| a.view.clone()),
            out: out.view.clone(),
            data: data.cloned(),
            ext: ext.map(|b| b.map(Clone::clone)),
            groups,
        });
    }

    /// Per-pixel kernel over `out`'s size (16×16 workgroups).
    pub fn pixels(&mut self, entry: &str, p: &Params, src: &GpuImage, aux: Option<&GpuImage>, out: &GpuImage, data: Option<&wgpu::Buffer>) {
        let groups = (out.width.div_ceil(16), out.height.div_ceil(16));
        self.dispatch(entry, p, src, aux, out, data, groups);
    }

    /// Copy `src` into a larger zeroed image at (`x`, `y`) (Buf::pad).
    pub fn copy_into(&mut self, src: &GpuImage, dst: &GpuImage, x: u32, y: u32) {
        self.copy_part(src, dst, (x, y), (src.width, src.height));
    }

    /// Copy the top-left `size` pixels of `src` into `dst` at `at`.
    /// Recorded as a `copy_area` dispatch (the same f32 texels as a texture copy), so a
    /// frame's layers (warp into an area, copy it back) stay in one compute pass: a texture
    /// copy between dispatches splits the pass, and on Metal every pass costs command buffers
    /// of its own (a 180-layer graphic made ~500 per frame and waited on Metal's limit).
    pub fn copy_part(&mut self, src: &GpuImage, dst: &GpuImage, at: (u32, u32), size: (u32, u32)) {
        if src.texture == dst.texture {
            self.note(Op::Copy { src: src.texture.clone(), dst: dst.texture.clone(), at, size });
            return;
        }
        let mut p = Params::default();
        p.u[1] = [at.0, at.1, size.0, size.1];
        self.dispatch("copy_area", &p, src, None, dst, None, (size.0.div_ceil(16), size.1.div_ceil(16)));
    }

    /// A scratch image of at least `w × h` pixels, its size rounded up to a multiple of
    /// [`AREA_STEP`] so the texture pool can reuse it for areas of nearby sizes (a turning or
    /// moving layer's area changes size every frame). Only for kernels whose result is read
    /// back through [`Enc::copy_part`] of the area, never sampled whole.
    pub fn scratch_area(&mut self, w: u32, h: u32) -> GpuImage {
        let step = |v: u32| v.next_multiple_of(AREA_STEP).min(self.g.max_dim).max(v);
        self.scratch(step(w), step(h))
    }

    /// Submit recorded work.
    pub fn submit(&mut self) {
        self.flush();
        if let Some((enc, id)) = self.enc.take() {
            self.submitted = Some(self.g.queue.submit([enc.finish()]));
            if let Ok(mut p) = self.g.pool.lock() {
                p.close(id);
            }
        }
        for (buf, img) in self.fresh.drain(..) {
            self.g.remember_upload(&buf, img);
        }
        self.pending = 0;
        self.passes = 0;
    }

    /// Upload a CPU image into a texture of its own, copied in this encoder's commands from a
    /// staging buffer filled while mapped (`None` when it does not fit the device). Unlike
    /// [`GpuContext::upload_image`] (`Queue::write_texture`, which copies the pixels into the
    /// queue's staging memory under the queue's lock, so frame workers uploading at once wait on
    /// each other), no lock is held while the pixels are copied.
    pub fn upload_image(&mut self, img: &Image) -> Option<GpuImage> {
        let g = self.g;
        if !g.fits(img.width, img.height) {
            return None;
        }
        g.transfers.count(true, img.data.len() * 16);
        let out = g.image(img.width, img.height);
        let row = img.width as usize * 16;
        let padded = row.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize;
        let staging = g.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("upload"),
            size: (padded * img.height as usize) as u64,
            usage: wgpu::BufferUsages::MAP_WRITE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: true,
        });
        {
            let mut view = staging.get_mapped_range_mut(..).ok()?;
            let src: &[u8] = bytemuck::cast_slice(&img.data);
            if row == padded {
                view.copy_from_slice(src);
            } else {
                for (y, r) in src.chunks_exact(row).enumerate() {
                    view.slice(y * padded..y * padded + row).copy_from_slice(r);
                }
            }
        }
        staging.unmap();
        self.note(Op::Upload { src: staging, bytes_per_row: padded as u32, dst: out.texture.clone(), size: (img.width, img.height) });
        Some(out)
    }

    /// Upload a (layer cache) buffer, reusing the texture while the same `Arc` is alive: static
    /// layers upload once, not every frame.
    pub(crate) fn upload_buf(&mut self, buf: &Arc<Buf>) -> Option<GpuImage> {
        if let Some(img) = self.g.uploaded(buf) {
            return Some(img);
        }
        if let Some((_, img)) = self.fresh.iter().find(|(b, _)| Arc::ptr_eq(b, buf)) {
            return Some(img.clone());
        }
        let img = self.upload_image(&buf.img)?;
        self.fresh.push((buf.clone(), img.clone()));
        Some(img)
    }

    /// Read an image back to the CPU (submits and waits). `None` where readback is impossible.
    pub fn download(&mut self, img: &GpuImage) -> Option<Image> {
        let mut out = Image::new(img.width, img.height);
        let dst: &mut [u8] = bytemuck::cast_slice_mut(&mut out.data);
        self.read_texture_into(&img.texture, img.width, img.height, 16, dst)?;
        Some(out)
    }

    /// Tightly packed texel bytes of a texture (`bpp` bytes per pixel).
    pub fn read_texture(&mut self, texture: &wgpu::Texture, w: u32, h: u32, bpp: u32) -> Option<Vec<u8>> {
        let mut out = vec![0u8; (w * bpp) as usize * h as usize];
        self.read_texture_into(texture, w, h, bpp, &mut out)?;
        Some(out)
    }

    /// [`Enc::read_texture`] into `out` (`w × bpp × h` bytes), through a reused staging buffer.
    fn read_texture_into(&mut self, texture: &wgpu::Texture, w: u32, h: u32, bpp: u32, out: &mut [u8]) -> Option<()> {
        if !self.g.can_wait() {
            return None;
        }
        self.g.transfers.count(false, out.len());
        let row = (w * bpp) as usize;
        let padded = (w * bpp).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let size = padded as u64 * h as u64;
        let buf = self.g.staging.lock().ok().and_then(|mut s| s.get_mut(&size).and_then(Vec::pop)).unwrap_or_else(|| {
            self.g.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("readback"),
                size,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });
        self.encoder().copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo { buffer: &buf, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(padded), rows_per_image: Some(h) } },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        self.submit();
        let (tx, rx) = std::sync::mpsc::channel();
        buf.map_async(wgpu::MapMode::Read, .., move |r| {
            let _ = tx.send(r);
        });
        // Wait for this render's own work: frames rendered on other threads at the same time
        // (the editor's frame workers, export batches) are not waited for.
        if let Err(e) = self.g.device.poll(wgpu::PollType::Wait { submission_index: self.submitted.clone(), timeout: Some(GPU_WAIT) }) {
            log::error!("gpu: poll: {e}; rendering on the CPU");
            self.g.lost.store(true, std::sync::atomic::Ordering::Relaxed);
            return None;
        }
        rx.recv().ok()?.ok()?;
        {
            let view = buf.get_mapped_range(..).ok()?;
            if row == padded as usize {
                out.copy_from_slice(&view[..out.len()]);
            } else {
                for (y, dst) in out.chunks_exact_mut(row).enumerate() {
                    let s = y * padded as usize;
                    dst.copy_from_slice(&view[s..s + row]);
                }
            }
        }
        buf.unmap();
        // Keep a few staging buffers per size (frames read back at the same size every time).
        if let Ok(mut s) = self.g.staging.lock() {
            let v = s.entry(size).or_default();
            if v.len() < 2 && size <= 256 << 20 {
                v.push(buf);
            }
        }
        Some(())
    }

    /// [`Enc::read_texture`] without waiting for the GPU (the browser's main thread can't): `done`
    /// gets the bytes once the copy is mapped (from the browser's event loop on the web; from
    /// a later device poll natively).
    pub fn read_texture_async(&mut self, texture: &wgpu::Texture, w: u32, h: u32, bpp: u32, done: impl FnOnce(Option<Vec<u8>>) + wgpu::WasmNotSend + 'static) {
        let row = w * bpp;
        let padded = row.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let buf = self.g.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("readback-async"),
            size: padded as u64 * h as u64,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.encoder().copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo { buffer: &buf, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(padded), rows_per_image: Some(h) } },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        self.submit();
        let b = buf.clone();
        buf.map_async(wgpu::MapMode::Read, .., move |r| {
            let out = r.ok().and_then(|_| {
                let view = b.get_mapped_range(..).ok()?;
                let mut out = Vec::with_capacity((row * h) as usize);
                for y in 0..h as usize {
                    out.extend_from_slice(&view[y * padded as usize..y * padded as usize + row as usize]);
                }
                Some(out)
            });
            b.unmap();
            done(out);
        });
        #[cfg(not(target_arch = "wasm32"))]
        let _ = self.g.device.poll(wgpu::PollType::Poll);
    }

    /// A deferred readback of `img` (RGBA f32) under `key` (see [`crate::deferred`]): the bytes
    /// once they arrived (`Some(None)`: the readback failed), else `None` after starting the
    /// copy if needed and marking the pass missed.
    pub(crate) fn read_keyed(&mut self, img: &GpuImage, key: u128, offset: [f64; 2], scale: f64) -> Option<Option<crate::deferred::Readback>> {
        use crate::deferred::Lookup;
        let d = self.g.deferred.clone()?;
        match d.lookup(key) {
            Lookup::Ready(r) => return Some(r),
            Lookup::InFlight => {}
            Lookup::Absent => {
                self.g.transfers.count(false, img.width as usize * img.height as usize * 16);
                let done = d.start(key, img.width, img.height, offset, scale);
                self.read_texture_async(&img.texture, img.width, img.height, 16, done);
            }
        }
        d.miss();
        None
    }

    /// A data buffer for kernels that read tables (curves).
    pub fn data(&self, v: &[f32]) -> wgpu::Buffer {
        let mut bytes = Vec::with_capacity(v.len().max(4) * 4);
        for x in v {
            bytes.extend_from_slice(&x.to_le_bytes());
        }
        self.bytes(bytes)
    }

    /// Copy an image into a storage buffer (RGBA f32 rows) for kernels that read a third image
    /// through `data`: (buffer, row length in pixels).
    pub fn image_rows(&mut self, img: &GpuImage) -> (wgpu::Buffer, u32) {
        let row = (img.width * 16).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let buf = self.g.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("image rows"),
            size: row as u64 * img.height as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.encoder().copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture: &img.texture, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(img.height) },
            },
            wgpu::Extent3d { width: img.width, height: img.height, depth_or_array_layers: 1 },
        );
        (buf, row / 16)
    }

    /// A read-only storage buffer holding `bytes` (padded to 16 bytes).
    pub fn bytes(&self, mut bytes: Vec<u8>) -> wgpu::Buffer {
        while bytes.len() < 16 || !bytes.len().is_multiple_of(4) {
            bytes.push(0);
        }
        // A table the device cannot bind, or a buffer it cannot make (out of memory, a lost
        // device), fails this render (`Enc::failed`: the frame renders on the CPU) instead of
        // panicking in `create_buffer_init`; the stand-in keeps the bind group valid.
        let limits = self.g.device.limits();
        if bytes.len() as u64 > limits.max_storage_buffer_binding_size.min(limits.max_buffer_size) {
            log::warn!("gpu: a {} MB data table is over the device's limit; the frame renders on the CPU", bytes.len() >> 20);
            self.failed.set(true);
            return self.g.dummy_buf.clone();
        }
        let buf = self.g.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("data"),
            size: bytes.len() as u64,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: true,
        });
        match buf.get_mapped_range_mut(..) {
            Ok(mut view) => view.copy_from_slice(&bytes),
            Err(e) => {
                log::error!("gpu: a {} byte data buffer failed ({e}); the frame renders on the CPU", bytes.len());
                self.failed.set(true);
                return self.g.dummy_buf.clone();
            }
        }
        buf.unmap();
        buf
    }

    /// Compute passes noted since the last submission (tests).
    #[cfg(test)]
    pub(crate) fn passes(&self) -> usize {
        self.passes
    }

    /// A transparent fill of `img` (one kernel step; tests).
    #[cfg(test)]
    pub(crate) fn fill_for_test(&mut self, img: &GpuImage) {
        self.fill(img, 0.0);
    }

    /// A step of this render could not get its GPU resources ([`Enc::bytes`]): its picture is
    /// wrong, so the caller renders the frame on the CPU.
    pub(crate) fn failed(&self) -> bool {
        self.failed.get()
    }

    /// Convert to the viewer's premultiplied RGBA8 texture (egui-wgpu's native texture format).
    pub fn display(&mut self, img: &GpuImage) -> wgpu::Texture {
        self.rgba8(img, false)
    }

    /// Convert to straight-alpha RGBA8 (`Image::to_rgba8`'s conversion), for hosts that take
    /// straight colour (Assembly Pro Engine's `VideoFrame::rgba8`).
    pub fn straight_rgba8(&mut self, img: &GpuImage) -> wgpu::Texture {
        self.rgba8(img, true)
    }

    fn rgba8(&mut self, img: &GpuImage, straight: bool) -> wgpu::Texture {
        let g = self.g;
        let tex = g.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("viewer frame"),
            size: wgpu::Extent3d { width: img.width, height: img.height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let ov = tex.create_view(&Default::default());
        let bg = g.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &g.display_bgl,
            entries: &[
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&img.view) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&ov) },
            ],
        });
        let enc = self.encoder();
        {
            let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("display"), timestamp_writes: None });
            pass.set_pipeline(if straight { &g.straight } else { &g.display });
            pass.set_bind_group(0, &bg, &[]);
            pass.dispatch_workgroups(img.width.div_ceil(16), img.height.div_ceil(16), 1);
        }
        tex
    }
}

/// Under test, scratch images start out as NaNs (see [`Enc::scratch`]); timing probes turn that
/// off.
#[cfg(test)]
pub(crate) static POISON_SCRATCH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

fn poison_scratch() -> bool {
    #[cfg(test)]
    return POISON_SCRATCH.load(std::sync::atomic::Ordering::Relaxed);
    #[cfg(not(test))]
    false
}

/// Adapter preference where wgpu offers several backends (Windows): lower is better, by device type
/// (discrete, integrated, other, virtual, CPU), then backend (DX12, Vulkan / Metal, OpenGL). The
/// same order as appa-core's `assembly_gpu::adapter::rank`.
#[cfg_attr(not(windows), allow(dead_code))] // used on Windows; tested everywhere
pub(crate) fn adapter_rank(backend: wgpu::Backend, device: wgpu::DeviceType) -> (u8, u8) {
    let device = match device {
        wgpu::DeviceType::DiscreteGpu => 0,
        wgpu::DeviceType::IntegratedGpu => 1,
        wgpu::DeviceType::Other => 2,
        wgpu::DeviceType::VirtualGpu => 3,
        wgpu::DeviceType::Cpu => 4,
    };
    let backend = match backend {
        wgpu::Backend::Dx12 => 0,
        wgpu::Backend::Vulkan | wgpu::Backend::Metal => 1,
        wgpu::Backend::Gl => 2,
        _ => 3,
    };
    (device, backend)
}

#[cfg(test)]
mod adapter_rank_tests {
    use super::adapter_rank;
    use wgpu::{Backend::*, DeviceType::*};

    #[test]
    fn dx12_discrete_first_then_vulkan_then_integrated() {
        assert!(adapter_rank(Dx12, DiscreteGpu) < adapter_rank(Vulkan, DiscreteGpu));
        assert!(adapter_rank(Vulkan, DiscreteGpu) < adapter_rank(Dx12, IntegratedGpu));
        assert!(adapter_rank(Dx12, IntegratedGpu) < adapter_rank(Vulkan, IntegratedGpu));
        assert!(adapter_rank(Gl, Other) < adapter_rank(Dx12, Cpu));
    }
}
