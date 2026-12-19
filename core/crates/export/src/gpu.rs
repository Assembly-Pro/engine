//! Export frames through the GPU compositor (the playback path).
//!
//! When the host hands exports its own device ([`set_shared_device`]: the desktop app shares the
//! monitors' wgpu device) or allows a headless one ([`enable_headless`]: the CLI, MCP and the
//! benchmark do) and a wgpu adapter exists, an export whose picture needs nothing after the compositor (no
//! export effects, scaling, HDR output, alpha, frame blending or previews; see
//! `Pipeline::gpu_plain`) renders each output frame as playback does: `plan_frame` decodes and
//! plans the frame on the CPU (frames of a batch in parallel), `assembly_gpu::GpuCompositor`
//! converts the YUV planes in its shader and composites, and the sRGB result is read back. The
//! readback is asynchronous through a ring of staging buffers, so the GPU composites the next
//! frame while the previous one is copied out; the encoder gets the same straight sRGB RGBA8 it
//! gets from the CPU path. The CPU renderer stays the reference: GPU frames match it within the
//! compositor's parity tolerance (`gpu_export_matches_the_cpu_export`), not bit for bit, so
//! Export ▸ GPU rendering Off (`ExportSettings::gpu`) and every machine without an adapter keep
//! the CPU path and its exact files.

use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::{Arc, Condvar};
use std::sync::{Mutex, OnceLock, PoisonError};

#[cfg(not(target_arch = "wasm32"))]
use assembly_gpu::{GpuCompositor, PreparedPlan};
use assembly_media::memory::Window;
use assembly_render::SourceProvider;
#[cfg(not(target_arch = "wasm32"))]
use assembly_render::plan::FramePlan;

use crate::YuvLayout;
use crate::pipeline::Pipeline;

/// Staging buffers in flight: the GPU composites frame k while k−1 and k−2 are read back.
#[cfg(not(target_arch = "wasm32"))]
const RING: usize = 3;

static HEADLESS: AtomicBool = AtomicBool::new(false);
static DEVICE: OnceLock<Option<(wgpu::Device, wgpu::Queue)>> = OnceLock::new();
static SHARED: Mutex<Option<(wgpu::Device, wgpu::Queue)>> = Mutex::new(None);
/// The adapter the headless device was made on: (name, backend).
static ADAPTER: OnceLock<(String, String)> = OnceLock::new();
/// The host's set-up of a new headless device ([`on_headless_device`]).
static ON_DEVICE: OnceLock<fn(&wgpu::Device)> = OnceLock::new();

/// Let exports render on the host's own GPU device (the desktop app's monitor device: no second
/// device, its own compositor and textures, separate queue submissions), or stop them (None,
/// e.g. after a GPU error). Exports with `ExportSettings::gpu` Auto use it, before any headless
/// device.
pub fn set_shared_device(device: Option<(wgpu::Device, wgpu::Queue)>) {
    *SHARED.lock().unwrap_or_else(PoisonError::into_inner) = device;
}

/// Let exports render on a GPU device of their own, created on first use without a window
/// (hosts with no display: the CLI, the MCP server, benchmarks). Exports with
/// `ExportSettings::gpu` Auto then use it when the machine has an adapter.
pub fn enable_headless() {
    HEADLESS.store(true, Ordering::Relaxed);
}

/// Run `f` on the headless device when it is made: the CLI lets VideoToolbox pictures stay on the GPU for it
/// (zero-copy, as the app does for its monitor device), so exports skip copying, turning and uploading each frame.
pub fn on_headless_device(f: fn(&wgpu::Device)) {
    let _ = ON_DEVICE.set(f);
}

/// The device exports render on: the host's ([`set_shared_device`]), else the shared headless
/// device when allowed and available.
pub(crate) fn headless_device() -> Option<(wgpu::Device, wgpu::Queue)> {
    if let Some(d) = SHARED.lock().unwrap_or_else(PoisonError::into_inner).clone() {
        return Some(d);
    }
    if !HEADLESS.load(Ordering::Relaxed) {
        return None;
    }
    DEVICE.get_or_init(create_device).clone()
}

/// The GPU headless exports render on, as (adapter name, backend such as "Metal"), making the
/// device if needed; None when the machine has none (exports then render on the CPU).
pub fn headless_adapter() -> Option<(String, String)> {
    enable_headless();
    headless_device()?;
    ADAPTER.get().cloned()
}

