//! Zero-copy VideoToolbox pictures (macOS): with GPU surfaces on, the hardware decoders return
//! [`PixelData::Native`] frames whose CPU read-back is bit-exact with the software decoders (the
//! same pictures the copy-out gave), and the GPU compositor, importing the IOSurface planes as
//! Metal textures, composites them like the copied planes. Its own test binary: GPU surfaces are a
//! process-wide switch. Skips without ffmpeg, a hardware decoder or a Metal device.
#![cfg(target_os = "macos")]

mod common;

use std::sync::Arc;

use assembly_codecs::VideoDecoder;
use assembly_frame::PixelData;
use assembly_geom::Affine;
use assembly_gpu::GpuCompositor;
use assembly_render::Blend;
use assembly_render::plan::{FramePlan, PlanLayer};
use common::*;

fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).ok()?;
    let required_features = assembly_gpu::wanted_features(adapter.features());
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor { required_features, ..Default::default() })).ok()
}

fn hardware(s: &Stream) -> Option<Box<dyn VideoDecoder>> {
    match assembly_platform::videotoolbox_factory(&s.entry) {
        Some(Ok(d)) => Some(d),
        Some(Err(e)) => panic!("factory error: {e}"),
        None => {
            eprintln!("SKIPPED: no VideoToolbox hardware decoder for {}", s.entry.codec.name());
            None
        }
    }
}

fn composite(c: &mut GpuCompositor, frame: Arc<assembly_frame::VideoFrame>) -> Vec<u8> {
    let (w, h) = (frame.width as usize, frame.height as usize);
    // 1:1 and scaled down (bilinear taps + supersampling)
    let plan = FramePlan::Layers {
        width: w,
        height: h,
        layers: vec![PlanLayer::new(frame.clone(), Affine::IDENTITY, 1.0, Blend::Normal), PlanLayer::new(frame, Affine::scale(0.37, 0.37), 0.8, Blend::Normal)],
    };
    c.composite(&plan);
    c.read_output().expect("readback").2
}

#[test]
fn gpu_surfaces_read_back_bit_exact_and_composite_like_the_copy() {
    let ff = assembly_testkit::require_ffmpeg!();
    let Some((dev, q)) = device() else {
        eprintln!("SKIPPED: no GPU adapter");
        return;
    };
    if !assembly_platform::vt_surface::enable_for_device(&dev) {
        eprintln!("SKIPPED: not a Metal device");
        return;
    }
    let ten_bit_import = dev.features().contains(wgpu::Features::TEXTURE_FORMAT_16BIT_NORM);
    let mut c = GpuCompositor::new(&dev, &q);
    for (name, _) in FIXTURES {
        let Some(path) = named(&ff, name) else { continue };
        let s = read_stream(&path);
        let Some(mut hw) = hardware(&s) else { continue };
        let mut sw = assembly_codecs::software_video_decoder(&s.entry).unwrap();
        let a = decode_all(hw.as_mut(), &s.samples);
        let b = decode_all(sw.as_mut(), &s.samples);
        assert!(a.len() >= 60, "{name}: {} pictures", a.len());
        let native = a.iter().filter(|f| matches!(f.frame.data, PixelData::Native(_))).count();
        assert_eq!(native, a.len(), "{name}: every hardware picture stays on the GPU");

        // the GPU samples the surfaces like the copied planes
        for f in a.iter().step_by(23).take(4) {
            let PixelData::Native(px) = &f.frame.data else { unreachable!() };
            let ten = px.bits() > 8;
            let before = c.planes_imported;
            let got = composite(&mut c, Arc::new(f.frame.clone()));
            if !ten || ten_bit_import {
                assert_eq!(c.planes_imported, before + 2, "{name} pts {}: imported, not read back", f.pts);
            }
            let want = composite(&mut c, Arc::new(f.frame.to_cpu()));
            let diffs: Vec<u32> = want.chunks(4).zip(got.chunks(4)).map(|(x, y)| (0..3).map(|k| x[k].abs_diff(y[k]) as u32).max().unwrap_or(0)).collect();
            let max = diffs.iter().copied().max().unwrap_or(0);
            let mean = diffs.iter().sum::<u32>() as f64 / diffs.len() as f64;
            assert!(max <= 1 && mean < 0.05, "{name} pts {}: copied vs imported max {max} mean {mean}", f.pts);
        }

        // CPU consumers see the software decoder's pictures, bit for bit
        let cpu: Vec<_> = a.iter().map(|f| assembly_codecs::DecodedFrame { pts: f.pts, frame: f.frame.to_cpu(), draft: f.draft }).collect();
        assert_same(name, &cpu, &b);
    }
}
