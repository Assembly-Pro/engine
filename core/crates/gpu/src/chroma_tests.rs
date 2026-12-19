//! Chroma reconstruction parity on saturated edges. The CPU reference (`VideoFrame::
//! to_linear_f32*`) holds each chroma sample over the luma pixels it covers (`x >> sx`,
//! `y >> sy`: nearest, top-left sited), converts Y'CbCr → R'G'B' per full-resolution pixel,
//! linearises, and only then resamples in linear light. Smooth gradients hide any difference
//! there; colour bars, stripes and checkers at odd offsets do not. The GPU must agree on them
//! tightly, planar (kind 2) and imported biplanar (kind 3), 8- and 10-bit, 4:2:0 and 4:2:2,
//! plain and through the colour input stage.

use super::native_tests::{device, diff, native, register};
use super::*;
use assembly_color::{ColorPipeline, ColorSpace, Primaries, Transfer};
use assembly_geom::Affine;
use assembly_render::plan::{LayerColor, execute_cpu};

/// Saturated R'G'B' test card: vertical 3-px colour stripes, horizontal 3-px stripes, and a
/// 5-px red / blue / green checker (edges land mid chroma sample on purpose).
fn card(x: u32, y: u32, h: u32) -> [f32; 3] {
    const BARS: [[f32; 3]; 8] =
        [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0], [1.0, 1.0, 0.0], [1.0, 0.0, 1.0], [0.0, 1.0, 1.0], [1.0, 1.0, 1.0], [0.0, 0.0, 0.0]];
    if y < h / 3 {
        BARS[(x / 3) as usize % 8]
    } else if y < 2 * h / 3 {
        BARS[(y / 3 + 3) as usize % 8]
    } else {
        BARS[((x / 5 + y / 5) % 3) as usize]
    }
}

/// The card encoded as real subsampled Y'CbCr (BT.709 limited range, each chroma sample the
/// mean of the block it covers, as an encoder's downsampler would).
fn encoded(w: u32, h: u32, bits: u32, chroma: Chroma) -> VideoFrame {
    let (kr, kb) = assembly_color::Matrix::Bt709.kr_kb();
    let kg = 1.0 - kr - kb;
    let s = (1u32 << (bits - 8)) as f32;
    let ycc = |x: u32, y: u32| {
        let [r, g, b] = card(x, y, h);
        let yy = kr * r + kg * g + kb * b;
        (yy, (b - yy) / (2.0 * (1.0 - kb)), (r - yy) / (2.0 * (1.0 - kr)))
    };
    let (sx, sy) = chroma.shifts();
    let (cw, ch) = (w.div_ceil(1 << sx), h.div_ceil(1 << sy));
    let ys: Vec<u32> = (0..w * h).map(|i| ((16.0 + 219.0 * ycc(i % w, i / w).0) * s).round() as u32).collect();
    let mut cb = Vec::with_capacity((cw * ch) as usize);
    let mut cr = Vec::with_capacity((cw * ch) as usize);
    for cy in 0..ch {
        for cx in 0..cw {
            let px: Vec<(u32, u32)> = ((cy << sy)..((cy + 1) << sy).min(h)).flat_map(|y| ((cx << sx)..((cx + 1) << sx).min(w)).map(move |x| (x, y))).collect();
            let n = px.len() as f32;
            let (u, v) = px.iter().fold((0.0, 0.0), |(u, v), &(x, y)| {
                let (_, b, r) = ycc(x, y);
                (u + b / n, v + r / n)
            });
            cb.push(((128.0 + 224.0 * u) * s).round() as u32);
            cr.push(((128.0 + 224.0 * v) * s).round() as u32);
        }
    }
    let data = if bits > 8 {
        let c = |v: Vec<u32>| Arc::new(v.into_iter().map(|x| x as u16).collect::<Vec<u16>>());
        PixelData::Yuv16 { planes: [c(ys), c(cb), c(cr)], chroma, bits, alpha: None }
    } else {
        let c = |v: Vec<u32>| Arc::new(v.into_iter().map(|x| x as u8).collect::<Vec<u8>>());
        PixelData::Yuv8 { planes: [c(ys), c(cb), c(cr)], chroma, alpha: None }
    };
    VideoFrame { width: w, height: h, data, color: assembly_color::ColorInfo::REC709, par: (1, 1), pts: Default::default() }
}