#[cfg(not(target_arch = "wasm32"))]
fn create_device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance = wgpu::Instance::default();
    // Windows: DX12 before Vulkan, discrete before integrated (`assembly_gpu::adapter`)
    #[cfg(windows)]
    let adapter = {
        let adapters = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::all()));
        let infos: Vec<wgpu::AdapterInfo> = adapters.iter().map(|a| a.get_info()).collect();
        assembly_gpu::adapter::pick(&infos).and_then(|i| adapters.get(i).cloned())?
    };
    #[cfg(not(windows))]
    let adapter = pollster::block_on(
        instance.request_adapter(&wgpu::RequestAdapterOptions { power_preference: wgpu::PowerPreference::HighPerformance, ..Default::default() }),
    )
    .ok()?;
    // A software rasteriser (Mesa llvmpipe on Linux machines without a GPU, WARP on Windows) is a
    // GPU emulated on the CPU: the CPU renderer exports the same picture ~2.6x faster than llvmpipe
    // (render-speed 12-14, platforms lane), so headless exports use it instead.
    if adapter.get_info().device_type == wgpu::DeviceType::Cpu {
        log::info!("export: {} is a software rasteriser; exports render on the CPU", assembly_gpu::adapter::describe(&adapter.get_info()));
        return None;
    }
    // 16-bit normalised textures when the adapter has them: 10-bit zero-copy pictures (`assembly_gpu::wanted_features`)
    let required_features = assembly_gpu::wanted_features(adapter.features());
    let r = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor { label: Some("export"), required_features, ..Default::default() }));
    match r {
        Ok(dq) => {
            if let Some(f) = ON_DEVICE.get() {
                f(&dq.0);
            }
            let info = adapter.get_info();
            log::info!("export: GPU rendering on {}", assembly_gpu::adapter::describe(&info));
            let _ = ADAPTER.set((info.name, format!("{:?}", info.backend)));
            Some(dq)
        }
        Err(e) => {
            log::info!("export: no GPU device ({e}); exports render on the CPU");
            None
        }
    }
}

/// Whether this machine has no GPU but a software rasteriser (Mesa llvmpipe, Microsoft WARP), or
/// no adapter at all. Rendering on a software rasteriser is slower than the CPU renderers (headless
/// exports skip it in `create_device`; the engine's graphics compositor asks this before it starts
/// its own device on Linux and Windows).
#[cfg(not(target_arch = "wasm32"))]
pub fn no_hardware_adapter() -> bool {
    let adapters = pollster::block_on(wgpu::Instance::default().enumerate_adapters(wgpu::Backends::all()));
    adapters.iter().all(|a| a.get_info().device_type == wgpu::DeviceType::Cpu)
}

#[cfg(target_arch = "wasm32")]
fn create_device() -> Option<(wgpu::Device, wgpu::Queue)> {
    None
}

/// One staging buffer of the readback ring.
#[cfg(not(target_arch = "wasm32"))]
struct Staging {
    buf: wgpu::Buffer,
    /// Set by the map callback (Ok = mapped).
    mapped: Arc<Mutex<Option<Result<(), wgpu::BufferAsyncError>>>>,
    /// The output frame index (in the batch) waiting in this buffer.
    frame: Option<usize>,
}

/// The RGBA → Y'CbCr conversion stage (`yuv.wgsl`) for an encoder's [`YuvLayout`].
#[cfg(not(target_arch = "wasm32"))]
struct Convert {
    layout: YuvLayout,
    pipeline: wgpu::ComputePipeline,
    bgl: wgpu::BindGroupLayout,
    /// The converted frame (storage), copied into a staging buffer of the ring.
    out: Option<wgpu::Buffer>,
    size: Option<wgpu::Buffer>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Convert {
    fn new(device: &wgpu::Device, layout: YuvLayout) -> Self {
        let shader =
            device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("yuv"), source: wgpu::ShaderSource::Wgsl(include_str!("yuv.wgsl").into()) });
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry { binding, visibility: wgpu::ShaderStages::COMPUTE, ty, count: None };
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("yuv"),
            entries: &[
                entry(
                    0,
                    wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: false },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                ),
                entry(
                    1,
                    wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: false }, has_dynamic_offset: false, min_binding_size: None },
                ),
                entry(2, wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None }),
            ],
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("yuv"), bind_group_layouts: &[Some(&bgl)], immediate_size: 0 });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("yuv"),
            layout: Some(&pl),
            module: &shader,
            entry_point: Some(match layout {
                YuvLayout::Nv12 => "nv12",
                YuvLayout::P210 => "p210",
            }),
            compilation_options: Default::default(),
            cache: None,
        });
        Self { layout, pipeline, bgl, out: None, size: None }
    }

    /// Workgroups for a `w`×`h` frame (8×8 invocations, each a 4×2 block for NV12, a 2×1 pair for P210).
    fn groups(&self, w: u32, h: u32) -> (u32, u32) {
        match self.layout {
            YuvLayout::Nv12 => ((w / 4).div_ceil(8), (h / 2).div_ceil(8)),
            YuvLayout::P210 => ((w / 2).div_ceil(8), h.div_ceil(8)),
        }
    }
}

