//! Proxies end to end: create (background job) + attach + toggle gives the same composite modulo
//! resolution (scale-aware effects and Motion), attach checks, export ignores proxies, toggling
//! doesn't dirty the project, ingest copies on import.

use assembly_media::DemoScene;
use assembly_project::{ParamValue, find_effect};
use serde_json::json;

use crate::Session;
use crate::media_test_util::{frame_rgba, make_movie, psnr, session_with, tmp_dir};

const W: u32 = 320;
const H: u32 = 180;

/// Give V1's clip a Motion move and a blur, so proxies must render effects scale-aware.
fn add_effects(s: &mut Session) {
    let seq = s.state.active_sequence.unwrap();
    let mut p = (*s.project).clone();
    let q = p.sequence_mut(seq).unwrap();
    let it = &mut q.video_tracks[0].items[0];
    let m = it.effect_mut("motion").unwrap();
    m.params.get_mut("scale").unwrap().value = ParamValue::Float(70.0);
    m.params.get_mut("rotation").unwrap().value = ParamValue::Float(8.0);
    let mut blur = find_effect("gaussian_blur").unwrap().instance();
    if let Some(b) = blur.params.get_mut("blurriness") {
        b.value = ParamValue::Float(6.0);
    }
    it.effects.push(blur);
    s.project = std::sync::Arc::new(p);
}

#[test]
fn create_attach_toggle_renders_the_same_picture() {
    let root = tmp_dir("proxy-create");
    let a = root.join("a.mov");
    make_movie(&a, DemoScene::OceanSunset, W, H, 12);
    let (mut s, items, _) = session_with(&[&a]);
    add_effects(&mut s);
    let full = frame_rgba(&mut s, 5, 1.0);
    let full_half = frame_rgba(&mut s, 5, 0.5);
    let r = s.execute("media.createProxies", json!({"items": [items[0].0], "preset": "prores_proxy_half", "wait": true})).unwrap();
    let out = r["outputs"][0]["path"].as_str().unwrap().to_string();
    assert!(out.ends_with("Proxies/a_Proxy.mov"), "{out}");
    let job = s.execute("jobs.list", json!({})).unwrap();
    assert_eq!(job[0]["finished"], json!(true), "{job}");
    let m = s.project.item(items[0]).unwrap().as_media().unwrap().clone();
    assert_eq!(m.proxy, Some(assembly_project::MediaRef::File { path: out.clone() }), "attached when the job finished");
    // proxies off: unchanged
    assert_eq!(frame_rgba(&mut s, 5, 1.0), full);
    let rev = s.revision;
    let dirty = s.is_dirty();
    s.execute("media.toggleProxies", json!({"enabled": true})).unwrap();
    assert!(s.revision > rev, "frame caches refresh");
    assert_eq!(s.is_dirty(), dirty, "toggling proxies is not an edit");
    let px = frame_rgba(&mut s, 5, 1.0);
    assert_eq!((px.0, px.1), (full.0, full.1));
    assert_ne!(px.2, full.2, "the proxy is really used");
    let q = psnr(&px.2, &full.2);
    let q_half = psnr(&frame_rgba(&mut s, 5, 0.5).2, &full_half.2);
    eprintln!("proxy vs full: {q:.1} dB at full scale, {q_half:.1} dB at ½");
    assert!(q > 30.0, "proxy composite matches full res modulo resolution: {q:.1} dB");
    assert!(q_half > 33.0, "at ½ playback resolution the proxy is near-identical: {q_half:.1} dB");
    let _ = std::fs::remove_dir_all(&root);
}

