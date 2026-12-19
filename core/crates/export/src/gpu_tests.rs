//! The GPU export path against the CPU reference, and decode-ahead against direct decoding.

use super::*;
use crate::tests::project_with;
use assembly_media::{DemoScene, Generator};
use assembly_render::SourceMap;

/// An encoder that keeps the frames it is given (Y'CbCr ones when it says it takes them).
struct Capture(Arc<Mutex<Vec<Vec<u8>>>>, Option<YuvLayout>);

impl VideoEncoder for Capture {
    fn sample_entry(&self) -> SampleEntry {
        SampleEntry::jpeg(320, 180)
    }
    fn timescale(&self) -> u32 {
        24
    }
    fn encode(&mut self, f: &EncoderFrame) -> Result<Vec<EncodedPacket>> {
        assert_eq!(f.yuv.is_some(), self.1.is_some() && f.rgba.is_empty());
        self.0.lock().unwrap().push(f.yuv.unwrap_or(f.rgba).to_vec());
        Ok(vec![EncodedPacket { data: vec![0], key: true, duration: 1, composition_offset: 0 }])
    }
    fn flush(&mut self) -> Result<Vec<EncodedPacket>> {
        Ok(Vec::new())
    }
    fn takes_yuv(&self) -> Option<YuvLayout> {
        self.1
    }
}

/// The frames an export of `video` hands its encoder, with `setup` applied to the exporter.
fn frames(video: Generator, name: &str, setup: impl FnOnce(&mut Exporter)) -> (Vec<Vec<u8>>, Report) {
    frames_to(video, name, None, setup)
}

fn frames_to(video: Generator, name: &str, yuv: Option<YuvLayout>, setup: impl FnOnce(&mut Exporter)) -> (Vec<Vec<u8>>, Report) {
    let (p, seq, m) = project_with(video);
    let path = std::env::temp_dir().join(format!("fc-gpu-export-{}-{name}.mov", std::process::id()));
    let settings = ExportSettings { format: Format::Mjpeg, path: path.to_string_lossy().into_owned(), include_audio: false, ..Default::default() };
    let progress = Progress::default();
    let mut ex = Exporter::new(p, seq, &settings, &progress).unwrap();
    let got = Arc::new(Mutex::new(Vec::new()));
    ex.set_batch(4);
    setup(&mut ex);
    ex.set_encoder(Box::new(Capture(got.clone(), yuv)));
    let report = loop {
        if let Step::Done(r) = ex.step(&m, &progress).unwrap() {
            break r;
        }
    };
    let _ = std::fs::remove_file(&path);
    let frames = std::mem::take(&mut *got.lock().unwrap());
    (frames, report)
}

fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).ok()?;
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()
}

#[test]
fn decode_ahead_hands_the_encoder_the_same_frames() {
    let demo = Generator::Demo(DemoScene::OceanSunset);
    let (direct, r0) = frames(demo.clone(), "direct", |ex| ex.set_decode_ahead(false));
    let (ahead, r1) = frames(demo, "ahead", |ex| ex.set_decode_ahead(true));
    assert_eq!(direct.len(), 24);
    assert!(direct == ahead, "decode-ahead changed a frame");
    assert_eq!(r0.decode_ahead, None);
    let (hits, misses) = r1.decode_ahead.unwrap();
    assert_eq!(hits + misses, 24);
    assert!(hits > 0, "nothing was decoded ahead ({misses} misses)");
}

/// GPU parity tolerance of the compositor tests (`assembly_gpu` `gpu_matches_cpu_plan`): per
/// pixel the largest channel difference, p99 ≤ 6 and mean < 1.5 (8-bit codes).
fn assert_close(cpu: &[u8], gpu: &[u8], what: &str) {
    assert_eq!(cpu.len(), gpu.len(), "{what}: size");
    let mut diffs: Vec<u32> =
        cpu.chunks(4).zip(gpu.chunks(4)).map(|(a, b)| (0..3).map(|k| (a[k] as i32 - b[k] as i32).unsigned_abs()).max().unwrap_or(0)).collect();
    diffs.sort_unstable();
    let p99 = diffs[diffs.len() * 99 / 100];
    let mean = diffs.iter().sum::<u32>() as f64 / diffs.len() as f64;
    assert!(p99 <= 6 && mean < 1.5, "{what}: p99 {p99}, mean {mean}");
}

