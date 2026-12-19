//! Zero-copy layers: GPU-resident decoded pictures ([`PixelData::Native`]) sampled where the OS
//! decoder left them.
//!
//! This crate has no OS code (and no `unsafe`): the platform layer registers a
//! [`SurfaceImporter`] (`assembly-platform`: VideoToolbox `CVPixelBuffer` → IOSurface-backed Metal
//! textures → wgpu), and the compositor asks it for a frame's two biplanar textures: luma (`R`)
//! and interleaved chroma (`RG`, Cb then Cr), as NV12 / P010 / NV16 / P210 store them: 8-bit
//! codes in 8-bit texels, deeper codes in the high bits of 16-bit texels (P010-style). The shader
//! samples those directly (layer kind 3). A surface no importer takes (another GPU backend, a
//! cropped buffer, a device without 16-bit normalised textures) is uploaded from its CPU read-back
//! like any decoded frame, so the picture is the same either way.
//!
//! [`PixelData::Native`]: assembly_frame::PixelData::Native

use std::sync::{Arc, PoisonError, RwLock};

use assembly_frame::NativePixels;

/// A native picture's planes as textures sharing its memory.
pub struct ImportedPlanes {
    /// `width`×`height`, `R8Unorm` or `R16Unorm`.
    pub luma: wgpu::Texture,
    /// The chroma plane at its own resolution, `Rg8Unorm` or `Rg16Unorm` (Cb in R, Cr in G).
    pub chroma: wgpu::Texture,
}

/// Turns native surfaces into wgpu textures without copying (implemented by the platform layer).
pub trait SurfaceImporter: Send + Sync {
    /// The planes of `pixels` (a `width`×`height` picture) on `device`, or `None` when this
    /// importer does not take it (the compositor then uploads the CPU read-back).
    fn import(&self, device: &wgpu::Device, pixels: &NativePixels, width: u32, height: u32) -> Option<ImportedPlanes>;
}

static IMPORTERS: RwLock<Vec<Arc<dyn SurfaceImporter>>> = RwLock::new(Vec::new());

/// Make native surfaces importable by every [`GpuCompositor`](crate::GpuCompositor) (call once).
pub fn register_surface_importer(importer: Arc<dyn SurfaceImporter>) {
    IMPORTERS.write().unwrap_or_else(PoisonError::into_inner).push(importer);
}

/// Device features the zero-copy path uses when the adapter has them (16-bit normalised textures
/// for 10-bit pictures); request them when creating the device. Without them 10-bit native
/// pictures are uploaded from their read-back instead.
pub fn wanted_features(adapter: wgpu::Features) -> wgpu::Features {
    adapter & wgpu::Features::TEXTURE_FORMAT_16BIT_NORM
}

/// The first importer's planes for `pixels`, checked against the picture's size and formats.
pub(crate) fn import(device: &wgpu::Device, pixels: &NativePixels, width: u32, height: u32) -> Option<ImportedPlanes> {
    let importers = IMPORTERS.read().unwrap_or_else(PoisonError::into_inner).clone();
    let (sx, sy) = pixels.chroma().shifts();
    let chroma_size = (width.div_ceil(1 << sx), height.div_ceil(1 << sy));
    let formats = if pixels.bits() > 8 {
        (wgpu::TextureFormat::R16Unorm, wgpu::TextureFormat::Rg16Unorm)
    } else {
        (wgpu::TextureFormat::R8Unorm, wgpu::TextureFormat::Rg8Unorm)
    };
    importers.iter().find_map(|i| i.import(device, pixels, width, height)).filter(|p| {
        let size = |t: &wgpu::Texture| (t.width(), t.height());
        let ok = size(&p.luma) == (width, height)
            && size(&p.chroma) == chroma_size
            && (p.luma.format(), p.chroma.format()) == formats
            && p.luma.usage().contains(wgpu::TextureUsages::TEXTURE_BINDING)
            && p.chroma.usage().contains(wgpu::TextureUsages::TEXTURE_BINDING);
        if !ok {
            log::warn!("surface importer returned unexpected textures; uploading the read-back instead");
        }
        ok
    })
}