/// PRJ-022: our own DNxHR LB proxy presets (½ and ¼ size) transcode and attach.
#[test]
fn dnxhr_lb_proxy_presets_create_and_attach() {
    let root = tmp_dir("proxy-dnx");
    let a = root.join("a.mov");
    make_movie(&a, DemoScene::OceanSunset, W, H, 6);
    for (preset, w) in [("dnxhr_lb_half", W / 2), ("dnxhr_lb_quarter", W / 4)] {
        let (mut s, items, _) = session_with(&[&a]);
        let r = s.execute("media.createProxies", json!({"items": [items[0].0], "preset": preset, "wait": true})).unwrap();
        let out = r["outputs"][0]["path"].as_str().unwrap().to_string();
        assert!(out.ends_with(".mov"), "{out}");
        let m = s.project.item(items[0]).unwrap().as_media().unwrap().clone();
        assert_eq!(m.proxy, Some(assembly_project::MediaRef::File { path: out.clone() }), "{preset}: attached");
        let bytes: std::sync::Arc<[u8]> = std::fs::read(&out).unwrap().into();
        let src = assembly_codecs::open_bytes("p.mov", bytes).unwrap();
        assert_eq!(src.info().video.as_ref().unwrap().width, w, "{preset}");
        let _ = std::fs::remove_file(&out);
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn attach_checks_duration_and_export_ignores_proxies() {
    let root = tmp_dir("proxy-attach");
    let a = root.join("a.mov");
    make_movie(&a, DemoScene::Aurora, W, H, 12);
    let short = root.join("short.mov");
    make_movie(&short, DemoScene::Aurora, W / 2, H / 2, 6);
    // a "proxy" with other pictures but the right duration and rate
    let other = root.join("other.mp4");
    make_movie(&other, DemoScene::Plasma, W / 4, H / 4, 12);
    let (mut s, items, _) = session_with(&[&a]);
    let e = s.execute("media.attachProxies", json!({"item": items[0].0, "path": short.to_string_lossy()})).unwrap_err().to_string();
    assert!(e.contains("long"), "{e}");
    s.execute("media.attachProxies", json!({"item": items[0].0, "path": other.to_string_lossy()})).unwrap();
    let full = frame_rgba(&mut s, 4, 1.0);
    s.execute("media.toggleProxies", json!({"enabled": true})).unwrap();
    assert!(psnr(&frame_rgba(&mut s, 4, 1.0).2, &full.2) < 20.0, "monitors show the (different) proxy");
    let png = root.join("out.png").to_string_lossy().into_owned();
    s.execute("file.exportMedia", json!({"path": png, "format": "png", "wait": true})).unwrap();
    let jobs = s.execute("jobs.list", json!({})).unwrap();
    assert!(jobs.as_array().unwrap().iter().all(|j| j["result"].get("error").is_none()), "{jobs}");
    let f = image::open(root.join("out004.png")).unwrap().to_rgba8();
    assert_eq!(psnr(f.as_raw(), &full.2), f64::INFINITY, "export renders full-resolution media");
    s.execute("media.detachProxies", json!({"items": [items[0].0]})).unwrap();
    assert_eq!(frame_rgba(&mut s, 4, 1.0), full);
    let _ = std::fs::remove_dir_all(&root);
}

/// EXP-080: Export ▸ General ▸ Use Proxies renders the attached proxies even while the proxy
/// toggle is off; without it the export stays full resolution.
#[test]
fn export_use_proxies_renders_the_proxy() {
    let root = tmp_dir("proxy-export");
    let a = root.join("a.mov");
    make_movie(&a, DemoScene::Aurora, W, H, 12);
    let other = root.join("other.mp4");
    make_movie(&other, DemoScene::Plasma, W / 4, H / 4, 12);
    let (mut s, items, _) = session_with(&[&a]);
    s.execute("media.attachProxies", json!({"item": items[0].0, "path": other.to_string_lossy()})).unwrap();
    let full = frame_rgba(&mut s, 4, 1.0);
    assert!(!s.media.use_proxies(), "the proxy toggle stays off");
    for (name, use_proxies) in [("full", false), ("proxy", true)] {
        let png = root.join(format!("{name}.png")).to_string_lossy().into_owned();
        s.execute("file.exportMedia", json!({"path": png, "format": "png", "settings": {"useProxies": use_proxies}, "wait": true})).unwrap();
        let f = image::open(root.join(format!("{name}004.png"))).unwrap().to_rgba8();
        let p = psnr(f.as_raw(), &full.2);
        if use_proxies {
            assert!(p < 20.0, "Use Proxies renders the (different) proxy: {p}");
        } else {
            assert_eq!(p, f64::INFINITY, "export renders full-resolution media");
        }
    }
    assert!(!s.media.use_proxies(), "exporting does not flip the toggle");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn attach_rejects_a_silent_proxy_for_a_clip_with_audio() {
    let root = tmp_dir("proxy-audio-presence");
    let original = root.join("original.mov");
    let valid = root.join("valid.mov");
    let silent = root.join("silent.mov");
    make_movie(&original, DemoScene::Forest, W, H, 2);
    make_movie(&valid, DemoScene::Plasma, W / 2, H / 2, 2);
    let (mut s, items, _) = session_with(&[&original]);
    s.execute("file.exportMedia", json!({"path": silent.to_string_lossy(), "format": "prores", "audio": false, "wait": true})).unwrap();
    assert!(s.project.item(items[0]).unwrap().as_media().unwrap().info.audio.is_some());
    assert!(s.media.open_file(&silent.to_string_lossy(), &*s.services).unwrap().info().audio.is_none());

    let revision = s.revision;
    let error = s.execute("media.attachProxies", json!({"item": items[0].0, "path": silent.to_string_lossy()})).unwrap_err().to_string();
    assert!(error.contains("audio"), "{error}");
    assert_eq!(s.revision, revision, "rejected attachment is not an edit");
    assert!(s.project.item(items[0]).unwrap().as_media().unwrap().proxy.is_none());

    s.execute("media.attachProxies", json!({"item": items[0].0, "path": valid.to_string_lossy()})).unwrap();
    assert_eq!(
        s.project.item(items[0]).unwrap().as_media().unwrap().proxy,
        Some(assembly_project::MediaRef::File { path: valid.to_string_lossy().into_owned() })
    );
    s.execute("media.attachProxies", json!({"item": items[0].0, "path": silent.to_string_lossy(), "force": true})).unwrap();
    assert_eq!(
        s.project.item(items[0]).unwrap().as_media().unwrap().proxy,
        Some(assembly_project::MediaRef::File { path: silent.to_string_lossy().into_owned() })
    );

    let mono = root.join("mono.mov");
    s.execute("file.exportMedia", json!({"path": mono.to_string_lossy(), "format": "prores", "settings": {"audio": {"channels": 1}}, "wait": true})).unwrap();
    let (mut mono_session, mono_items, _) = session_with(&[&mono]);
    assert_eq!(mono_session.project.item(mono_items[0]).unwrap().as_media().unwrap().info.audio.as_ref().unwrap().channels, 1);
    mono_session.execute("media.attachProxies", json!({"item": mono_items[0].0, "path": valid.to_string_lossy()})).unwrap();
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn ingest_copies_and_creates_proxies_on_import() {
    let root = tmp_dir("proxy-ingest");
    let cards = root.join("Card");
    std::fs::create_dir_all(&cards).unwrap();
    let a = cards.join("A001.mov");
    make_movie(&a, DemoScene::Forest, W, H, 8);
    let dest = root.join("Ingest");
    let mut s = Session::default();
    s.execute(
        "project.ingestSettings",
        json!({"enabled": true, "action": "copyAndCreateProxies", "destination": dest.to_string_lossy(), "preset": "h264_quarter"}),
    )
    .unwrap();
    let r = s.execute("file.import", json!({"paths": [a.to_string_lossy()]})).unwrap();
    let item = assembly_project::ItemId(r["items"][0].as_u64().unwrap());
    let job = r["ingest"]["job"]["job"].as_u64().unwrap_or_else(|| panic!("{r}"));
    // wait for the background proxy job, then let the session apply it
    for _ in 0..600 {
        if s.jobs.iter().any(|j| j.id == job && j.result.lock().unwrap().is_some()) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    s.poll_persistence();
    let m = s.project.item(item).unwrap().as_media().unwrap();
    let copy = dest.join("A001.mov").to_string_lossy().into_owned();
    assert_eq!(m.media, assembly_project::MediaRef::File { path: copy.clone() }, "the clip uses the verified copy");
    assert_eq!(m.identity, Some(crate::relink::identity_of(&crate::FsServices, &a.to_string_lossy()).unwrap()));
    assert_eq!(m.proxy, Some(assembly_project::MediaRef::File { path: dest.join("A001_Proxy.mp4").to_string_lossy().into_owned() }));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn ingest_copy_refuses_a_second_source_with_the_same_name() {
    let root = tmp_dir("ingest-copy-collision");
    let a = root.join("A/take.mov");
    let b = root.join("B/take.mov");
    std::fs::create_dir_all(a.parent().unwrap()).unwrap();
    std::fs::create_dir_all(b.parent().unwrap()).unwrap();
    make_movie(&a, DemoScene::Forest, W, H, 2);
    make_movie(&b, DemoScene::Plasma, W, H, 2);
    let (a_bytes, b_bytes) = (std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap());
    assert_ne!(a_bytes, b_bytes);
    let dest = root.join("Ingest");
    let mut s = Session::default();
    s.execute("project.ingestSettings", json!({"enabled": true, "action": "copy", "destination": dest.to_string_lossy()})).unwrap();
    let result = s.execute("file.import", json!({"paths": [a.to_string_lossy(), b.to_string_lossy()]})).unwrap();
    let items: Vec<_> = result["items"].as_array().unwrap().iter().map(|id| assembly_project::ItemId(id.as_u64().unwrap())).collect();
    assert_eq!(items.len(), 2);
    assert!(!result["errors"].as_array().unwrap().is_empty(), "the second copy must report a collision");
    let copied = dest.join("take.mov");
    assert_eq!(std::fs::read(&copied).unwrap(), a_bytes);
    assert_eq!(std::fs::read(&a).unwrap(), a_bytes);
    assert_eq!(std::fs::read(&b).unwrap(), b_bytes);
    let path_of = |item| match &s.project.item(item).unwrap().as_media().unwrap().media {
        assembly_project::MediaRef::File { path } => path.clone(),
        _ => panic!("expected file media"),
    };
    assert_eq!(path_of(items[0]), copied.to_string_lossy());
    assert_eq!(path_of(items[1]), b.to_string_lossy());
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn ingest_copy_preserves_occupied_destinations_and_same_source() {
    let root = tmp_dir("ingest-copy-occupied");
    let source = root.join("take.mov");
    make_movie(&source, DemoScene::Forest, W, H, 2);
    let original = std::fs::read(&source).unwrap();
    let (mut s, items, _) = session_with(&[&source]);
    let dest = root.join("Ingest");
    std::fs::create_dir_all(&dest).unwrap();
    s.execute("project.ingestSettings", json!({"enabled": true, "action": "copy", "destination": dest.to_string_lossy()})).unwrap();
    let occupied = dest.join("take.mov");
    std::fs::write(&occupied, b"protected").unwrap();
    assert!(crate::proxies::ingest(&mut s, &items).is_err());
    assert_eq!(std::fs::read(&occupied).unwrap(), b"protected");

    #[cfg(unix)]
    {
        std::fs::remove_file(&occupied).unwrap();
        let target = root.join("target.mov");
        std::fs::write(&target, b"target bytes").unwrap();
        std::os::unix::fs::symlink(&target, &occupied).unwrap();
        assert!(crate::proxies::ingest(&mut s, &items).is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"target bytes");
        assert_eq!(std::fs::read_link(&occupied).unwrap(), target);
        std::fs::remove_file(&occupied).unwrap();
        std::os::unix::fs::symlink(root.join("missing.mov"), &occupied).unwrap();
        assert!(crate::proxies::ingest(&mut s, &items).is_err());
        assert!(std::fs::symlink_metadata(&occupied).unwrap().file_type().is_symlink());
    }

    s.execute("project.ingestSettings", json!({"destination": source.parent().unwrap().to_string_lossy()})).unwrap();
    let result = crate::proxies::ingest(&mut s, &items).unwrap();
    assert_eq!(result["copied"], json!([]), "exact source path remains a no-op");
    assert_eq!(std::fs::read(&source).unwrap(), original);
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn failed_transcode_job_does_not_delete_preexisting_output() {
    let root = tmp_dir("proxy-job-occupied");
    let source = root.join("source.mov");
    make_movie(&source, DemoScene::Forest, W, H, 2);
    let (mut s, items, _) = session_with(&[&source]);
    let occupied = root.join("occupied.mov");
    std::fs::write(&occupied, b"protected export").unwrap();
    let preset = crate::proxies::preset("prores_proxy_half").unwrap();
    let job = crate::proxies::start_job(
        &mut s,
        "occupied output".into(),
        vec![(items[0], occupied.to_string_lossy().into_owned(), *preset)],
        crate::proxies::OnDone::Nothing,
        true,
    )
    .unwrap();
    let result = s.jobs.iter().find(|j| j.id == job).unwrap().to_json();
    assert!(result["result"]["error"].is_string(), "{result}");
    assert_eq!(std::fs::read(&occupied).unwrap(), b"protected export");
    assert!(s.project.item(items[0]).unwrap().as_media().unwrap().proxy.is_none());
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn ingest_transcode_reserves_distinct_names_for_a_batch() {
    let root = tmp_dir("ingest-transcode-names");
    let a = root.join("A/take.mov");
    let b = root.join("B/take.mov");
    std::fs::create_dir_all(a.parent().unwrap()).unwrap();
    std::fs::create_dir_all(b.parent().unwrap()).unwrap();
    make_movie(&a, DemoScene::Forest, W, H, 2);
    make_movie(&b, DemoScene::Plasma, W, H, 2);
    let (a_bytes, b_bytes) = (std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap());
    let dest = root.join("Transcoded");
    let mut s = Session::default();
    s.execute("project.ingestSettings", json!({"enabled": true, "action": "transcode", "destination": dest.to_string_lossy(), "preset": "prores_lt"})).unwrap();
    let result = s.execute("file.import", json!({"paths": [a.to_string_lossy(), b.to_string_lossy()]})).unwrap();
    let items: Vec<_> = result["items"].as_array().unwrap().iter().map(|id| assembly_project::ItemId(id.as_u64().unwrap())).collect();
    assert_eq!(items.len(), 2);
    let job = result["ingest"]["job"]["job"].as_u64().unwrap();
    for _ in 0..600 {
        if s.jobs.iter().any(|j| j.id == job && j.result.lock().unwrap().is_some()) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    s.poll_persistence();
    let status = s.jobs.iter().find(|j| j.id == job).unwrap().to_json();
    assert_eq!(status["finished"], json!(true), "{status}");
    assert!(!status["result"]["error"].is_string(), "{status}");
    let first = dest.join("take.mov");
    let second = dest.join("take 2.mov");
    assert!(first.is_file() && second.is_file());
    let path_of = |item| match &s.project.item(item).unwrap().as_media().unwrap().media {
        assembly_project::MediaRef::File { path } => path.clone(),
        _ => panic!("expected file media"),
    };
    assert_eq!(path_of(items[0]), first.to_string_lossy());
    assert_eq!(path_of(items[1]), second.to_string_lossy());
    assert_eq!(std::fs::read(&a).unwrap(), a_bytes);
    assert_eq!(std::fs::read(&b).unwrap(), b_bytes);
    std::fs::remove_dir_all(&root).unwrap();
}

/// Measure: Program-monitor playback cost of 4K H.264 with and without proxies (sequential frames
/// at ½ resolution). Run with `RAYON_NUM_THREADS=1` so wall time ≈ CPU time:
/// `cargo test --release -p assembly-engine proxy_playback_perf_4k -- --ignored --nocapture`.
#[test]
#[ignore = "benchmark: 4K fixture via ffmpeg"]
fn proxy_playback_perf_4k() {
    let Some(ffmpeg) = assembly_testkit::oracle::ffmpeg_or_skip("proxy_playback_perf_4k") else { return };
    let out = assembly_testkit::fixtures_dir("proxies").join("uhd_h264.mp4");
    let src = assembly_testkit::fixtures::generate(&out, |tmp| {
        std::process::Command::new(&ffmpeg)
            .args([
                "-y",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=3840x2160:rate=24:duration=2",
                "-c:v",
                "libx264",
                "-preset",
                "fast",
                "-pix_fmt",
                "yuv420p",
                "-g",
                "48",
            ])
            .arg(tmp)
            .status()
            .is_ok_and(|s| s.success())
    })
    .expect("fixture");
    let dir = tmp_dir("proxy-perf");
    let media = dir.join("uhd.mp4");
    std::fs::copy(&src, &media).unwrap();
    let (mut s, items, _) = session_with(&[&media]);
    let n = 24;
    // (decode ms/frame as the GPU playback path pays it, CPU composite ms/frame at ½ and ¼)
    let measure = |s: &mut Session| {
        let rate = s.sequence_rate();
        let src = s.source(items[0]).unwrap();
        let _ = src.video_frame(assembly_media::FrameRequest { time: rate.tick_of(0), scale: 0.5 });
        let t0 = std::time::Instant::now();
        for f in 1..n {
            let _ = src.video_frame(assembly_media::FrameRequest { time: rate.tick_of(f), scale: 0.5 }).unwrap();
        }
        let decode = t0.elapsed().as_secs_f64() * 1000.0 / (n - 1) as f64;
        let mut comp = [0.0; 2];
        for (k, scale) in [0.5f32, 0.25].into_iter().enumerate() {
            s.media.clear();
            frame_rgba(s, 0, scale);
            let t0 = std::time::Instant::now();
            for f in 1..n {
                frame_rgba(s, f, scale);
            }
            comp[k] = t0.elapsed().as_secs_f64() * 1000.0 / (n - 1) as f64;
        }
        (decode, comp[0], comp[1])
    };
    let full = measure(&mut s);
    eprintln!("4K H.264, full res: decode {:.1} ms/frame; CPU composite {:.1} ms/frame at 1/2, {:.1} at 1/4", full.0, full.1, full.2);
    for preset in ["prores_proxy_quarter", "h264_quarter"] {
        let t0 = std::time::Instant::now();
        s.execute("media.createProxies", json!({"items": [items[0].0], "preset": preset, "wait": true})).unwrap();
        let make = t0.elapsed().as_secs_f64();
        s.execute("media.toggleProxies", json!({"enabled": true})).unwrap();
        let px = measure(&mut s);
        s.execute("media.toggleProxies", json!({"enabled": false})).unwrap();
        eprintln!(
            "{preset} proxy (made in {make:.1}s): decode {:.1} ms/frame ({:.1}x less); CPU composite {:.1} ms/frame at 1/2 ({:.1}x less), {:.1} at 1/4 ({:.1}x less)",
            px.0,
            full.0 / px.0,
            px.1,
            full.1 / px.1,
            px.2,
            full.2 / px.2
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Render previews are cached by content and reused whether proxies are on or off, so they are
/// always rendered from full-resolution media (like export).
#[test]
fn render_previews_ignore_proxies() {
    let root = tmp_dir("proxy-previews");
    let a = root.join("a.mov");
    make_movie(&a, DemoScene::Aurora, W, H, 12);
    let other = root.join("other.mp4");
    make_movie(&other, DemoScene::Plasma, W / 4, H / 4, 12);
    let (mut s, items, _) = session_with(&[&a]);
    add_effects(&mut s);
    let full = frame_rgba(&mut s, 4, 1.0);
    s.execute("media.attachProxies", json!({"item": items[0].0, "path": other.to_string_lossy()})).unwrap();
    s.execute("media.toggleProxies", json!({"enabled": true})).unwrap();
    s.execute("sequence.renderInToOut", json!({"wait": true})).unwrap();
    let seq = s.state.active_sequence.unwrap();
    let f = s.previews.frame(&s.media, &s.project, seq, 4, 1.0).expect("frame 4 has a preview");
    let q = psnr(&f.to_rgba8(), &full.2);
    assert!(q > 30.0, "preview rendered from full-resolution media, not the (different) proxy: {q:.1} dB");
    let _ = std::fs::remove_dir_all(&root);
}

/// PRJ-022: Create Proxies with a custom frame width (never upscaled) and a burned-in "Proxy"
/// watermark; a bad width is refused.
#[test]
fn proxy_custom_width_and_watermark() {
    let root = tmp_dir("proxy-custom");
    let a = root.join("a.mov");
    make_movie(&a, DemoScene::OceanSunset, W, H, 4);
    let mut outs = Vec::new();
    for (width, watermark) in [(96, false), (96, true), (4000, false)] {
        let (mut s, items, _) = session_with(&[&a]);
        let r = s
            .execute("media.createProxies", json!({"items": [items[0].0], "preset": "prores_proxy_half", "width": width, "watermark": watermark, "wait": true}))
            .unwrap();
        let out = r["outputs"][0]["path"].as_str().unwrap().to_string();
        let bytes: std::sync::Arc<[u8]> = std::fs::read(&out).unwrap().into();
        let src = assembly_codecs::open_bytes("p.mov", bytes.clone()).unwrap();
        assert_eq!(src.info().video.as_ref().unwrap().width, (width as u32).min(W), "width {width}");
        outs.push(bytes);
        let _ = std::fs::remove_file(&out);
        if width == 96 && !watermark {
            assert!(s.execute("media.createProxies", json!({"items": [items[0].0], "width": 0})).is_err());
        }
    }
    assert_ne!(outs[0], outs[1], "the watermark changes the picture");
    let _ = std::fs::remove_dir_all(&root);
}

/// PRJ-022: Create Proxies ▸ Save Preset keeps a named format/size + width + watermark in the
/// preferences; same name replaces; delete removes; hostile params are refused.
#[test]
fn user_proxy_presets_save_replace_delete() {
    let mut s = Session::default();
    s.execute("media.saveProxyPreset", json!({"name": "Half DNx 1280", "preset": "dnxhr_lb_half", "width": 1280, "watermark": true})).unwrap();
    let u = &s.prefs.proxy_presets;
    assert_eq!(u.len(), 1);
    assert_eq!((u[0].preset.as_str(), u[0].width, u[0].watermark), ("dnxhr_lb_half", Some(1280), true));
    s.execute("media.saveProxyPreset", json!({"name": "Half DNx 1280", "preset": "h264_half"})).unwrap();
    assert_eq!((s.prefs.proxy_presets.len(), s.prefs.proxy_presets[0].preset.as_str(), s.prefs.proxy_presets[0].width), (1, "h264_half", None));
    // preferences round-trip
    let back: crate::autosave::Preferences = serde_json::from_value(serde_json::to_value(&s.prefs).unwrap()).unwrap();
    assert_eq!(back.proxy_presets, s.prefs.proxy_presets);
    for bad in [
        json!({"name": " ", "preset": "h264_half"}),
        json!({"name": "x", "preset": "prores_hq"}),
        json!({"name": "x", "width": 9}),
        json!({"name": "x", "preset": "nope"}),
    ] {
        assert!(s.execute("media.saveProxyPreset", bad.clone()).is_err(), "{bad}");
    }
    s.execute("media.deleteProxyPreset", json!({"name": "Half DNx 1280"})).unwrap();
    assert!(s.prefs.proxy_presets.is_empty());
    assert!(s.execute("media.deleteProxyPreset", json!({"name": "Half DNx 1280"})).is_err());
}

/// Proxies are encoded by our encoders: the same proxy file on every machine.
#[test]
fn proxies_keep_our_encoders() {
    let root = tmp_dir("proxy-hw");
    let a = root.join("a.mov");
    make_movie(&a, DemoScene::OceanSunset, W, H, 6);
    let (mut s, items, _) = session_with(&[&a]);
    crate::media_test_util::hardware_encoding_requests("");
    let r = s.execute("media.createProxies", json!({"items": [items[0].0], "preset": "prores_proxy_half", "wait": true})).unwrap();
    let out = r["outputs"][0]["path"].as_str().unwrap().to_string();
    assert_eq!(crate::media_test_util::hardware_encoding_requests(&root.join("Proxies").to_string_lossy()), vec![false], "{out}");
    let _ = std::fs::remove_dir_all(&root);
}

/// A half-size proxy shows the same framing as its original on every preview path (the CPU
/// reference, the GPU playback plan, the Source monitor) at full and reduced playback resolution,
/// and an export with Use Proxies matches the full-resolution export: the proxy is scaled back to
/// the original's frame size, never shown 2x zoomed (EP11: a 1080p proxy on 4K media).
#[test]
fn half_size_proxy_keeps_the_original_framing() {
    let root = tmp_dir("proxy-framing");
    let a = root.join("a.mp4");
    make_movie(&a, DemoScene::OceanSunset, 2 * W, 2 * H, 6);
    let half = root.join("a_half.mp4");
    make_movie(&half, DemoScene::OceanSunset, W, H, 6);
    let (mut s, items, seq) = session_with(&[&a]);
    let program = |s: &mut Session, scale: f32| frame_rgba(s, 3, scale);
    let planned = |s: &mut Session, scale: f32| {
        let t = s.sequence_rate().tick_of(3);
        let provider = s.media.provider(s.project.clone(), s.services.clone());
        let opts = assembly_render::RenderOptions { scale, captions: true, ..Default::default() };
        let plan = assembly_render::plan::plan_frame(&s.project, seq, t, opts, &provider);
        let img = assembly_render::plan::execute_cpu(&plan);
        (img.w, img.h, img.over_black_rgba8())
    };
    let source = |s: &mut Session, scale: f32| {
        let provider = s.media.provider(s.project.clone(), s.services.clone());
        let t = s.sequence_rate().tick_of(3);
        let img = assembly_render::render_item(&s.project, items[0], t, scale, &provider).unwrap();
        (img.w, img.h, img.over_black_rgba8())
    };
    let views: [(&str, &dyn Fn(&mut Session, f32) -> (usize, usize, Vec<u8>)); 3] = [("program", &program), ("plan", &planned), ("source", &source)];
    let mut full = Vec::new();
    for (_, v) in &views {
        for scale in [1.0f32, 0.5] {
            full.push(v(&mut s, scale));
        }
    }
    s.execute("media.attachProxies", json!({"item": items[0].0, "path": half.to_string_lossy()})).unwrap();
    s.execute("media.toggleProxies", json!({"enabled": true})).unwrap();
    let mut k = 0;
    for (name, v) in &views {
        for scale in [1.0f32, 0.5] {
            let px = v(&mut s, scale);
            let f = &full[k];
            k += 1;
            assert_eq!((px.0, px.1), (f.0, f.1), "{name} at {scale}: same output size");
            let q = psnr(&px.2, &f.2);
            eprintln!("{name} at {scale}: proxy vs full {q:.1} dB");
            assert!(q > 28.0, "{name} at {scale}: the half-size proxy shows the original's framing ({q:.1} dB)");
        }
    }
    let mut exported = Vec::new();
    for (name, use_proxies) in [("full", false), ("proxy", true)] {
        s.execute("media.toggleProxies", json!({"enabled": false})).unwrap();
        let png = root.join(format!("{name}.png")).to_string_lossy().into_owned();
        s.execute("file.exportMedia", json!({"path": png, "format": "png", "settings": {"useProxies": use_proxies}, "wait": true})).unwrap();
        exported.push(image::open(root.join(format!("{name}003.png"))).unwrap().to_rgba8());
    }
    let q = psnr(exported[0].as_raw(), exported[1].as_raw());
    eprintln!("export: proxy vs full {q:.1} dB");
    assert!(q > 28.0, "an export with Use Proxies keeps the original's framing ({q:.1} dB)");
    let _ = std::fs::remove_dir_all(&root);
}

/// The EP11 shorts layout: 4K media in a vertical sequence, Motion scaled and moved, cropped,
/// blurred. A half-size proxy shows the same picture on the CPU and GPU paths.
#[test]
fn half_size_proxy_keeps_motion_crop_and_blur_in_a_vertical_sequence() {
    let root = tmp_dir("proxy-vertical");
    let a = root.join("a.mp4");
    make_movie(&a, DemoScene::OceanSunset, 2 * W, 2 * H, 6);
    let half = root.join("a_half.mp4");
    make_movie(&half, DemoScene::OceanSunset, W, H, 6);
    let (mut s, items, seq) = session_with(&[&a]);
    let mut p = (*s.project).clone();
    let q = p.sequence_mut(seq).unwrap();
    (q.settings.width, q.settings.height) = (H, W);
    for (k, it) in q.video_tracks[0].items.iter_mut().enumerate() {
        let m = it.effect_mut("motion").unwrap();
        m.params.get_mut("position").unwrap().value = ParamValue::Vec2(assembly_geom::Vec2::new(H as f64 / 2.0 + 10.0, W as f64 / 2.0 - 20.0));
        m.params.get_mut("scale").unwrap().value = ParamValue::Float(if k == 0 { 150.0 } else { 60.0 });
        for (id, sets) in [("crop", &[("left", 20.0), ("top", 10.0), ("right", 15.0)][..]), ("gaussian_blur", &[("blurriness", 6.0)][..])] {
            let mut fx = find_effect(id).unwrap().instance();
            for (name, v) in sets {
                fx.params.get_mut(*name).unwrap().value = ParamValue::Float(*v);
            }
            it.effects.push(fx);
        }
    }
    s.project = std::sync::Arc::new(p);
    let planned = |s: &mut Session, scale: f32| {
        let t = s.sequence_rate().tick_of(3);
        let provider = s.media.provider(s.project.clone(), s.services.clone());
        let opts = assembly_render::RenderOptions { scale, captions: true, ..Default::default() };
        let img = assembly_render::plan::execute_cpu(&assembly_render::plan::plan_frame(&s.project, seq, t, opts, &provider));
        (img.w, img.h, img.over_black_rgba8())
    };
    let full: Vec<_> = [1.0f32, 0.5].iter().flat_map(|&k| [frame_rgba(&mut s, 3, k), planned(&mut s, k)]).collect();
    s.execute("media.attachProxies", json!({"item": items[0].0, "path": half.to_string_lossy()})).unwrap();
    s.execute("media.toggleProxies", json!({"enabled": true})).unwrap();
    let px: Vec<_> = [1.0f32, 0.5].iter().flat_map(|&k| [frame_rgba(&mut s, 3, k), planned(&mut s, k)]).collect();
    for (i, (a, b)) in full.iter().zip(&px).enumerate() {
        assert_eq!((a.0, a.1), (b.0, b.1));
        let q = psnr(&a.2, &b.2);
        eprintln!("view {i}: proxy vs full {q:.1} dB");
        assert!(q > 28.0, "view {i}: the proxy keeps the framing ({q:.1} dB)");
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// Smart import, Always: every imported video gets a half-size proxy in the background; when it is
/// done it is attached and proxies are turned on; an export still renders the originals.
#[test]
fn smart_import_always_makes_attaches_and_uses_proxies() {
    let root = tmp_dir("smart-always");
    let a = root.join("a.mov");
    make_movie(&a, DemoScene::Aurora, W, H, 6);
    let mut s = Session::default();
    assert_eq!(s.prefs.media.proxy_mode, "off", "Off by default: proxies are never automatic");
    s.execute("prefs.set", json!({"key": "media.proxyMode", "value": "always"})).unwrap();
    assert!(s.execute("prefs.set", json!({"key": "media.proxyMode", "value": "sometimes"})).is_err(), "only auto / always / off");
    let r = s.execute("file.import", json!({"paths": [a.to_string_lossy()]})).unwrap();
    let item = assembly_project::ItemId(r["items"][0].as_u64().unwrap());
    assert_eq!(r["proxies"]["mode"], json!("always"), "{r}");
    assert_eq!(r["proxies"]["outputs"][0]["checkFirst"], json!(false));
    let job = r["proxies"]["job"].as_u64().unwrap();
    assert!(crate::proxies::proxy_progress(&s, item).is_some() || s.jobs.iter().any(|j| j.id == job), "the item shows the job");
    // wait for the background job, then let the session apply it
    for _ in 0..600 {
        if s.jobs.iter().find(|j| j.id == job).is_some_and(|j| j.progress.finished.load(std::sync::atomic::Ordering::Relaxed)) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    crate::proxies::poll(&mut s);
    let m = s.project.item(item).unwrap().as_media().unwrap().clone();
    let Some(assembly_project::MediaRef::File { path }) = m.proxy else { panic!("proxy attached: {:?}", s.execute("jobs.list", json!({}))) };
    assert!(path.ends_with("Proxies/a_Proxy.mov"), "{path}");
    let entry = s.media.open_file(&path, &*s.services).unwrap();
    assert!(entry.info().video.as_ref().unwrap().codec.contains("ProRes"), "intra-only proxy: {:?}", entry.info().video);
    let proxy = s.media.open_file(&path, &*s.services).unwrap();
    assert_eq!(proxy.info().video.as_ref().unwrap().width, W / 2, "half size");
    assert!(s.prefs.media.enable_proxies && s.media.use_proxies(), "switched to proxies");
    assert_eq!(crate::proxies::proxy_progress(&s, item), None);
    let _ = std::fs::remove_dir_all(&root);
}

/// Smart import, Auto: footage up to 1080p30 is never checked; heavier footage is checked in the
/// background and gets no proxy when it decodes fast enough; Off does nothing.
#[test]
fn smart_import_auto_checks_heavy_footage_and_off_does_nothing() {
    let root = tmp_dir("smart-auto");
    let small = root.join("small.mov");
    make_movie(&small, DemoScene::Aurora, W, H, 6);
    let big = root.join("big.mov");
    make_movie(&big, DemoScene::Aurora, 2560, 1440, 4);
    let mut s = Session::default();
    s.execute("prefs.set", json!({"key": "media.proxyMode", "value": "auto"})).unwrap();
    let r = s.execute("file.import", json!({"paths": [small.to_string_lossy()]})).unwrap();
    assert!(r.get("proxies").is_none() && s.jobs.is_empty(), "light footage is left alone: {r}");
    let r = s.execute("file.import", json!({"paths": [big.to_string_lossy()]})).unwrap();
    assert_eq!(r["proxies"]["outputs"][0]["checkFirst"], json!(true), "{r}");
    let job = r["proxies"]["job"].as_u64().unwrap();
    let src = s.media.open_file(&big.to_string_lossy(), &*s.services).unwrap();
    let probe = crate::proxies::probe_playback(&src).unwrap();
    eprintln!("1440p ProRes: {probe:?}");
    for _ in 0..600 {
        if s.jobs.iter().find(|j| j.id == job).is_some_and(|j| j.progress.finished.load(std::sync::atomic::Ordering::Relaxed)) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    crate::proxies::poll(&mut s);
    let item = assembly_project::ItemId(r["items"][0].as_u64().unwrap());
    let status = s.jobs.iter().find(|j| j.id == job).unwrap().progress.status.lock().unwrap().clone();
    if probe.smooth {
        assert!(status.contains("plays smoothly"), "{status}");
        assert!(s.project.item(item).unwrap().as_media().unwrap().proxy.is_none(), "no proxy for smooth footage");
    } else {
        assert!(status.contains("needs a proxy"), "{status}");
    }
    s.execute("prefs.set", json!({"key": "media.proxyMode", "value": "off"})).unwrap();
    let again = root.join("again.mov");
    std::fs::copy(&big, &again).unwrap();
    let r = s.execute("file.import", json!({"paths": [again.to_string_lossy()]})).unwrap();
    assert!(r.get("proxies").is_none(), "Off: {r}");
    let _ = std::fs::remove_dir_all(&root);
}

/// Chat's heavy-footage rule (product decision, 2026-11-28): 4K AV1, or 4K HEVC that is HDR or 10-bit, with no proxy,
/// is listed; 1080p HEVC HDR, 4K H.264, a clip with a proxy and an offline clip are not. Temp files only (the clip info is rewritten in memory).
#[test]
fn heavy_footage_lists_4k_hevc_hdr_and_av1_without_proxies() {
    let root = tmp_dir("proxy-heavy");
    let paths: Vec<_> = (0..6).map(|i| root.join(format!("c{i}.mov"))).collect();
    for p in &paths {
        make_movie(p, DemoScene::OceanSunset, 64, 36, 4);
    }
    let refs: Vec<&std::path::Path> = paths.iter().map(|p| p.as_path()).collect();
    let (mut s, items, _) = session_with(&refs);
    assert!(crate::proxies::heavy_footage(&s).is_empty(), "small ProRes test movies are not heavy");
    let mut p = (*s.project).clone();
    let looks: [(u32, u32, &str, &str, bool); 6] = [
        (2160, 3840, "HEVC", "", true), // vertical 4K HLG phone video
        (3840, 2160, "AV1 (Main Profile)", "YUV 4:2:0 8-bit", false),
        (1920, 1080, "HEVC", "", true), // HDR, but not 4K
        (3840, 2160, "H.264 High", "YUV 4:2:0 8-bit", false),
        (3840, 2160, "HEVC", "YUV 4:2:0 10-bit", false), // gets a proxy below
        (3840, 2160, "HEVC", "YUV 4:2:0 10-bit", false), // made offline below
    ];
    for (i, (w, h, codec, px, hlg)) in looks.iter().enumerate() {
        let m = p.item_mut(items[i]).and_then(|it| it.as_media_mut()).unwrap();
        let v = m.info.video.as_mut().unwrap();
        (v.width, v.height, v.codec, v.pixel_format) = (*w, *h, codec.to_string(), px.to_string());
        if *hlg {
            v.color.transfer = assembly_color::Transfer::Hlg;
        }
    }
    p.item_mut(items[4]).and_then(|it| it.as_media_mut()).unwrap().proxy = Some(assembly_project::MediaRef::File { path: paths[0].to_string_lossy().into() });
    p.item_mut(items[5]).and_then(|it| it.as_media_mut()).unwrap().offline = true;
    s.project = std::sync::Arc::new(p);
    let heavy = crate::proxies::heavy_footage(&s);
    let got: Vec<(u64, &str)> = heavy.iter().map(|h| (h["item"].as_u64().unwrap(), h["format"].as_str().unwrap())).collect();
    assert_eq!(got, vec![(items[0].0, "4K HEVC HDR"), (items[1].0, "4K AV1")], "{heavy:?}");
    let _ = std::fs::remove_dir_all(&root);
}
