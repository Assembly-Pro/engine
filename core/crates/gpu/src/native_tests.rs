//! Zero-copy layers (kind 3, biplanar): a native picture the importer hands over as luma + RG
//! chroma textures must composite like the same picture uploaded as planes (the copied path), and
//! like the CPU reference; a native picture no importer takes is uploaded from its read-back.
//! A test importer stands in for the platform's (VideoToolbox / Metal, tested in
//! `assembly-platform`): it builds the biplanar textures from CPU planes, NV12 / P010 style.

use std::any::Any;
use std::sync::Mutex;

use super::*;
use assembly_frame::{NativePixels, NativeSurface};
use assembly_geom::{Affine, Vec2};
use assembly_render::plan::execute_cpu;

/// One device for these tests (the registered test importer writes with its queue).
pub(super) fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
    static DEVICE: std::sync::OnceLock<Option<(wgpu::Device, wgpu::Queue)>> = std::sync::OnceLock::new();
    DEVICE
        .get_or_init(|| {
            let instance = wgpu::Instance::default();
            let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).ok()?;
            let required_features = wanted_features(adapter.features());
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor { required_features, ..Default::default() })).ok()
        })
        .clone()
}

/// A CPU picture posing as a native surface.
#[derive(Debug)]
struct TestSurface {
    planes: PixelData,
    /// Taken by the test importer (false: left to the read-back).
    importable: bool,
}