#[test]
fn gpu_export_matches_the_cpu_export() {
    let Some(dev) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    for (k, video) in [Generator::Demo(DemoScene::OceanSunset), Generator::CountingLeader, Generator::BarsAndTone].into_iter().enumerate() {
        let (cpu, rc) = frames(video.clone(), &format!("cpu{k}"), |_| {});
        let (gpu, rg) = frames(video, &format!("gpu{k}"), |ex| {
            ex.set_gpu_device(Some(dev.clone()));
            assert!(ex.uses_gpu());
        });
        assert_eq!((rc.renderer.as_str(), rg.renderer.as_str()), ("cpu", "gpu"));
        assert_eq!(cpu.len(), gpu.len());
        for (i, (c, g)) in cpu.iter().zip(&gpu).enumerate() {
            assert_close(c, g, &format!("generator {k} frame {i}"));
        }
    }
}

/// A frame whose planning panics ends a GPU export with that panic instead of leaving the
/// compositor waiting for the frame forever (regression: a GPU export hung until its timeout).
#[test]
fn a_frame_that_panics_ends_a_gpu_export_instead_of_hanging() {
    let Some(dev) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let (p, seq, _) = project_with(Generator::CountingLeader);
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let settings = ExportSettings { format: Format::Mjpeg, path: "unused.mov".into(), include_audio: false, ..Default::default() };
            let progress = Progress::default();
            let mut ex = Exporter::new(p, seq, &settings, &progress).unwrap();
            ex.set_batch(4);
            ex.set_gpu_device(Some(dev));
            assert!(ex.uses_gpu());
            ex.set_encoder(Box::new(Capture(Arc::new(Mutex::new(Vec::new())), None)));
            let broken = |_: ItemId| -> Option<assembly_media::SharedSource> { panic!("a source failed") };
            loop {
                if let Step::Done(_) = ex.step(&broken, &progress).unwrap() {
                    break;
                }
            }
        }));
        let _ = tx.send(r.is_err());
    });
    let panicked = rx.recv_timeout(std::time::Duration::from_secs(60)).expect("the GPU export hung");
    assert!(panicked, "the export finished although every frame failed");
}

#[test]
fn exports_the_gpu_cannot_finish_stay_on_the_cpu() {
    let Some(dev) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let (p, seq, _) = project_with(Generator::CountingLeader);
    let progress = Progress::default();
    let mut settings = ExportSettings { format: Format::Mjpeg, path: "unused.mov".into(), ..Default::default() };
    settings.effects.timecode_overlay.enabled = true;
    let mut ex = Exporter::new(p, seq, &settings, &progress).unwrap();
    ex.set_gpu_device(Some(dev));
    assert!(!ex.uses_gpu(), "a timecode burn-in is drawn after the compositor");
}

/// NV12 and P210 from the GPU against the CPU export's frames converted by the encoders' CPU
/// conversions: every sample within the GPU parity tolerance (p99 ≤ 6 codes, mean < 1.5; for
/// 10-bit samples in codes of 8 bits).
#[test]
fn gpu_yuv_matches_the_cpu_conversion() {
    let Some(dev) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    for layout in [YuvLayout::Nv12, YuvLayout::P210] {
        for (k, video) in [Generator::Demo(DemoScene::OceanSunset), Generator::BarsAndTone].into_iter().enumerate() {
            let (cpu, _) = frames(video.clone(), &format!("{layout:?}-cpu{k}"), |_| {});
            let (gpu, rg) = frames_to(video, &format!("{layout:?}-gpu{k}"), Some(layout), |ex| ex.set_gpu_device(Some(dev.clone())));
            assert_eq!(rg.renderer, "gpu");
            assert_eq!(cpu.len(), gpu.len());
            for (i, (c, g)) in cpu.iter().zip(&gpu).enumerate() {
                let want = crate::gpu::rgba_to_yuv(layout, c, 320, 180);
                assert_eq!(want.len(), g.len(), "{layout:?} frame {i}: size");
                let samples = |b: &[u8]| -> Vec<i32> {
                    match layout {
                        YuvLayout::Nv12 => b.iter().map(|v| *v as i32).collect(),
                        // 10-bit codes (high bits of LE words) in units of 8-bit codes
                        YuvLayout::P210 => b.chunks_exact(2).map(|w| (u16::from_le_bytes([w[0], w[1]]) >> 6) as i32 / 4).collect(),
                    }
                };
                let mut d: Vec<u32> = samples(&want).iter().zip(samples(g)).map(|(a, b)| (a - b).unsigned_abs()).collect();
                d.sort_unstable();
                let (p99, mean) = (d[d.len() * 99 / 100], d.iter().sum::<u32>() as f64 / d.len() as f64);
                assert!(p99 <= 6 && mean < 1.5, "{layout:?} generator {k} frame {i}: p99 {p99}, mean {mean}");
            }
        }
    }
}

