//! Zero-copy VideoToolbox pictures (macOS): decoded `CVPixelBuffer`s kept as they are
//! ([`PixelData::Native`]) and handed to the GPU compositor as Metal textures over the buffer's
//! IOSurface, so a hardware-decoded frame reaches the screen with no CPU copy.
//!
//! - [`set_enabled`] switches the VideoToolbox decoders from copying every picture out (planar
//!   CPU frames, the default) to retaining it ([`VtSurface`]). The app turns it on once its GPU
//!   compositor runs on a Metal device ([`enable_for_device`]); headless use (export, CLI, tests)
//!   keeps the copy-out unless it asks.
//! - [`VtSurface::read_back`] is the same copy-out, run lazily the first time a CPU consumer (CPU
//!   renderer, export, thumbnails, scopes) needs the planes, so they see the very same bytes.
//! - [`MetalImporter`] wraps the IOSurface's luma and chroma planes as `R8`/`RG8` (8-bit) or
//!   `R16`/`RG16` unorm (10-bit) Metal textures and gives them to wgpu
//!   (`create_texture_from_hal`). The textures keep the surface alive until wgpu destroys them.
//!
//! The only `unsafe` here is FFI (CoreVideo, Metal, wgpu-hal interop), each block with a
//! `// SAFETY:` comment (docs/adr/0001-platform-ffi.md).

use std::any::Any;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use assembly_frame::{NativePixels, NativeSurface, PixelData};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_core_foundation::{CFRetained, Type};
use objc2_core_video::{CVImageBuffer, CVPixelBufferGetIOSurface};
use objc2_metal::{MTLDevice, MTLPixelFormat, MTLTextureDescriptor, MTLTextureType, MTLTextureUsage};

use crate::videotoolbox::{Layout, buffer_offset, copy_out};

static ENABLED: AtomicBool = AtomicBool::new(false);

/// Whether VideoToolbox decoders keep their pictures on the GPU ([`PixelData::Native`]) instead of
/// copying them out. Decoders read it for every picture.
pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// Register the Metal importer and keep VideoToolbox pictures on the GPU when `device` is a Metal
/// device with 16-bit normalised textures (10-bit pictures; request
/// `assembly_gpu::wanted_features` when creating it), as the app's GPU compositor device is.
/// Returns whether zero-copy is on. Otherwise decoders keep copying pictures out.
pub fn enable_for_device(device: &wgpu::Device) -> bool {
    static REGISTERED: AtomicBool = AtomicBool::new(false);
    // SAFETY: only queries whether the device is a Metal device; the guard is dropped at once.
    let metal = unsafe { device.as_hal::<wgpu::hal::api::Metal>() }.is_some();
    if !metal || !device.features().contains(wgpu::Features::TEXTURE_FORMAT_16BIT_NORM) {
        return false;
    }
    if !REGISTERED.swap(true, Ordering::AcqRel) {
        assembly_gpu::register_surface_importer(Arc::new(MetalImporter));
    }
    set_enabled(true);
    true
}

/// A retained decoded picture.
pub struct VtSurface {
    buffer: CFRetained<CVImageBuffer>,
    layout: Layout,
    /// Top-left of the picture in the buffer (non-zero when the buffer has the coded size).
    offset: (u32, u32),
}

// SAFETY: CoreVideo pixel buffers are reference counted thread-safely, and the only operations used
// on them here (read-only lock / unlock of the base address, IOSurface lookup) may run on any
// thread, concurrently; the buffer is never written after VideoToolbox emitted it.
unsafe impl Send for VtSurface {}
// SAFETY: as above.
unsafe impl Sync for VtSurface {}

impl std::fmt::Debug for VtSurface {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VtSurface").field("crop", &self.layout.crop).field("offset", &self.offset).field("bits", &self.layout.bits).finish()
    }
}