impl NativeSurface for TestSurface {
    fn read_back(&self) -> Result<PixelData, String> {
        Ok(self.planes.clone())
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Builds NV12 / P010-style textures from a [`TestSurface`]'s planes.
struct TestImporter {
    queue: wgpu::Queue,
}

fn texture(device: &wgpu::Device, queue: &wgpu::Queue, w: u32, h: u32, format: wgpu::TextureFormat, bytes: &[u8], bpp: u32) -> wgpu::Texture {
    let t = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("test-native-plane"),
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo { texture: &t, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
        bytes,
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * bpp), rows_per_image: Some(h) },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
    t
}

impl SurfaceImporter for TestImporter {
    fn import(&self, device: &wgpu::Device, pixels: &NativePixels, w: u32, h: u32) -> Option<ImportedPlanes> {
        let s = pixels.surface().as_any().downcast_ref::<TestSurface>().filter(|s| s.importable)?;
        let (sx, sy) = pixels.chroma().shifts();
        let (cw, ch) = (w.div_ceil(1 << sx), h.div_ceil(1 << sy));
        let q = &self.queue;
        match &s.planes {
            PixelData::Yuv8 { planes, .. } => {
                let uv: Vec<u8> = planes[1].iter().zip(planes[2].iter()).flat_map(|(u, v)| [*u, *v]).collect();
                Some(ImportedPlanes {
                    luma: texture(device, q, w, h, wgpu::TextureFormat::R8Unorm, &planes[0], 1),
                    chroma: texture(device, q, cw, ch, wgpu::TextureFormat::Rg8Unorm, &uv, 2),
                })
            }
            PixelData::Yuv16 { planes, bits, .. } => {
                if !device.features().contains(wgpu::Features::TEXTURE_FORMAT_16BIT_NORM) {
                    return None;
                }
                // codes in the high bits, as P010 stores them
                let hi = |c: u16| (c << (16 - bits)).to_le_bytes();
                let y: Vec<u8> = planes[0].iter().flat_map(|c| hi(*c)).collect();
                let uv: Vec<u8> = planes[1].iter().zip(planes[2].iter()).flat_map(|(u, v)| [hi(*u), hi(*v)]).flatten().collect();
                Some(ImportedPlanes {
                    luma: texture(device, q, w, h, wgpu::TextureFormat::R16Unorm, &y, 2),
                    chroma: texture(device, q, cw, ch, wgpu::TextureFormat::Rg16Unorm, &uv, 4),
                })
            }
            _ => None,
        }
    }
}

/// The test importer is registered once per test process.
pub(super) fn register(queue: &wgpu::Queue) {
    static DONE: Mutex<bool> = Mutex::new(false);
    let mut done = DONE.lock().unwrap();
    if !*done {
        register_surface_importer(Arc::new(TestImporter { queue: queue.clone() }));
        *done = true;
    }
}

/// A gradient test picture: 8-bit or `bits`-bit, 4:2:0 or 4:2:2, limited or full range.
fn planar(w: u32, h: u32, bits: u32, chroma: Chroma, full: bool) -> VideoFrame {
    let (sx, sy) = chroma.shifts();
    let (cw, ch) = (w.div_ceil(1 << sx), h.div_ceil(1 << sy));
    let max = (1u32 << bits) - 1;
    let (lo, span) = if full { (0, max) } else { (16 << (bits - 8), 219 << (bits - 8)) };
    let y: Vec<u32> = (0..w * h).map(|i| lo + ((i % w) * span / w + (i / w) * span / h) / 2).collect();
    let u: Vec<u32> = (0..cw * ch).map(|i| (max / 4 + (i / cw) * (max / 2) / ch).min(max)).collect();
    let v: Vec<u32> = (0..cw * ch).map(|i| (max * 3 / 4).saturating_sub((i % cw) * (max / 2) / cw)).collect();
    let data = if bits > 8 {
        let c = |v: Vec<u32>| Arc::new(v.into_iter().map(|x| x as u16).collect::<Vec<u16>>());
        PixelData::Yuv16 { planes: [c(y), c(u), c(v)], chroma, bits, alpha: None }
    } else {
        let c = |v: Vec<u32>| Arc::new(v.into_iter().map(|x| x as u8).collect::<Vec<u8>>());
        PixelData::Yuv8 { planes: [c(y), c(u), c(v)], chroma, alpha: None }
    };
    let mut color = assembly_color::ColorInfo::REC709;
    if full {
        color.range = assembly_color::Range::Full;
    }
    VideoFrame { width: w, height: h, data, color, par: (1, 1), pts: Default::default() }
}

pub(super) fn native(f: &VideoFrame, bits: u32, chroma: Chroma, importable: bool) -> VideoFrame {
    let surface = Arc::new(TestSurface { planes: f.data.clone(), importable });
    VideoFrame { data: PixelData::Native(NativePixels::new(surface, f.width, f.height, chroma, bits)), ..f.clone() }
}

/// A layer drawn scaled down and turned (supersampling and bilinear taps) plus one drawn 1:1.
fn plan(frame: VideoFrame) -> FramePlan {
    let frame = Arc::new(frame);
    FramePlan::Layers {
        width: 320,
        height: 180,
        layers: vec![
            PlanLayer::new(frame.clone(), Affine::scale(0.5, 0.5), 1.0, Blend::Normal),
            PlanLayer::new(frame, Affine::motion(Vec2::new(200.0, 100.0), Vec2::new(0.3, 0.3), 12.0, Vec2::new(160.0, 90.0)), 0.8, Blend::Normal),
        ],
    }
}

pub(super) fn diff(a: &[u8], b: &[u8]) -> (u32, f64, u32) {
    let mut d: Vec<u32> = a.chunks(4).zip(b.chunks(4)).map(|(a, b)| (0..3).map(|k| (a[k] as i32 - b[k] as i32).unsigned_abs()).max().unwrap_or(0)).collect();
    d.sort_unstable();
    let p99 = d[d.len() * 99 / 100];
    let mean = d.iter().sum::<u32>() as f64 / d.len() as f64;
    (p99, mean, *d.last().unwrap())
}

#[test]
fn imported_biplanar_frames_composite_like_the_copied_planes() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    register(&q);
    let ten = dev.features().contains(wgpu::Features::TEXTURE_FORMAT_16BIT_NORM);
    let mut c = GpuCompositor::new(&dev, &q);
    for (bits, chroma, full) in
        [(8, Chroma::C420, false), (8, Chroma::C422, true), (10, Chroma::C420, false), (10, Chroma::C422, false), (10, Chroma::C420, true)]
    {
        let name = format!("{bits}-bit {} {}", chroma.label(), if full { "full" } else { "limited" });
        let cpu_frame = planar(640, 360, bits, chroma, full);
        let copied = plan(cpu_frame.clone());
        c.composite(&copied);
        let (_, _, want) = c.read_output().expect("readback");
        let imported_before = c.planes_imported;
        let zero_copy = plan(native(&cpu_frame, bits, chroma, true));
        c.composite(&zero_copy);
        let (_, _, got) = c.read_output().expect("readback");
        if bits == 8 || ten {
            assert_eq!(c.planes_imported, imported_before + 2, "{name}: imported, not read back");
        }
        // same codes, same maths: at most a rounding step apart
        let (p99, mean, max) = diff(&want, &got);
        assert!(max <= 1 && mean < 0.05, "{name}: copied vs imported p99 {p99} mean {mean} max {max}");
        // and the CPU reference, within the compositor's usual tolerance (the range offsets are
        // 2^(bits - 8)-scaled for planar and biplanar alike since the gpucolor fix)
        let cpu = execute_cpu(&zero_copy).over_black_rgba8();
        let (p99, mean, _) = diff(&cpu, &got);
        assert!(p99 <= 6 && mean < 1.5, "{name}: CPU vs imported p99 {p99} mean {mean}");
    }
}