/// Whether a `w`×`h` frame can be converted to `layout` on the GPU (whole blocks).
pub(crate) fn yuv_fits(layout: YuvLayout, w: u32, h: u32) -> bool {
    w > 0
        && h > 0
        && match layout {
            YuvLayout::Nv12 => w.is_multiple_of(4) && h.is_multiple_of(2),
            YuvLayout::P210 => w.is_multiple_of(2),
        }
}

/// A CPU-rendered RGBA8 frame in `layout` (the GPU path's fallback for one frame, and the
/// reference of the tests): the encoders' own conversions, packed as the GPU packs them.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn rgba_to_yuv(layout: YuvLayout, rgba: &[u8], w: usize, h: usize) -> Vec<u8> {
    match layout {
        YuvLayout::Nv12 => {
            let (mut y, mut u, mut v) = (Vec::new(), Vec::new(), Vec::new());
            crate::rgba_to_yuv420_8(rgba, w, h, &mut y, &mut u, &mut v);
            y.reserve(u.len() * 2);
            for (a, b) in u.iter().zip(&v) {
                y.extend_from_slice(&[*a, *b]);
            }
            y
        }
        YuvLayout::P210 => {
            let cw = w.div_ceil(2);
            let (mut y, mut cb, mut cr) = (vec![0u16; w * h], vec![0u16; cw * h], vec![0u16; cw * h]);
            crate::rgba_to_yuv422_10(rgba, w, h, &mut y, &mut cb, &mut cr);
            let mut out = Vec::with_capacity(layout.len(w, h));
            out.extend(y.iter().flat_map(|v| (v << 6).to_le_bytes()));
            for (a, b) in cb.iter().zip(&cr) {
                out.extend((a << 6).to_le_bytes());
                out.extend((b << 6).to_le_bytes());
            }
            out
        }
    }
}

/// The GPU side of an export: the compositor and its readback ring.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct GpuRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    comp: GpuCompositor,
    ring: Vec<Staging>,
    /// Padded bytes per row of the staging buffers, and the frame size they hold.
    row: u32,
    size: (u32, u32),
    /// Convert frames for an encoder that takes Y'CbCr ([`crate::VideoEncoder::takes_yuv`]).
    yuv: Option<Convert>,
}

#[cfg(not(target_arch = "wasm32"))]
impl GpuRenderer {
    pub fn new(device: wgpu::Device, queue: wgpu::Queue) -> Option<Self> {
        let comp = GpuCompositor::new(&device, &queue);
        Some(Self { device, queue, comp, ring: Vec::new(), row: 0, size: (0, 0), yuv: None })
    }

    /// Hand the encoder frames converted to `layout` on the GPU instead of RGBA8 (None: RGBA8).
    pub fn set_yuv(&mut self, layout: Option<YuvLayout>) {
        self.yuv = layout.map(|l| Convert::new(&self.device, l));
        self.ring.clear();
    }

    /// The layout frames come back in (None: RGBA8).
    pub fn yuv(&self) -> Option<YuvLayout> {
        self.yuv.as_ref().map(|c| c.layout)
    }