impl NativeSurface for VtSurface {
    fn read_back(&self) -> Result<PixelData, String> {
        copy_out(&self.buffer, &self.layout).map(|f| f.data)
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Retain a decoded buffer as a native picture (the checks `copy_out` makes, without the copy).
pub(crate) fn wrap(pb: &CVImageBuffer, layout: &Layout) -> Result<PixelData, String> {
    let offset = buffer_offset(pb, layout)?;
    let (_, _, w, h) = layout.crop;
    let surface = VtSurface { buffer: pb.retain(), layout: layout.clone(), offset };
    Ok(PixelData::Native(NativePixels::new(Arc::new(surface), w, h, layout.chroma, layout.bits)))
}

/// Imports [`VtSurface`]s on Metal devices.
pub struct MetalImporter;

impl assembly_gpu::SurfaceImporter for MetalImporter {
    fn import(&self, device: &wgpu::Device, pixels: &NativePixels, width: u32, height: u32) -> Option<assembly_gpu::ImportedPlanes> {
        let s = pixels.surface().as_any().downcast_ref::<VtSurface>()?;
        let (_, _, w, h) = s.layout.crop;
        // a picture inside a coded-size buffer would need an offset in the shader: read back
        if s.offset != (0, 0) || (w, h) != (width, height) {
            return None;
        }
        let ten = s.layout.bits > 8;
        if ten && !device.features().contains(wgpu::Features::TEXTURE_FORMAT_16BIT_NORM) {
            return None;
        }
        let surface = CVPixelBufferGetIOSurface(Some(&s.buffer))?;
        let mtl: Retained<ProtocolObject<dyn MTLDevice>> = {
            // SAFETY: the guard only borrows wgpu's Metal device to clone a reference to it.
            let hal = unsafe { device.as_hal::<wgpu::hal::api::Metal>() }?;
            hal.raw_device().clone()
        };
        let (sx, sy) = s.layout.chroma.shifts();
        let planes = [
            (
                0usize,
                (w, h),
                if ten { (MTLPixelFormat::R16Unorm, wgpu::TextureFormat::R16Unorm) } else { (MTLPixelFormat::R8Unorm, wgpu::TextureFormat::R8Unorm) },
            ),
            (
                1,
                (w.div_ceil(1 << sx), h.div_ceil(1 << sy)),
                if ten { (MTLPixelFormat::RG16Unorm, wgpu::TextureFormat::Rg16Unorm) } else { (MTLPixelFormat::RG8Unorm, wgpu::TextureFormat::Rg8Unorm) },
            ),
        ];
        let mut out = Vec::with_capacity(2);
        for (plane, (pw, ph), (mfmt, wfmt)) in planes {
            // SAFETY: a plain descriptor for a 2D texture of a valid pixel format and non-zero size.
            let desc = unsafe { MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(mfmt, pw as usize, ph as usize, false) };
            desc.setUsage(MTLTextureUsage::ShaderRead);
            // (the descriptor's format and size fit the plane: a biplanar 4:2:0 / 4:2:2 surface of
            // the format VideoToolbox was asked for, checked against the layout when wrapped;
            // Metal returns nil for a mismatch)
            let tex = mtl.newTextureWithDescriptor_iosurface_plane(&desc, &surface, plane)?;
            let keep = pixels.surface().clone();
            let extent = wgpu::hal::CopyExtent { width: pw, height: ph, depth: 1 };
            // SAFETY: `tex` is a valid 2D, single-level, single-layer Metal texture of the format
            // and size passed; the drop callback keeps the pixel buffer (its memory) alive until
            // wgpu destroys the texture, after the GPU is done with it.
            let hal_tex =
                unsafe { wgpu::hal::metal::Device::texture_from_raw(tex, wfmt, MTLTextureType::Type2D, 1, 1, extent, Some(Box::new(move || drop(keep)))) };
            let wdesc = wgpu::TextureDescriptor {
                label: Some("assembly-native-plane"),
                size: wgpu::Extent3d { width: pw, height: ph, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wfmt,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            };
            // SAFETY: the hal texture was created on this device's Metal device (above) and matches
            // the descriptor; it is only ever sampled (initial state: shader resource).
            out.push(unsafe { device.create_texture_from_hal::<wgpu::hal::api::Metal>(hal_tex, &wdesc, wgpu::TextureUses::RESOURCE) });
        }
        let chroma = out.pop()?;
        let luma = out.pop()?;
        Some(assembly_gpu::ImportedPlanes { luma, chroma })
    }
}