#[test]
fn native_frames_no_importer_takes_upload_their_read_back() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    register(&q);
    let mut c = GpuCompositor::new(&dev, &q);
    for bits in [8, 10] {
        let cpu_frame = planar(320, 180, bits, Chroma::C420, false);
        c.composite(&plan(cpu_frame.clone()));
        let (_, _, want) = c.read_output().expect("readback");
        let n = native(&cpu_frame, bits, Chroma::C420, false);
        let before = c.planes_imported;
        c.composite(&plan(n.clone()));
        let (_, _, got) = c.read_output().expect("readback");
        assert_eq!(c.planes_imported, before, "{bits}-bit: not imported");
        assert_eq!(want, got, "{bits}-bit: the read-back draws exactly like the planes");
        let PixelData::Native(px) = &n.data else { unreachable!() };
        assert!(px.is_read_back());
    }
}

#[test]
fn plane_textures_are_reused_after_eviction() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut c = GpuCompositor::new(&dev, &q);
    // play 60 distinct frames: after the 24-entry upload cache fills, every new frame's three
    // planes come from the pool
    for _ in 0..60 {
        let f = planar(160, 90, 8, Chroma::C420, false);
        let plan = FramePlan::Layers { width: 160, height: 90, layers: vec![PlanLayer::new(Arc::new(f), Affine::IDENTITY, 1.0, Blend::Normal)] };
        c.composite(&plan);
    }
    assert!(c.textures_created <= 3 * 26, "created {}", c.textures_created);
    assert!(c.textures_reused >= 3 * 30, "reused {}", c.textures_reused);
    // and reuse never shows a stale picture: the last frame drawn matches a fresh compositor's
    let f = planar(160, 90, 10, Chroma::C420, true);
    let plan = FramePlan::Layers { width: 160, height: 90, layers: vec![PlanLayer::new(Arc::new(f), Affine::IDENTITY, 1.0, Blend::Normal)] };
    c.composite(&plan);
    let (_, _, a) = c.read_output().expect("readback");
    let mut fresh = GpuCompositor::new(&dev, &q);
    fresh.composite(&plan);
    let (_, _, b) = fresh.read_output().expect("readback");
    assert_eq!(a, b);
}