fn managed(f: &VideoFrame, cs: ColorSpace) -> Arc<LayerColor> {
    use std::hash::{Hash, Hasher};
    let pipe = ColorPipeline::REC709;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (cs, f.color.range, pipe).hash(&mut h);
    Arc::new(LayerColor { transform: assembly_render::colorman::input_transform(cs, f.color.range, &pipe, None), key: h.finish() })
}

fn one_layer(frame: VideoFrame, m: Affine, color: Option<Arc<LayerColor>>) -> FramePlan {
    let (width, height) = (frame.width as usize, frame.height as usize);
    FramePlan::Layers { width, height, layers: vec![PlanLayer { color, ..PlanLayer::new(Arc::new(frame), m, 1.0, Blend::Normal) }] }
}

#[test]
fn saturated_chroma_edges_match_the_cpu() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    register(&q);
    let ten = dev.features().contains(wgpu::Features::TEXTURE_FORMAT_16BIT_NORM);
    let mut c = GpuCompositor::new(&dev, &q);
    let (w, h) = (97, 65);
    let mut failures = Vec::new();
    for bits in [8, 10] {
        for chroma in [Chroma::C420, Chroma::C422] {
            for biplanar in [false, true] {
                // plain, and through the colour input stage (SDR wide gamut; HLG for 10-bit)
                let stages: [Option<ColorSpace>; 2] = [None, Some(if bits > 8 { ColorSpace::Rec2100Hlg } else { ColorSpace::P3D65 })];
                for stage in stages {
                    let mut f = encoded(w, h, bits, chroma);
                    if stage == Some(ColorSpace::Rec2100Hlg) {
                        (f.color.transfer, f.color.primaries, f.color.matrix) = (Transfer::Hlg, Primaries::Bt2020, assembly_color::Matrix::Bt709);
                    }
                    let lc = stage.map(|cs| managed(&f, cs));
                    let src = if biplanar { native(&f, bits, chroma, true) } else { f };
                    let name = format!(
                        "{bits}-bit {} {} {}",
                        chroma.label(),
                        if biplanar { "biplanar" } else { "planar" },
                        stage.map_or("plain".to_string(), |cs| format!("{cs:?}"))
                    );
                    let before = c.planes_imported;
                    let plan = one_layer(src, Affine::IDENTITY, lc);
                    c.composite(&plan);
                    let (_, _, got) = c.read_output().expect("readback");
                    if biplanar && (bits == 8 || ten) {
                        assert!(c.planes_imported > before, "{name}: imported");
                    }
                    let cpu = execute_cpu(&plan).over_black_rgba8();
                    let (p99, mean, max) = diff(&cpu, &got);
                    eprintln!("{name}: 1:1 p99 {p99} mean {mean:.3} max {max}");
                    if p99 > 2 || max > 8 {
                        failures.push(format!("{name} 1:1: p99 {p99} mean {mean:.3} max {max}"));
                    }
                }
            }
        }
    }
    assert!(failures.is_empty(), "GPU vs CPU on saturated chroma edges:\n{}", failures.join("\n"));
}

/// Scaled and moved by a fraction of a pixel: the GPU's bilinear taps must blend in linear
/// light, as the CPU resamples its linear image (a code-space blend of a red / green edge is
/// tens of codes darker).
#[test]
fn saturated_chroma_edges_match_the_cpu_when_resampled() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    register(&q);
    let mut c = GpuCompositor::new(&dev, &q);
    let (w, h) = (97, 65);
    let mut failures = Vec::new();
    for bits in [8, 10] {
        for chroma in [Chroma::C420, Chroma::C422] {
            for biplanar in [false, true] {
                let f = encoded(w, h, bits, chroma);
                let src = if biplanar { native(&f, bits, chroma, true) } else { f };
                let name = format!("{bits}-bit {} {}", chroma.label(), if biplanar { "biplanar" } else { "planar" });
                let m = Affine { a: 1.37, b: 0.0, c: 0.0, d: 1.37, e: -3.3, f: -2.6 };
                let plan = one_layer(src, m, None);
                c.composite(&plan);
                let (_, _, got) = c.read_output().expect("readback");
                let cpu = execute_cpu(&plan).over_black_rgba8();
                let (p99, mean, max) = diff(&cpu, &got);
                eprintln!("{name}: x1.37 p99 {p99} mean {mean:.3} max {max}");
                if p99 > 2 || max > 8 {
                    failures.push(format!("{name} x1.37: p99 {p99} mean {mean:.3} max {max}"));
                }
            }
        }
    }
    assert!(failures.is_empty(), "GPU vs CPU on resampled saturated chroma edges:\n{}", failures.join("\n"));
}