    fn ensure_ring(&mut self, w: u32, h: u32) {
        if self.size == (w, h) && self.ring.len() == RING {
            return;
        }
        self.row = (w * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        self.size = (w, h);
        let bytes = match &mut self.yuv {
            Some(n) => {
                let len = n.layout.len(w as usize, h as usize) as u64;
                n.out = Some(self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("export yuv"),
                    size: len,
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
                    mapped_at_creation: false,
                }));
                let sz = self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("export yuv size"),
                    size: 16,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                let mut b = [0u8; 16];
                b[..4].copy_from_slice(&w.to_le_bytes());
                b[4..8].copy_from_slice(&h.to_le_bytes());
                self.queue.write_buffer(&sz, 0, &b);
                n.size = Some(sz);
                len
            }
            None => self.row as u64 * h as u64,
        };
        self.ring = (0..RING)
            .map(|_| Staging {
                buf: self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("export readback"),
                    size: bytes,
                    usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                    mapped_at_creation: false,
                }),
                mapped: Arc::default(),
                frame: None,
            })
            .collect();
    }

    /// Composite `plan` and start reading it back into ring slot `slot` (frame `k` of the batch).
    fn submit(&mut self, plan: &FramePlan, prep: &PreparedPlan, slot: usize, k: usize) -> bool {
        let (view, (w, h)) = self.comp.composite_prepared(plan, Some(prep));
        if (w, h) != self.size {
            return false;
        }
        let Some(s) = self.ring.get_mut(slot) else { return false };
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("export readback") });
        match &self.yuv {
            Some(c @ Convert { pipeline, bgl, out: Some(out), size: Some(size), .. }) => {
                let bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("yuv"),
                    layout: bgl,
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
                        wgpu::BindGroupEntry { binding: 1, resource: out.as_entire_binding() },
                        wgpu::BindGroupEntry { binding: 2, resource: size.as_entire_binding() },
                    ],
                });
                {
                    let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("yuv"), timestamp_writes: None });
                    pass.set_pipeline(pipeline);
                    pass.set_bind_group(0, &bind, &[]);
                    let (gx, gy) = c.groups(w, h);
                    pass.dispatch_workgroups(gx, gy, 1);
                }
                enc.copy_buffer_to_buffer(out, 0, &s.buf, 0, c.layout.len(w as usize, h as usize) as u64);
            }
            Some(_) => return false,
            None => enc.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo { texture: view.texture(), mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                wgpu::TexelCopyBufferInfo {
                    buffer: &s.buf,
                    layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(self.row), rows_per_image: Some(h) },
                },
                wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            ),
        }
        self.queue.submit([enc.finish()]);
        *s.mapped.lock().unwrap_or_else(PoisonError::into_inner) = None;
        let done = s.mapped.clone();
        s.buf.slice(..).map_async(wgpu::MapMode::Read, move |r| {
            *done.lock().unwrap_or_else(PoisonError::into_inner) = Some(r);
        });
        s.frame = Some(k);
        true
    }

    /// Wait for ring slot `slot` and copy its frame out as tightly packed RGBA8.
    fn collect(&mut self, slot: usize) -> Option<(usize, Vec<u8>)> {
        let (w, h, row) = (self.size.0 as usize, self.size.1 as usize, self.row as usize);
        let packed = self.yuv.is_some();
        let s = self.ring.get_mut(slot)?;
        let k = s.frame.take()?;
        loop {
            if s.mapped.lock().unwrap_or_else(PoisonError::into_inner).is_some() {
                break;
            }
            if self.device.poll(wgpu::PollType::wait_indefinitely()).is_err() {
                return None;
            }
        }
        let ok = matches!(s.mapped.lock().unwrap_or_else(PoisonError::into_inner).take(), Some(Ok(())));
        if !ok {
            return None;
        }
        let out = s.buf.slice(..).get_mapped_range().ok().and_then(|data| {
            if packed {
                return Some(data.to_vec());
            }
            let mut out = Vec::with_capacity(w * h * 4);
            for y in 0..h {
                out.extend_from_slice(data.get(y * row..y * row + w * 4)?);
            }
            Some(out)
        });
        s.buf.unmap();
        Some((k, out?))
    }
}

/// A planned output frame waiting for the GPU.
#[cfg(not(target_arch = "wasm32"))]
type Planned = Option<(FramePlan, PreparedPlan)>;

/// Sets frame `.1`'s flag in `.0` and wakes the compositor loop when dropped (also on a panic).
#[cfg(not(target_arch = "wasm32"))]
struct Arrived<'a>(&'a (Mutex<Vec<bool>>, Condvar), usize);

#[cfg(not(target_arch = "wasm32"))]
impl Drop for Arrived<'_> {
    fn drop(&mut self) {
        let mut a = self.0.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(x) = a.get_mut(self.1) {
            *x = true;
        }
        self.0.1.notify_all();
    }
}