/// A one-clip project of the movie at `path` (decoded by our software decoders: planar
/// Y'CbCr frames, as the GPU compositor gets them), 24 frames at 24 fps, no audio.
fn movie_project(path: &std::path::Path) -> (Arc<Project>, ItemId, SourceMap) {
    use assembly_project::{ItemKind, Label, MediaClip, MediaRef, SequenceSettings, TrackKind};
    let src = assembly_codecs::open_bytes(&path.to_string_lossy(), std::fs::read(path).unwrap().into()).unwrap();
    let info = src.info().clone();
    let mut p = Project::new("ycbcr");
    let clip = MediaClip {
        media: MediaRef::File { path: path.to_string_lossy().into_owned() },
        info: info.clone(),
        interpret: Default::default(),
        mark_in: None,
        mark_out: None,
        markers: vec![],
        offline: false,
        proxy: None,
        identity: None,
    };
    let id = p.add_item("movie", Label::Iris, ItemKind::Media(clip), None);
    let r = FrameRate::FPS_24;
    let seq = p.new_sequence("s", SequenceSettings { width: 320, height: 180, frame_rate: r, ..Default::default() }, 1, 0, None);
    let v = p.make_track_item(id, TrackKind::Video, Tick::ZERO, TimeRange::new(Tick::ZERO, r.tick_of(24)), r).unwrap();
    p.sequence_mut(seq).unwrap().video_tracks[0].items.push(v);
    let mut m = SourceMap::default();
    m.0.insert(id, src);
    (Arc::new(p), seq, m)
}