#[test]
fn reused_textures_never_show_the_previous_picture() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let mut c = GpuCompositor::new(&dev, &q);
    // two sets of 20 distinct tiles, alternating: each frame's uploads evict (and reuse the
    // textures of) the other set's
    let set = |base: u32| -> FramePlan {
        let layers = (0..20u32)
            .map(|i| {
                let mut f = planar(16, 16, 8, Chroma::C420, false);
                if let PixelData::Yuv8 { planes, .. } = &mut f.data {
                    planes[0] = Arc::new(vec![(20 + base + i * 4) as u8; 256]);
                }
                PlanLayer::new(Arc::new(f), Affine::translate((i % 10) as f64 * 16.0, (i / 10) as f64 * 16.0), 1.0, Blend::Normal)
            })
            .collect();
        FramePlan::Layers { width: 160, height: 32, layers }
    };
    for k in 0..6u32 {
        let plan = set(if k % 2 == 0 { 0 } else { 100 });
        c.composite(&plan);
        let (_, _, got) = c.read_output().expect("readback");
        let mut fresh = GpuCompositor::new(&dev, &q);
        fresh.composite(&plan);
        let (_, _, want) = fresh.read_output().expect("readback");
        assert_eq!(got, want, "frame {k}");
    }
    assert!(c.textures_reused > 0);
}

/// gpucolor × zerocopy (integration): a colour-managed (HLG, P3) zero-copy picture goes through the
/// colour input stage straight from its imported biplanar textures (no read-back) and composites
/// like the same picture uploaded as planes, and like the CPU reference.
#[test]
fn colour_managed_native_frames_composite_like_the_copied_planes() {
    use assembly_color::{ColorPipeline, ColorSpace, Primaries};
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    register(&q);
    if !dev.features().contains(wgpu::Features::TEXTURE_FORMAT_16BIT_NORM) {
        eprintln!("no 16-bit normalised textures; skipping");
        return;
    }
    let mut c = GpuCompositor::new(&dev, &q);
    let pipe = ColorPipeline::REC709;
    for (cs, bits, chroma) in [(ColorSpace::Rec2100Hlg, 10, Chroma::C420), (ColorSpace::P3D65, 10, Chroma::C422), (ColorSpace::P3D65, 8, Chroma::C420)] {
        let mut f = planar(640, 360, bits, chroma, false);
        if cs == ColorSpace::Rec2100Hlg {
            (f.color.transfer, f.color.primaries, f.color.matrix) = (assembly_color::Transfer::Hlg, Primaries::Bt2020, assembly_color::Matrix::Bt2020Ncl);
        }
        let lc = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (cs, f.color.range, pipe).hash(&mut h);
            Arc::new(assembly_render::plan::LayerColor {
                transform: assembly_render::colorman::input_transform(cs, f.color.range, &pipe, None),
                key: h.finish(),
            })
        };
        let managed = |frame: VideoFrame| {
            let FramePlan::Layers { width, height, layers } = plan(frame) else { unreachable!() };
            FramePlan::Layers { width, height, layers: layers.into_iter().map(|l| PlanLayer { color: Some(lc.clone()), ..l }).collect() }
        };
        let name = format!("{cs:?} {bits}-bit {}", chroma.label());
        c.composite(&managed(f.clone()));
        let (_, _, want) = c.read_output().expect("readback");
        let nf = native(&f, bits, chroma, true);
        let before = c.planes_imported;
        let zero_copy = managed(nf.clone());
        c.composite(&zero_copy);
        let (_, _, got) = c.read_output().expect("readback");
        assert!(c.planes_imported > before, "{name}: imported");
        let PixelData::Native(n) = &nf.data else { unreachable!() };
        assert!(!n.is_read_back(), "{name}: the colour stage read the surface back");
        let (p99, mean, max) = diff(&want, &got);
        assert!(max <= 1 && mean < 0.05, "{name}: copied vs imported p99 {p99} mean {mean} max {max}");
        let cpu = execute_cpu(&zero_copy).over_black_rgba8();
        let (p99, mean, _) = diff(&cpu, &got);
        assert!(p99 <= 6 && mean < 1.5, "{name}: CPU vs imported p99 {p99} mean {mean}");
    }
}