/// Render output frames `f..end` on the GPU: frames are planned (decoded) on the pool in
/// parallel and composited in order as their plans arrive. A frame the GPU could not produce
/// (a lost device, an unexpected size) renders on the CPU.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn render(gpu: &Mutex<GpuRenderer>, pipe: &Pipeline, window: &Window, f: i64, end: i64, sources: &dyn SourceProvider) -> Vec<(Vec<u8>, Vec<f32>)> {
    let n = (end - f).max(0) as usize;
    let mut out: Vec<Option<Vec<u8>>> = vec![None; n];
    let mut yuv = None;
    let slots: Vec<Mutex<Planned>> = (0..n).map(|_| Mutex::new(None)).collect();
    let arrived = (Mutex::new(vec![false; n]), Condvar::new());
    rayon::scope(|scope| {
        // Frames are planned (and held until composited) at most `window` ahead of the one the
        // GPU takes next, so a memory-short machine holds fewer planned frames at once.
        let mut spawned = 0;
        let mut spawn_until = |upto: usize| {
            while spawned < upto.min(n) {
                let (k, slots, arrived) = (spawned, &slots, &arrived);
                scope.spawn(move |_| {
                    // Marks the frame arrived even when planning it panics, so the loop below moves
                    // on and the scope re-raises the panic instead of waiting for the frame forever.
                    let _arrived = Arrived(arrived, k);
                    let fi = f + k as i64;
                    let plan = crate::ahead::frame_scope(fi, || pipe.plan(fi, sources));
                    let prep = assembly_gpu::prepare(&plan);
                    if let Some(s) = slots.get(k) {
                        *s.lock().unwrap_or_else(PoisonError::into_inner) = Some((plan, prep));
                    }
                });
                spawned += 1;
            }
        };
        spawn_until(window.get().max(1));
        let mut g = gpu.lock().unwrap_or_else(PoisonError::into_inner);
        g.ensure_ring(pipe.w, pipe.h);
        yuv = g.yuv();
        for k in 0..n {
            spawn_until(k + window.get().max(1));
            // help the pool plan frames while this one is not there yet
            loop {
                if arrived.0.lock().unwrap_or_else(PoisonError::into_inner).get(k).copied().unwrap_or(true) {
                    break;
                }
                if !matches!(rayon::yield_now(), Some(rayon::Yield::Executed)) {
                    let a = arrived.0.lock().unwrap_or_else(PoisonError::into_inner);
                    if !a.get(k).copied().unwrap_or(true) {
                        let _ = arrived.1.wait_timeout(a, std::time::Duration::from_millis(2));
                    }
                }
            }
            let Some((plan, prep)) = slots.get(k).and_then(|s| s.lock().unwrap_or_else(PoisonError::into_inner).take()) else { continue };
            window.update();
            let slot = k % RING;
            if let Some((j, px)) = g.collect(slot)
                && let Some(o) = out.get_mut(j)
            {
                *o = Some(px);
            }
            g.submit(&plan, &prep, slot, k);
        }
        for slot in 0..RING {
            if let Some((j, px)) = g.collect(slot)
                && let Some(o) = out.get_mut(j)
            {
                *o = Some(px);
            }
        }
    });
    out.into_iter()
        .enumerate()
        .map(|(k, px)| match px {
            Some(px) => (px, Vec::new()),
            None => {
                let fi = f + k as i64;
                let (rgba, hdr) = crate::ahead::frame_scope(fi, || pipe.frame(fi, sources));
                match yuv {
                    Some(l) => (rgba_to_yuv(l, &rgba, pipe.w as usize, pipe.h as usize), hdr),
                    None => (rgba, hdr),
                }
            }
        })
        .collect()
}

/// No GPU export on the web: it renders on one thread, and wgpu objects are not shared between
/// threads there.
#[cfg(target_arch = "wasm32")]
pub(crate) enum GpuRenderer {}

#[cfg(target_arch = "wasm32")]
impl GpuRenderer {
    pub fn new(_device: wgpu::Device, _queue: wgpu::Queue) -> Option<Self> {
        None
    }
    pub fn set_yuv(&mut self, _layout: Option<YuvLayout>) {
        match *self {}
    }
    pub fn yuv(&self) -> Option<YuvLayout> {
        match *self {}
    }
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn render(
    gpu: &Mutex<GpuRenderer>,
    _pipe: &Pipeline,
    _window: &Window,
    _f: i64,
    _end: i64,
    _sources: &dyn SourceProvider,
) -> Vec<(Vec<u8>, Vec<f32>)> {
    let g = gpu.lock().unwrap_or_else(PoisonError::into_inner);
    match *g {}
}