/// Real decoded footage (frames dumped as raw planes, e.g. `ffmpeg … -f rawvideo -pix_fmt
/// yuv420p`): `ASSEMBLY_CHROMA_FRAMES` lists `path,width,height,pix_fmt[,hlg]` entries separated
/// by `;` (pix_fmt `yuv420p`, `yuv422p`, `yuv420p10le`, `yuv422p10le`). Each is drawn 1:1 as a
/// planar and as an imported biplanar layer and compared with the CPU reference: per pixel max
/// channel difference (p99 / mean / max) and RGB PSNR. Reports; asserts the 1:1 tolerance.
#[test]
#[ignore = "needs ASSEMBLY_CHROMA_FRAMES (raw frames of real footage)"]
fn real_footage_matches_the_cpu() {
    let Some((dev, q)) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    register(&q);
    let mut c = GpuCompositor::new(&dev, &q);
    let list = std::env::var("ASSEMBLY_CHROMA_FRAMES").or_else(|_| std::env::var("FILMCRAFT_CHROMA_FRAMES")).unwrap_or_default();
    let mut failures = Vec::new();
    for entry in list.split(';').filter(|e| !e.is_empty()) {
        let p: Vec<&str> = entry.split(',').collect();
        let (w, h): (u32, u32) = (p[1].parse().unwrap(), p[2].parse().unwrap());
        let (chroma, bits) = match p[3] {
            "yuv420p" => (Chroma::C420, 8),
            "yuv422p" => (Chroma::C422, 8),
            "yuv420p10le" => (Chroma::C420, 10),
            "yuv422p10le" => (Chroma::C422, 10),
            other => panic!("pix_fmt {other}"),
        };
        let raw = std::fs::read(p[0]).unwrap();
        let (sx, sy) = chroma.shifts();
        let (n, cn) = ((w * h) as usize, (w.div_ceil(1 << sx) * h.div_ceil(1 << sy)) as usize);
        let data = if bits > 8 {
            let s: Vec<u16> = raw.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
            PixelData::Yuv16 {
                planes: [Arc::new(s[..n].to_vec()), Arc::new(s[n..n + cn].to_vec()), Arc::new(s[n + cn..n + 2 * cn].to_vec())],
                chroma,
                bits,
                alpha: None,
            }
        } else {
            PixelData::Yuv8 {
                planes: [Arc::new(raw[..n].to_vec()), Arc::new(raw[n..n + cn].to_vec()), Arc::new(raw[n + cn..n + 2 * cn].to_vec())],
                chroma,
                alpha: None,
            }
        };
        let mut color = assembly_color::ColorInfo::REC709;
        if p.get(4) == Some(&"hlg") {
            (color.transfer, color.primaries, color.matrix) = (Transfer::Hlg, Primaries::Bt2020, assembly_color::Matrix::Bt2020Ncl);
        }
        let f = VideoFrame { width: w, height: h, data, color, par: (1, 1), pts: Default::default() };
        for biplanar in [false, true] {
            let src = if biplanar { native(&f, bits, chroma, true) } else { f.clone() };
            let plan = one_layer(src, Affine::IDENTITY, None);
            c.composite(&plan);
            let (_, _, got) = c.read_output().expect("readback");
            let cpu = execute_cpu(&plan).over_black_rgba8();
            let (p99, mean, max) = diff(&cpu, &got);
            let se: f64 = cpu.chunks(4).zip(got.chunks(4)).flat_map(|(a, b)| (0..3).map(move |k| (a[k] as f64 - b[k] as f64).powi(2))).sum();
            let psnr = 10.0 * (255.0f64.powi(2) / (se / (n * 3) as f64).max(1e-12)).log10();
            let name = format!("{} {}", p[0].rsplit('/').next().unwrap_or(p[0]), if biplanar { "biplanar" } else { "planar" });
            eprintln!("{name}: p99 {p99} mean {mean:.3} max {max} PSNR {psnr:.1} dB");
            if p99 > 2 || max > 8 {
                failures.push(name);
            }
        }
    }
    assert!(failures.is_empty(), "outside p99 <= 2 / max <= 8: {failures:?}");
}