/// The GPU export of real Y'CbCr movies matches the CPU export: 4:2:0 H.264 and 4:2:2 10-bit
/// ProRes with saturated colour edges (`testsrc2`, SMPTE HD bars), where chroma reconstruction
/// differences show (the generator sources above are RGBA and cannot). Per pixel the largest
/// channel difference: p99 ≤ 2 and max ≤ 8 codes, every frame.
#[test]
fn gpu_export_of_ycbcr_movies_matches_the_cpu_export() {
    let ff = assembly_testkit::require_ffmpeg!();
    let Some(dev) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let dir = std::env::temp_dir().join(format!("fc-ycbcr-export-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let cases: [(&str, &str, &[&str]); 3] = [
        ("h264-420.mp4", "testsrc2=s=320x180:r=24:d=1", &["-c:v", "libx264", "-crf", "10", "-pix_fmt", "yuv420p"]),
        ("h264-420-bars.mp4", "smptehdbars=s=320x180:r=24:d=1", &["-c:v", "libx264", "-crf", "10", "-pix_fmt", "yuv420p"]),
        ("prores-422.mov", "testsrc2=s=320x180:r=24:d=1", &["-c:v", "prores_ks", "-profile:v", "3", "-pix_fmt", "yuv422p10le"]),
    ];
    for (name, src, codec) in cases {
        let path = dir.join(name);
        let ok =
            std::process::Command::new(&ff).args(["-v", "error", "-y", "-f", "lavfi", "-i", src]).args(codec).arg(&path).status().is_ok_and(|s| s.success());
        if !ok {
            eprintln!("SKIPPED {name}: ffmpeg could not make it");
            continue;
        }
        let run = |gpu: bool| {
            let (p, seq, m) = movie_project(&path);
            let out = dir.join(format!("out-{name}-{gpu}.mov"));
            let settings = ExportSettings { format: Format::Mjpeg, path: out.to_string_lossy().into_owned(), include_audio: false, ..Default::default() };
            let progress = Progress::default();
            let mut ex = Exporter::new(p, seq, &settings, &progress).unwrap();
            let got = Arc::new(Mutex::new(Vec::new()));
            ex.set_batch(4);
            if gpu {
                ex.set_gpu_device(Some(dev.clone()));
                assert!(ex.uses_gpu(), "{name}: GPU path");
            }
            ex.set_encoder(Box::new(Capture(got.clone(), None)));
            let report = loop {
                if let Step::Done(r) = ex.step(&m, &progress).unwrap() {
                    break r;
                }
            };
            let _ = std::fs::remove_file(&out);
            let frames = std::mem::take(&mut *got.lock().unwrap());
            (frames, report)
        };
        let (cpu, rc) = run(false);
        let (gpu, rg) = run(true);
        assert_eq!((rc.renderer.as_str(), rg.renderer.as_str()), ("cpu", "gpu"));
        assert_eq!(cpu.len(), 24, "{name}: frames");
        assert_eq!(cpu.len(), gpu.len());
        let (mut worst_p99, mut worst_max) = (0, 0);
        for (i, (c, g)) in cpu.iter().zip(&gpu).enumerate() {
            assert_eq!(c.len(), g.len(), "{name} frame {i}: size");
            let mut d: Vec<u32> =
                c.chunks(4).zip(g.chunks(4)).map(|(a, b)| (0..3).map(|k| (a[k] as i32 - b[k] as i32).unsigned_abs()).max().unwrap_or(0)).collect();
            d.sort_unstable();
            let (p99, max) = (d[d.len() * 99 / 100], d[d.len() - 1]);
            worst_p99 = worst_p99.max(p99);
            worst_max = worst_max.max(max);
            assert!(p99 <= 2 && max <= 8, "{name} frame {i}: p99 {p99}, max {max}");
        }
        eprintln!("{name}: GPU vs CPU export, worst frame p99 {worst_p99}, max {worst_max}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A ProRes 4444 movie with alpha (left half opaque red, right half fully transparent) exports
/// on the GPU path as on the CPU: composited over black, the transparent half stays black
/// (regression: the GPU path drew Y'CbCr frames with an alpha plane opaque, so overlays with
/// transparency covered the whole picture).
#[test]
fn gpu_export_keeps_the_alpha_of_prores_4444_movies() {
    let ff = assembly_testkit::require_ffmpeg!();
    let Some(dev) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let dir = std::env::temp_dir().join(format!("fc-alpha-export-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("prores-4444-alpha.mov");
    let src = "color=c=red:s=320x180:r=24:d=1,format=yuva444p10le,geq=lum='lum(X,Y)':cb='cb(X,Y)':cr='cr(X,Y)':a='if(lt(X,W/2),1023,0)'";
    let codec = ["-c:v", "prores_ks", "-profile:v", "4", "-pix_fmt", "yuva444p10le", "-alpha_bits", "16"];
    let ok = std::process::Command::new(&ff).args(["-v", "error", "-y", "-f", "lavfi", "-i", src]).args(codec).arg(&path).status().is_ok_and(|s| s.success());
    if !ok {
        eprintln!("SKIPPED: ffmpeg could not make a ProRes 4444 movie");
        let _ = std::fs::remove_dir_all(&dir);
        return;
    }
    let run = |gpu: bool| {
        let (p, seq, m) = movie_project(&path);
        let out = dir.join(format!("out-{gpu}.mov"));
        let settings = ExportSettings { format: Format::Mjpeg, path: out.to_string_lossy().into_owned(), include_audio: false, ..Default::default() };
        let progress = Progress::default();
        let mut ex = Exporter::new(p, seq, &settings, &progress).unwrap();
        let got = Arc::new(Mutex::new(Vec::new()));
        ex.set_batch(4);
        if gpu {
            ex.set_gpu_device(Some(dev.clone()));
            assert!(ex.uses_gpu(), "GPU path");
        }
        ex.set_encoder(Box::new(Capture(got.clone(), None)));
        loop {
            if let Step::Done(_) = ex.step(&m, &progress).unwrap() {
                break;
            }
        }
        let _ = std::fs::remove_file(&out);
        std::mem::take(&mut *got.lock().unwrap())
    };
    let (cpu, gpu) = (run(false), run(true));
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(cpu.len(), 24);
    assert_eq!(cpu.len(), gpu.len());
    // a pixel in the transparent right half (row 90, column 240) and one in the opaque left half
    let px = |f: &[u8], x: usize| f[(90 * 320 + x) * 4..][..3].to_vec();
    for (i, (c, g)) in cpu.iter().zip(&gpu).enumerate() {
        assert!(px(c, 240).iter().all(|v| *v < 16), "CPU frame {i}: transparent half {:?}", px(c, 240));
        assert!(px(g, 240).iter().all(|v| *v < 16), "GPU frame {i}: transparent half drawn opaque {:?}", px(g, 240));
        assert!(px(g, 80)[0] > 200, "GPU frame {i}: opaque half {:?}", px(g, 80));
        assert_close(c, g, &format!("alpha frame {i}"));
    }
}

/// An animated per-word caption (each word pops in when spoken, the spoken word pops) burned into
/// the GPU export matches the CPU export within the parity tolerance on every frame, and the GPU
/// frames change while the words come in (the GPU plan's caption cache must not freeze a moving
/// caption on its first picture).
#[test]
fn gpu_export_of_an_animated_word_caption_matches_the_cpu_export() {
    use assembly_project::{Caption, CaptionFormat, CaptionTrack, ClipId, TrackId, merge_look};
    let Some(dev) = device() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    // a still background, so every change between frames is the caption's
    let (p, seq, m) = project_with(Generator::ColorMatte { color: [0.1, 0.15, 0.3, 1.0] });
    let mut p = Arc::try_unwrap(p).ok().unwrap();
    let r = FrameRate::FPS_24;
    let mut track = CaptionTrack::new(TrackId(p.alloc_id()), "Captions".into(), CaptionFormat::Subtitle);
    track.style = merge_look(
        &track.style,
        &serde_json::json!({"background": false, "outline": 4, "size": 40,
            "animation": {"in": {"kind": "pop-in", "unit": "word"}, "active": {"kind": "pop"}}}),
    )
    .unwrap();
    let mut c = Caption {
        id: ClipId(p.alloc_id()),
        start: Tick::ZERO,
        duration: r.tick_of(24),
        text: "WORDS POP IN".into(),
        speaker: None,
        cue_id: None,
        settings: String::new(),
        media: Vec::new(),
        style: Default::default(),
        words: Vec::new(),
        untimed: false,
    };
    c.ensure_words();
    for (k, w) in c.words.iter_mut().enumerate() {
        w.start = r.tick_of(k as i64 * 7);
        w.end = r.tick_of(k as i64 * 7 + 6);
    }
    track.captions.push(c);
    p.sequence_mut(seq).unwrap().caption_tracks.push(track);
    let p = Arc::new(p);
    let run = |name: &str, gpu: bool| -> Vec<Vec<u8>> {
        let path = std::env::temp_dir().join(format!("fc-gpu-caption-{}-{name}.mov", std::process::id()));
        let settings = ExportSettings {
            format: Format::Mjpeg,
            path: path.to_string_lossy().into_owned(),
            include_audio: false,
            burn_captions: true,
            ..Default::default()
        };
        let progress = Progress::default();
        let mut ex = Exporter::new(p.clone(), seq, &settings, &progress).unwrap();
        let got = Arc::new(Mutex::new(Vec::new()));
        ex.set_batch(4);
        if gpu {
            ex.set_gpu_device(Some(dev.clone()));
            assert!(ex.uses_gpu(), "burned-in captions stay on the GPU path");
        }
        ex.set_encoder(Box::new(Capture(got.clone(), None)));
        let report = loop {
            if let Step::Done(r) = ex.step(&m, &progress).unwrap() {
                break r;
            }
        };
        assert_eq!(report.renderer, if gpu { "gpu" } else { "cpu" });
        let _ = std::fs::remove_file(&path);
        std::mem::take(&mut *got.lock().unwrap())
    };
    let (cpu, gpu) = (run("cpu", false), run("gpu", true));
    assert_eq!(cpu.len(), 24);
    assert_eq!(cpu.len(), gpu.len());
    for (i, (c, g)) in cpu.iter().zip(&gpu).enumerate() {
        assert_close(c, g, &format!("caption frame {i}"));
        // the caption covers a small part of the frame, which the whole-frame p99 cannot see: a
        // frozen or wrong word shows as hundreds of pixels far apart
        let far = c.chunks(4).zip(g.chunks(4)).filter(|(a, b)| (0..3).any(|k| (a[k] as i32 - b[k] as i32).abs() > 48)).count();
        assert!(far < 40, "caption frame {i}: {far} pixels differ by more than 48 codes");
    }
    // the caption moves on the GPU path: the frame where the second word pops in differs from the
    // one before any second word and from the settled last frame
    let (a, b, z) = (&gpu[1], &gpu[8], &gpu[23]);
    assert!(a != b && b != z, "the GPU caption is animating");
}