/// Portrait phone video (a container rotation): a turned zero-copy picture is sampled where the
/// decoder left it, the turn folded into its placement, never read back for a CPU rotation. It
/// composites like the CPU-turned planes (the old path), and like the CPU reference, for 90°,
/// 180° and 270°, plain and through the colour input stage.
#[test]
fn turned_native_frames_composite_like_the_cpu_turned_planes_without_a_read_back() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    register(&q);
    let ten = dev.features().contains(wgpu::Features::TEXTURE_FORMAT_16BIT_NORM);
    let mut c = GpuCompositor::new(&dev, &q);
    let hlg = {
        let pipe = assembly_color::ColorPipeline::REC709;
        let cs = assembly_color::ColorSpace::Rec2100Hlg;
        Arc::new(assembly_render::plan::LayerColor {
            transform: assembly_render::colorman::input_transform(cs, assembly_color::Range::Limited, &pipe, None),
            key: 7,
        })
    };
    for (bits, chroma, managed) in
        [(8, Chroma::C420, false), (10, Chroma::C420, false), (8, Chroma::C422, false), (10, Chroma::C422, false), (10, Chroma::C420, true)]
    {
        if bits > 8 && !ten {
            continue;
        }
        let mut f = planar(640, 360, bits, chroma, false);
        if managed {
            (f.color.transfer, f.color.primaries, f.color.matrix) =
                (assembly_color::Transfer::Hlg, assembly_color::Primaries::Bt2020, assembly_color::Matrix::Bt2020Ncl);
        }
        let with_color = |p: FramePlan| {
            let FramePlan::Layers { width, height, layers } = p else { unreachable!() };
            let color = managed.then(|| hlg.clone());
            FramePlan::Layers { width, height, layers: layers.into_iter().map(|l| PlanLayer { color: color.clone(), ..l }).collect() }
        };
        for turns in 1..4u8 {
            let name = format!("{bits}-bit {} {}° {}", chroma.label(), 90 * turns as u32, if managed { "HLG" } else { "plain" });
            c.composite(&with_color(plan(f.rotated(turns))));
            let (_, _, want) = c.read_output().expect("readback");
            let nf = native(&f, bits, chroma, true).rotated(turns);
            assert_eq!((nf.width, nf.height), (f.rotated(turns).width, f.rotated(turns).height), "{name}: shown size");
            let before = c.planes_imported;
            let zero_copy = with_color(plan(nf.clone()));
            c.composite(&zero_copy);
            let (_, _, got) = c.read_output().expect("readback");
            let PixelData::Native(n) = &nf.data else { panic!("{name}: turning kept the surface") };
            assert!(!n.is_read_back(), "{name}: read back to turn on the CPU");
            assert_eq!(c.planes_imported, before + 2, "{name}: imported");
            let (p99, mean, max) = diff(&want, &got);
            // 4:2:2 turned a quarter: the CPU widens chroma to 4:4:4 first, the GPU interpolates
            // the half-width chroma it was decoded with
            if chroma == Chroma::C422 && turns % 2 == 1 {
                assert!(p99 <= 3 && mean < 0.5, "{name}: CPU-turned vs imported p99 {p99} mean {mean} max {max}");
            } else {
                assert!(max <= 1 && mean < 0.05, "{name}: CPU-turned vs imported p99 {p99} mean {mean} max {max}");
            }
            let cpu = execute_cpu(&zero_copy).over_black_rgba8();
            let (p99, mean, _) = diff(&cpu, &got);
            assert!(p99 <= 6 && mean < 1.5, "{name}: CPU vs imported p99 {p99} mean {mean}");
        }
    }
}
