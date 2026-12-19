//! M6.5 export parity through engine commands: every built-in preset exports the demo sequence
//! and ffprobe (an external test oracle only) confirms codec / size / rate / bitrate; the user
//! preset library; the export queue (order, cancel, retry, several sequences and ranges); Quick
//! Export; ranges and caption sidecars.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::Session;

/// A scratch directory under the workspace `target/`, removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let d = assembly_testkit::workspace_root().join("target").join("export-tests").join(format!("engine-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Scratch(d)
    }
    fn path(&self, name: &str) -> String {
        self.0.join(name).to_string_lossy().to_string()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn demo() -> Session {
    let mut s = Session::default();
    s.open_test_fixture().unwrap();
    s
}

fn probe(path: &str) -> Option<Value> {
    let ffprobe = assembly_testkit::ffprobe_or_skip("export presets")?;
    let out = std::process::Command::new(ffprobe).args(["-v", "error", "-of", "json", "-show_format", "-show_streams", path]).output().unwrap();
    assert!(out.status.success(), "{path}: {}", String::from_utf8_lossy(&out.stderr));
    Some(serde_json::from_slice(&out.stdout).unwrap())
}

fn stream<'a>(j: &'a Value, kind: &str) -> Option<&'a Value> {
    j["streams"].as_array().unwrap().iter().find(|s| s["codec_type"] == kind)
}

fn num(v: &Value) -> f64 {
    v.as_str().and_then(|s| s.parse().ok()).or_else(|| v.as_f64()).unwrap_or(f64::NAN)
}

fn files_in(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
    v.sort();
    v
}

/// Every built-in preset: a quarter second of the demo sequence (seven frames at 23.976) exported
/// with `file.exportMedia {preset}`; ffprobe checks container, codec, profile, frame size, frame
/// rate and audio format, and the data rate where the codec fixes it.
#[test]
fn every_builtin_preset_exports_and_ffprobe_confirms() {
    let mut s = demo();
    let presets = s.execute("export.presets.list", json!({})).unwrap()["presets"].as_array().unwrap().clone();
    assert!(presets.len() >= 24);
    let dir = Scratch::new("presets");
    for pr in &presets {
        let name = pr["name"].as_str().unwrap();
        let sub = dir.0.join(format!("p{}", assembly_export::presets::preset_key(name)));
        std::fs::create_dir_all(&sub).unwrap();
        let path = sub.join("Demo").to_string_lossy().to_string();
        let params = json!({"preset": name, "path": path, "range": "custom", "startSeconds": 1.0, "endSeconds": 1.25, "wait": true});
        let frames = s.execute("export.resolve", params.clone()).unwrap()["frames"].as_u64().unwrap();
        let r = s.execute("file.exportMedia", params).unwrap_or_else(|e| panic!("{name}: {e}"));
        let out = r["path"].as_str().unwrap().to_string();
        let settings = s.execute("export.presets.get", json!({"name": name})).unwrap()["settings"].clone();
        let fmt = settings["format"].as_str().unwrap().to_string();
        let (w, h) = match settings["frameSize"].as_array() {
            Some(a) => (a[0].as_u64().unwrap(), a[1].as_u64().unwrap()),
            None => (1920, 1080),
        };
        if matches!(fmt.as_str(), "png" | "tiff" | "bmp" | "jpg" | "dpx" | "tga") {
            let files = files_in(&sub);
            let ext = Path::new(&out).extension().unwrap().to_string_lossy().to_string();
            assert_eq!(frames, 7, "frames 23..=29 at 23.976 fps");
            let want: Vec<String> = (0..frames).map(|i| format!("Demo{i:03}.{ext}")).collect();
            assert_eq!(files, want, "{name}");
            if let Some(j) = probe(&sub.join(&want[0]).to_string_lossy()) {
                let v = stream(&j, "video").unwrap();
                let codec = match fmt.as_str() {
                    "png" => "png",
                    "tiff" => "tiff",
                    "jpg" => "mjpeg",
                    "dpx" => "dpx",
                    "tga" => "targa",
                    _ => "bmp",
                };
                assert_eq!(v["codec_name"], codec, "{name}");
                assert_eq!((v["width"].as_u64().unwrap(), v["height"].as_u64().unwrap()), (w, h), "{name}");
            }
            continue;
        }
        assert!(Path::new(&out).exists(), "{name}: {out}");
        let Some(j) = probe(&out) else { continue };
        let fmt_name = j["format"]["format_name"].as_str().unwrap();
        match fmt.as_str() {
            "wav" | "aiff" => {
                let a = stream(&j, "audio").unwrap();
                let bits = settings["audio"]["bits"].as_u64().unwrap();
                let codec = match (fmt.as_str(), bits) {
                    ("wav", 24) => "pcm_s24le",
                    ("wav", _) => "pcm_s16le",
                    (_, 24) => "pcm_s24be",
                    _ => "pcm_s16be",
                };
                assert_eq!(a["codec_name"], codec, "{name}");
                assert_eq!(a["sample_rate"], "48000", "{name}");
                assert_eq!(a["channels"], 2, "{name}");
                assert!((num(&j["format"]["duration"]) - 0.25).abs() < 0.01, "{name}: {}", j["format"]["duration"]);
                continue;
            }
            "aac" => {
                assert!(fmt_name.contains("mp4"), "{name}: {fmt_name}");
                assert!(out.ends_with(".m4a"), "{name}: {out}");
                assert!(stream(&j, "video").is_none(), "{name}: audio only");
                let a = stream(&j, "audio").unwrap();
                assert_eq!((a["codec_name"].as_str(), a["sample_rate"].as_str(), a["channels"].as_u64()), (Some("aac"), Some("48000"), Some(2)), "{name}");
                assert!((num(&j["format"]["duration"]) - 0.25).abs() < 0.03, "{name}: {}", j["format"]["duration"]);
                continue;
            }
            "gif" => {
                let v = stream(&j, "video").unwrap();
                assert_eq!(v["codec_name"], "gif");
                assert_eq!((v["width"].as_u64().unwrap(), v["height"].as_u64().unwrap()), (640, 360));
                continue;
            }
            "mxf-opatom" => {
                // Avid style: picture only in Demo.mxf, one mono PCM file per channel
                assert_eq!(fmt_name, "mxf", "{name}");
                assert_eq!(j["streams"].as_array().unwrap().len(), 1, "{name}");
                assert_eq!(stream(&j, "video").unwrap()["codec_name"], "dnxhd", "{name}");
                for k in 1..=2 {
                    let a = probe(&format!("{}_A{k}.mxf", out.trim_end_matches(".mxf"))).unwrap();
                    let a = stream(&a, "audio").unwrap();
                    assert_eq!((a["codec_name"].as_str(), a["channels"].as_u64()), (Some("pcm_s24le"), Some(1)), "{name} A{k}");
                }
                continue;
            }
            _ => {}
        }
        let v = stream(&j, "video").unwrap_or_else(|| panic!("{name}: no video"));
        assert_eq!((v["width"].as_u64().unwrap(), v["height"].as_u64().unwrap()), (w, h), "{name}");
        assert_eq!(v["r_frame_rate"], "24000/1001", "{name}");
        let a = stream(&j, "audio").unwrap_or_else(|| panic!("{name}: no audio"));
        assert_eq!(a["sample_rate"], "48000", "{name}");
        assert_eq!(a["channels"], 2, "{name}");
        let vbr = num(&v["bit_rate"]) / 1e6;
        let px = (w * h) as f64 / (1920.0 * 1080.0) * (24000.0 / 1001.0) / 29.97;
        match fmt.as_str() {
            "h264" => {
                assert!(fmt_name.contains("mp4"), "{name}: {fmt_name}");
                assert_eq!(v["codec_name"], "h264", "{name}");
                assert_eq!(v["profile"], "High", "{name}");
                assert_eq!(a["codec_name"], "aac", "{name}");
                assert!((num(&a["bit_rate"]) / 1000.0 - 320.0).abs() < 80.0, "{name}: AAC {}", a["bit_rate"]);
            }
            "hevc" => {
                assert!(fmt_name.contains("mp4"), "{name}: {fmt_name}");
                assert_eq!((v["codec_name"].as_str(), v["codec_tag_string"].as_str()), (Some("hevc"), Some("hvc1")), "{name}");
                let profile = if settings["hevcProfile"] == "main10" { "Main 10" } else { "Main" };
                assert_eq!(v["profile"], profile, "{name}");
                assert_eq!(a["codec_name"], "aac", "{name}");
            }
            "prores" => {
                assert!(fmt_name.contains("mov"), "{name}: {fmt_name}");
                assert_eq!(v["codec_name"], "prores", "{name}");
                let (profile, mbps) = match settings["proresProfile"].as_str().unwrap() {
                    "proxy" => ("Proxy", 45.0),
                    "lt" => ("LT", 102.0),
                    "standard" => ("Standard", 147.0),
                    _ => ("HQ", 220.0),
                };
                assert_eq!(v["profile"], profile, "{name}");
                assert!(vbr <= mbps * px * 1.5, "{name}: {vbr:.1} Mb/s vs nominal {:.1}", mbps * px);
                assert_eq!(a["codec_name"], "pcm_s24le", "{name}");
            }
            "dnxhr" => {
                assert_eq!(v["codec_name"], "dnxhd", "{name}");
                let p = settings["dnxProfile"].as_str().unwrap().to_ascii_uppercase();
                assert_eq!(v["profile"], format!("DNXHR {p}"), "{name}");
                let mbps = match p.as_str() {
                    "LB" => 45.0,
                    "SQ" => 145.0,
                    _ => 220.0,
                };
                assert!((vbr / (mbps * px) - 1.0).abs() < 0.25, "{name}: {vbr:.1} Mb/s vs nominal {:.1}", mbps * px);
                assert_eq!(a["codec_name"], "pcm_s24le", "{name}");
            }
            "mxf-op1a" => {
                assert_eq!(fmt_name, "mxf", "{name}");
                let codec = match settings["mxfVideoCodec"].as_str().unwrap() {
                    "proRes" => "prores",
                    "h264" => "h264",
                    _ => "dnxhd",
                };
                assert_eq!(v["codec_name"], codec, "{name}");
                assert_eq!(a["codec_name"], "pcm_s24le", "{name}");
            }
            other => panic!("{name}: unexpected format {other}"),
        }
    }
}

/// H.264 bitrate control over three seconds of the demo: the adaptive Match Source preset
/// targets width × height × fps × bpp, the 1080p delivery presets their fixed targets; ffprobe's
/// measured video bitrate stays within the VBR maximum and close to the target.
#[test]
fn h264_presets_hit_their_bitrates() {
    let mut s = demo();
    let dir = Scratch::new("bitrate");
    for (preset, target_kbps, max_kbps) in [
        ("Match Source – Adaptive High Bitrate", 1920.0 * 1080.0 * (24000.0 / 1001.0) * 0.2 / 1000.0, 1.5),
        ("YouTube 1080p Full HD", 16_000.0, 20.0 / 16.0),
        ("Vimeo 1080p Full HD", 18_000.0, 24.0 / 18.0),
    ] {
        let path = dir.path(&format!("{}.mp4", assembly_export::presets::preset_key(preset)));
        s.execute(
            "file.exportMedia",
            json!({"preset": preset, "path": path, "range": "custom", "startSeconds": 0.0, "endSeconds": 3.0, "audio": false, "wait": true}),
        )
        .unwrap();
        let Some(j) = probe(&path) else { return };
        let v = stream(&j, "video").unwrap();
        let kbps = num(&v["bit_rate"]) / 1000.0;
        eprintln!("{preset}: {kbps:.0} kbps (target {target_kbps:.0})");
        assert!(kbps <= target_kbps * max_kbps * 1.1, "{preset}: {kbps:.0} kbps over the maximum");
        assert!(kbps >= target_kbps * 0.5, "{preset}: {kbps:.0} kbps far under the target {target_kbps:.0}");
    }
}

#[test]
fn user_presets_persist_with_favourites_import_and_export() {
    let dir = Scratch::new("library");
    let mut s = demo();
    s.export_presets.set_dir(&dir.0);
    // a custom preset from a built-in plus overrides
    s.execute(
        "export.presets.save",
        json!({"name": "Review 720p", "from": "YouTube 1080p Full HD", "width": 1280, "height": 720, "bitrateKbps": 5000, "description": "client review"}),
    )
    .unwrap();
    let got = s.execute("export.presets.get", json!({"name": "review 720P"})).unwrap();
    assert_eq!(got["builtin"], false);
    assert_eq!(got["settings"]["frameSize"], json!([1280, 720]));
    assert_eq!(got["settings"]["bitrateKbps"], 5000);
    assert!(s.execute("export.presets.save", json!({"name": "YouTube 1080p Full HD"})).is_err(), "built-in names are reserved");
    assert!(s.execute("export.presets.delete", json!({"name": "Apple ProRes 422 HQ"})).is_err(), "built-ins cannot be deleted");
    // favourites
    s.execute("export.presets.favorite", json!({"name": "Apple ProRes 422 HQ"})).unwrap();
    s.execute("export.presets.favorite", json!({"name": "Review 720p", "favorite": true})).unwrap();
    let favs = s.execute("export.presets.list", json!({"favorites": true})).unwrap()["presets"].as_array().unwrap().len();
    assert_eq!(favs, 2);
    let hits = s.execute("export.presets.list", json!({"query": "prores"})).unwrap()["presets"].as_array().unwrap().len();
    assert_eq!(hits, 5, "four QuickTime ProRes presets and MXF OP1a ProRes 422 HQ");
    // persisted: a fresh session with the same data directory sees both
    let mut s2 = demo();
    s2.export_presets.set_dir(&dir.0);
    assert!(s2.export_presets.find("Review 720p").is_some());
    assert!(s2.export_presets.is_favorite("Apple ProRes 422 HQ"));
    // export → delete → import
    let file = dir.path("mine.json");
    s2.execute("export.presets.export", json!({"path": file, "names": ["Review 720p"]})).unwrap();
    s2.execute("export.presets.delete", json!({"name": "Review 720p"})).unwrap();
    assert!(s2.export_presets.find("Review 720p").is_none());
    let imp = s2.execute("export.presets.import", json!({"path": file})).unwrap();
    assert_eq!(imp["imported"], json!(["Review 720p"]));
    // and it exports
    let out = dir.path("review.mp4");
    s2.execute("file.exportMedia", json!({"preset": "Review 720p", "path": out, "range": "custom", "startSeconds": 0, "endSeconds": 0.25, "wait": true}))
        .unwrap();
    if let Some(j) = probe(&out) {
        assert_eq!(stream(&j, "video").unwrap()["width"], 1280);
    }
    assert!(s2.execute("export.presets.import", json!({"path": dir.path("missing.json")})).is_err());
}

#[test]
fn unreadable_export_preset_library_stays_unchanged_until_reloaded() {
    for (case, bytes) in [
        ("malformed", b"{broken".to_vec()),
        ("newer", json!({"format": "assembly.export-presets", "version": 2, "presets": [], "favorites": []}).to_string().into_bytes()),
    ] {
        let dir = Scratch::new(&format!("preset-load-{case}"));
        let seed_dir = dir.0.join("seed");
        let blocked_dir = dir.0.join("blocked");
        std::fs::create_dir_all(&blocked_dir).unwrap();
        let blocked_file = blocked_dir.join("export-presets.json");
        std::fs::write(&blocked_file, &bytes).unwrap();
        let mut s = demo();
        s.export_presets.set_dir(&seed_dir);
        s.execute("export.presets.save", json!({"name": "Seed"})).unwrap();
        s.execute("export.presets.favorite", json!({"name": "Seed", "favorite": true})).unwrap();
        let prior_users = serde_json::to_value(&s.export_presets.user).unwrap();
        let prior_favorites = s.export_presets.favorites.clone();
        s.export_presets.set_dir(&blocked_dir);
        for (command, params) in [
            ("export.presets.save", json!({"name": "New"})),
            ("export.presets.delete", json!({"name": "Seed"})),
            ("export.presets.favorite", json!({"name": "Seed", "favorite": false})),
            ("export.presets.import", json!({"path": seed_dir.join("export-presets.json")})),
        ] {
            let error = s.execute(command, params).unwrap_err().to_string();
            assert!(error.contains("export-presets.json"), "{command}: {error}");
            assert_eq!(std::fs::read(&blocked_file).unwrap(), bytes, "{command} replaced the unsupported library");
            assert_eq!(serde_json::to_value(&s.export_presets.user).unwrap(), prior_users, "{command} changed users");
            assert_eq!(s.export_presets.favorites, prior_favorites, "{command} changed favorites");
        }

        std::fs::write(&blocked_file, json!({"format": "assembly.export-presets", "version": 1, "presets": [], "favorites": []}).to_string()).unwrap();
        s.export_presets.set_dir(&blocked_dir);
        assert!(s.export_presets.user.is_empty());
        assert!(s.export_presets.favorites.is_empty());
        s.execute("export.presets.save", json!({"name": "New"})).unwrap();
        assert!(s.export_presets.find("New").is_some());
        assert_ne!(std::fs::read(&blocked_file).unwrap(), bytes);
    }
}

#[test]
fn export_preset_library_read_error_blocks_writes_until_missing_path_is_reloaded() {
    let dir = Scratch::new("preset-load-io-error");
    let library = dir.0.join("export-presets.json");
    std::fs::create_dir_all(library.join("keep")).unwrap();
    let mut s = demo();
    s.export_presets.set_dir(&dir.0);
    let error = s.execute("export.presets.save", json!({"name": "New"})).unwrap_err().to_string();
    assert!(error.contains("export-presets.json"), "{error}");
    assert!(s.export_presets.user.is_empty());
    assert!(library.join("keep").is_dir());

    std::fs::remove_dir_all(&library).unwrap();
    s.export_presets.set_dir(&dir.0);
    s.execute("export.presets.save", json!({"name": "New"})).unwrap();
    assert!(library.is_file());
}

#[test]
fn imported_presets_restore_favorites_without_changing_unrelated_choices() {
    let source_dir = Scratch::new("preset-transfer-source");
    let dest_dir = Scratch::new("preset-transfer-destination");
    let mut source = demo();
    source.execute("export.presets.save", json!({"name": "Review 720p"})).unwrap();
    source.execute("export.presets.save", json!({"name": "Other review"})).unwrap();
    for name in ["Review 720p", "Apple ProRes 422 HQ"] {
        source.execute("export.presets.favorite", json!({"name": name, "favorite": true})).unwrap();
    }
    let file = source_dir.path("transfer.json");
    source.execute("export.presets.export", json!({"path": file, "names": ["Review 720p", "Other review", "Apple ProRes 422 HQ"]})).unwrap();
    let mut data: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    data["favorites"].as_array_mut().unwrap().extend([json!("REVIEW-720P"), json!("Unknown")]);
    std::fs::write(&file, serde_json::to_vec(&data).unwrap()).unwrap();

    let mut target = demo();
    target.export_presets.set_dir(&dest_dir.0);
    target.execute("export.presets.favorite", json!({"name": "YouTube 1080p Full HD", "favorite": true})).unwrap();
    for _ in 0..2 {
        target.execute("export.presets.import", json!({"path": file})).unwrap();
        assert!(target.export_presets.is_favorite("Review 720p"));
        assert!(target.export_presets.is_favorite("Apple ProRes 422 HQ (imported)"));
        assert!(target.export_presets.is_favorite("YouTube 1080p Full HD"));
        assert!(!target.export_presets.is_favorite("Apple ProRes 422 HQ"));
        assert!(!target.export_presets.is_favorite("Other review"));
        assert!(!target.export_presets.is_favorite("Unknown"));
        assert_eq!(target.export_presets.favorites.len(), 3);
    }
    let mut reopened = demo();
    reopened.export_presets.set_dir(&dest_dir.0);
    assert_eq!(reopened.export_presets.favorites, target.export_presets.favorites);
    assert!(reopened.export_presets.find("Review 720p").is_some());
    assert!(reopened.export_presets.find("Apple ProRes 422 HQ (imported)").is_some());
}

#[test]
fn failed_preset_writes_leave_memory_and_disk_unchanged_until_retry() {
    for (operation, command, params) in [
        ("save", "export.presets.save", json!({"name": "New"})),
        ("save-overwrite", "export.presets.save", json!({"name": "Seed", "description": "Updated"})),
        ("delete", "export.presets.delete", json!({"name": "Seed"})),
        ("favorite", "export.presets.favorite", json!({"name": "Seed", "favorite": false})),
        ("import", "export.presets.import", json!({"path": ""})),
    ] {
        let dir = Scratch::new(&format!("preset-write-{operation}"));
        let library = dir.0.join("export-presets.json");
        let backup = dir.0.join("before.json");
        let incoming = dir.0.join("incoming.json");
        let mut s = demo();
        s.export_presets.set_dir(&dir.0);
        s.execute("export.presets.save", json!({"name": "Seed"})).unwrap();
        s.execute("export.presets.favorite", json!({"name": "Seed", "favorite": true})).unwrap();
        s.execute("export.presets.favorite", json!({"name": "Apple ProRes 422 HQ", "favorite": true})).unwrap();
        let mut imported = s.export_presets.user[0].clone();
        imported.description = "Imported replacement".into();
        let mut second = imported.clone();
        second.name = "Imported".into();
        std::fs::write(
            &incoming,
            json!({"format": "assembly.export-presets", "version": 1, "presets": [imported, second], "favorites": ["Imported"]}).to_string(),
        )
        .unwrap();
        let before_users = serde_json::to_value(&s.export_presets.user).unwrap();
        let before_favorites = s.export_presets.favorites.clone();
        let before_disk = std::fs::read(&library).unwrap();

        std::fs::rename(&library, &backup).unwrap();
        std::fs::create_dir(&library).unwrap();
        let sentinel = library.join("keep");
        std::fs::write(&sentinel, b"existing data").unwrap();
        let params = if operation == "import" { json!({"path": incoming}) } else { params };
        assert!(s.execute(command, params.clone()).is_err(), "{operation} must report the failed write");
        assert_eq!(serde_json::to_value(&s.export_presets.user).unwrap(), before_users, "{operation} users");
        assert_eq!(s.export_presets.favorites, before_favorites, "{operation} favorites");
        assert_eq!(std::fs::read(&backup).unwrap(), before_disk, "{operation} previous library");
        assert_eq!(std::fs::read(&sentinel).unwrap(), b"existing data", "{operation} disk target");

        std::fs::remove_dir_all(&library).unwrap();
        std::fs::rename(&backup, &library).unwrap();
        s.execute(command, params).unwrap();
        let persisted: Value = serde_json::from_slice(&std::fs::read(&library).unwrap()).unwrap();
        assert_eq!(persisted["presets"], serde_json::to_value(&s.export_presets.user).unwrap(), "{operation} retry users");
        assert_eq!(persisted["favorites"], json!(s.export_presets.favorites), "{operation} retry favorites");
        assert!(persisted["presets"] != before_users || persisted["favorites"] != json!(before_favorites), "{operation} retry changed state");
        if operation == "import" {
            assert!(s.export_presets.is_favorite("Imported"));
        }
    }
}

#[test]
fn export_frame_rate_rejects_invalid_inputs_before_output() {
    use crate::export_tools::parse_rate;
    use assembly_time::FrameRate;

    for rate in ["-9223372036854775808/1", "1/-9223372036854775808", "0/1", "1/0", "-24/1", "24/-1", "1001/1", "0.0001"] {
        assert_eq!(parse_rate(&json!(rate)), None, "{rate}");
    }
    assert_eq!(parse_rate(&json!("30000/1001")), Some(FrameRate::FPS_29_97));
    assert_eq!(parse_rate(&json!("24/1")), Some(FrameRate::FPS_24));

    let dir = Scratch::new("bad-frame-rate");
    let path = dir.path("unwritten.mp4");
    let mut s = demo();
    for rate in ["-9223372036854775808/1", "0/1", "-24/1", "1001/1", "0.0001"] {
        assert!(s.execute("file.exportMedia", json!({"path": path, "fps": rate, "wait": true})).is_err(), "{rate}");
        assert!(!Path::new(&path).exists(), "{rate} created output");
    }
}

fn queue(s: &mut Session) -> Vec<Value> {
    s.execute("export.queue.list", json!({})).unwrap()["items"].as_array().unwrap().clone()
}

#[test]
fn queue_move_clamps_extreme_offsets_without_losing_items() {
    let mut s = demo();
    let dir = Scratch::new("queue-move-extremes");
    let mut ids = Vec::new();
    for name in ["a", "b", "c", "d"] {
        let added = s.execute("export.queue.add", json!({"path": dir.path(&format!("{name}.mp4"))})).unwrap();
        ids.push(added["added"][0].as_u64().unwrap());
    }
    let order = |s: &mut Session| -> Vec<u64> { queue(s).iter().map(|item| item["id"].as_u64().unwrap()).collect() };
    assert_eq!(order(&mut s), ids);

    s.execute("export.queue.move", json!({"id": ids[1], "by": i64::MAX})).unwrap();
    assert_eq!(order(&mut s), [ids[0], ids[2], ids[3], ids[1]]);
    s.execute("export.queue.move", json!({"id": ids[1], "by": i64::MIN})).unwrap();
    assert_eq!(order(&mut s), [ids[1], ids[0], ids[2], ids[3]]);
    s.execute("export.queue.move", json!({"id": ids[1], "by": 1})).unwrap();
    assert_eq!(order(&mut s), ids);
}

/// EXP-011: a paused item is skipped by Start Queue until resumed; Duplicate adds a ready copy
/// right after the original that writes `<name>_1.<ext>`.
#[test]
fn queue_pause_resume_and_duplicate() {
    let mut s = demo();
    let dir = Scratch::new("queue-pause");
    let add = |s: &mut Session, name: &str| -> u64 {
        let p = json!({"preset": "Waveform Audio 48 kHz 16-bit", "path": dir.path(name), "range": "custom", "startSeconds": 0, "endSeconds": 0.25});
        s.execute("export.queue.add", p).unwrap()["added"][0].as_u64().unwrap()
    };
    let a = add(&mut s, "a.wav");
    let b = add(&mut s, "b.wav");
    s.execute("export.queue.pause", json!({"id": b})).unwrap();
    let dup = s.execute("export.queue.duplicate", json!({"id": a})).unwrap()["id"].as_u64().unwrap();
    let order: Vec<u64> = queue(&mut s).iter().map(|i| i["id"].as_u64().unwrap()).collect();
    assert_eq!(order, [a, dup, b]);
    s.execute("export.queue.start", json!({"wait": true})).unwrap();
    let status = |s: &mut Session, id: u64| queue(s).iter().find(|i| i["id"] == id).unwrap()["status"].clone();
    assert_eq!([status(&mut s, a), status(&mut s, dup), status(&mut s, b)], [json!("done"), json!("done"), json!("paused")]);
    assert!(Path::new(&dir.path("a_1.wav")).exists(), "the copy writes a_1.wav");
    assert!(!Path::new(&dir.path("b.wav")).exists(), "paused: not exported");
    assert!(s.execute("export.queue.pause", json!({"id": a})).is_err(), "a finished export can't be paused");
    s.execute("export.queue.pause", json!({"id": b, "paused": false})).unwrap();
    s.execute("export.queue.start", json!({"wait": true})).unwrap();
    assert_eq!(status(&mut s, b), "done");
    // clear finished keeps nothing finished; a paused item would stay
    let c = add(&mut s, "c.wav");
    s.execute("export.queue.pause", json!({"id": c})).unwrap();
    s.execute("export.queue.clear", json!({})).unwrap();
    assert_eq!(queue(&mut s).iter().map(|i| i["id"].as_u64().unwrap()).collect::<Vec<_>>(), [c]);
}

#[test]
fn queue_orders_cancels_and_retries() {
    let mut s = demo();
    let dir = Scratch::new("queue");
    let add = |s: &mut Session, name: &str, preset: &str| -> u64 {
        let r =
            s.execute("export.queue.add", json!({"preset": preset, "path": dir.path(name), "range": "custom", "startSeconds": 0, "endSeconds": 0.25})).unwrap();
        r["added"][0].as_u64().unwrap()
    };
    let a = add(&mut s, "a.mp4", "Match Source – Adaptive Low Bitrate");
    let b = add(&mut s, "b.mov", "Apple ProRes 422 Proxy");
    let c = add(&mut s, "c.wav", "Waveform Audio 48 kHz 16-bit");
    let d = add(&mut s, "d.mp4", "Match Source – Adaptive Low Bitrate");
    assert!(queue(&mut s).iter().all(|i| i["status"] == "ready"));
    // reorder: c to the front, a one down
    s.execute("export.queue.move", json!({"id": c, "to": 0})).unwrap();
    s.execute("export.queue.move", json!({"id": a, "by": 1})).unwrap();
    let order: Vec<u64> = queue(&mut s).iter().map(|i| i["id"].as_u64().unwrap()).collect();
    assert_eq!(order, [c, b, a, d]);
    // cancel one before it starts, then run the queue to completion
    s.execute("export.queue.cancel", json!({"id": d})).unwrap();
    s.execute("export.queue.start", json!({"wait": true})).unwrap();
    let items = queue(&mut s);
    let status = |id: u64| items.iter().find(|i| i["id"] == id).unwrap()["status"].clone();
    assert_eq!([status(c), status(b), status(a), status(d)], [json!("done"), json!("done"), json!("done"), json!("cancelled")]);
    // jobs ran in queue order
    let job = |id: u64| items.iter().find(|i| i["id"] == id).unwrap()["job"].as_u64().unwrap();
    assert!(job(c) < job(b) && job(b) < job(a));
    for f in ["a.mp4", "b.mov", "c.wav"] {
        assert!(Path::new(&dir.path(f)).exists(), "{f}");
    }
    assert!(!Path::new(&dir.path("d.mp4")).exists());
    // retry the cancelled one
    s.execute("export.queue.retry", json!({"id": d, "start": true, "wait": true})).unwrap();
    assert_eq!(queue(&mut s).iter().find(|i| i["id"] == d).unwrap()["status"], "done");
    assert!(Path::new(&dir.path("d.mp4")).exists());
    assert!(s.execute("export.queue.retry", json!({"id": 999})).is_err());
    // clear finished
    s.execute("export.queue.clear", json!({})).unwrap();
    assert!(queue(&mut s).is_empty());
}

#[test]
fn queue_cancels_a_running_export_and_retries_a_failed_one() {
    let mut s = demo();
    let dir = Scratch::new("queue-cancel");
    // a long encode, cancelled while it runs
    let long = s.execute("export.queue.add", json!({"preset": "Apple ProRes 422 HQ", "path": dir.path("long.mov"), "range": "entire", "start": true})).unwrap()
        ["added"][0]
        .as_u64()
        .unwrap();
    assert_eq!(queue(&mut s)[0]["status"], "encoding");
    s.execute("export.queue.cancel", json!({"id": long, "wait": true})).unwrap();
    assert_eq!(queue(&mut s)[0]["status"], "cancelled");
    // a failure (the output directory cannot be created: a file is in the way) and a retry
    std::fs::write(dir.path("blocker"), b"x").unwrap();
    let bad = s
        .execute(
            "export.queue.add",
            json!({"preset": "Waveform Audio 48 kHz 16-bit", "path": dir.path("blocker/x.wav"), "range": "custom", "startSeconds": 0, "endSeconds": 0.1}),
        )
        .unwrap()["added"][0]
        .as_u64()
        .unwrap();
    s.execute("export.queue.start", json!({"wait": true})).unwrap();
    let it = queue(&mut s).into_iter().find(|i| i["id"] == bad).unwrap();
    assert_eq!(it["status"], "failed");
    assert!(it["error"].as_str().unwrap().contains("I/O"), "{it}");
    s.execute("export.queue.retry", json!({"id": bad})).unwrap();
    assert_eq!(queue(&mut s).into_iter().find(|i| i["id"] == bad).unwrap()["status"], "ready");
    s.execute("export.queue.remove", json!({"id": bad})).unwrap();
    assert!(queue(&mut s).iter().all(|i| i["id"] != bad));
}

#[test]
fn queue_exports_several_sequences_and_ranges() {
    let mut s = demo();
    let dir = Scratch::new("queue-many");
    let first = s.state.active_sequence.unwrap();
    let second = s.execute("file.newSequence", json!({"name": "Second Cut", "width": 640, "height": 360, "fps": 25})).unwrap()["sequence"].as_u64().unwrap();
    let r = s
        .execute(
            "export.queue.add",
            json!({"preset": "Waveform Audio 48 kHz 16-bit", "path": format!("{}/", dir.0.display()), "sequences": [first.0, second], "range": "custom", "startSeconds": 0, "endSeconds": 0.5}),
        )
        .unwrap();
    assert_eq!(r["added"].as_array().unwrap().len(), 2);
    let r = s
        .execute(
            "export.queue.add",
            json!({"preset": "Waveform Audio 48 kHz 16-bit", "sequence": first.0, "path": dir.path("parts.wav"),
                   "ranges": [{"startSeconds": 0, "endSeconds": 0.5}, {"startSeconds": 1, "endSeconds": 1.25}]}),
        )
        .unwrap();
    assert_eq!(r["added"].as_array().unwrap().len(), 2);
    s.execute("export.queue.start", json!({"wait": true})).unwrap();
    assert!(queue(&mut s).iter().all(|i| i["status"] == "done"), "{:?}", queue(&mut s));
    let names = files_in(&dir.0);
    let first_name = s.project.item(first).unwrap().name.clone();
    assert!(names.contains(&format!("{first_name}.wav")), "{names:?}");
    assert!(names.contains(&"Second Cut.wav".to_string()), "{names:?}");
    assert!(names.contains(&"parts.wav".to_string()) && names.contains(&"parts_2.wav".to_string()), "{names:?}");
    let len = |f: &str| std::fs::metadata(dir.0.join(f)).unwrap().len();
    assert_eq!(len("parts_2.wav"), 44 + 12_000 * 4, "0.25 s of 16-bit stereo");
}

#[test]
fn quick_export_uses_and_remembers_a_preset() {
    let mut s = demo();
    let dir = Scratch::new("quick");
    let r = s.execute("export.quick", json!({"path": dir.path("quick"), "range": "custom", "startSeconds": 0, "endSeconds": 0.25, "wait": true})).unwrap();
    assert_eq!(r["preset"], assembly_export::presets::DEFAULT_PRESET);
    assert_eq!(r["path"], dir.path("quick.mp4"));
    assert!(Path::new(&dir.path("quick.mp4")).exists());
    s.execute(
        "export.quick",
        json!({"preset": "Apple ProRes 422 LT", "path": dir.path("q2"), "range": "custom", "startSeconds": 0, "endSeconds": 0.1, "wait": true}),
    )
    .unwrap();
    let r = s.execute("export.quick", json!({"path": dir.path("q3"), "range": "custom", "startSeconds": 0, "endSeconds": 0.1, "wait": true})).unwrap();
    assert_eq!(r["preset"], "Apple ProRes 422 LT", "the last preset is remembered");
    assert!(Path::new(&dir.path("q3.mov")).exists());
}

#[test]
fn ranges_resolve_and_sidecar_captions_are_written() {
    let mut s = demo();
    let dir = Scratch::new("ranges");
    let fps = 24000.0 / 1001.0;
    let frames = |s: &mut Session, p: Value| s.execute("export.resolve", p).unwrap()["frames"].as_i64().unwrap();
    let whole = frames(&mut s, json!({"preset": "PNG Sequence", "range": "entire"}));
    let dur = s.active_sequence().unwrap().duration();
    assert_eq!(whole, (dur.seconds() * fps).ceil() as i64);
    s.execute("markers.markIn", json!({"seconds": 1.0})).unwrap();
    s.execute("markers.markOut", json!({"seconds": 2.0})).unwrap();
    let io = frames(&mut s, json!({"preset": "PNG Sequence", "range": "inOut"}));
    assert!((24..=26).contains(&io), "{io}");
    assert_eq!(frames(&mut s, json!({"preset": "PNG Sequence"})), io, "In/Out is the default");
    assert!(s.execute("export.resolve", json!({"range": "workArea"})).is_err(), "no work area");
    assert_eq!(frames(&mut s, json!({"preset": "Animated GIF 640×360", "range": "custom", "startSeconds": 0, "endSeconds": 2})), 30, "15 fps");
    let bare = frames(&mut s, json!({"preset": "Animated GIF 640×360", "startSeconds": 0, "endSeconds": 2}));
    assert_eq!(bare, 30, "start/end times without `range` are a custom range, not the In/Out or whole sequence");
    assert!(s.execute("export.resolve", json!({"startSeconds": 1})).is_err(), "a start without an end is an error");
    let res = s.execute("export.resolve", json!({"preset": "YouTube 2160p 4K Ultra HD"})).unwrap();
    assert_eq!(res["output"]["width"], 3840);
    assert!(res["summary"]["video"].as_str().unwrap().contains("3840x2160"));
    assert!(res["summary"]["estimated_bytes"].as_u64().unwrap() > 1_000_000);
    // caption sidecar next to the output
    s.execute("captions.add", json!({"seconds": 1.5, "durationSeconds": 1.0, "text": "Hello sidecar"})).unwrap();
    let out = dir.path("cap.wav");
    s.execute("file.exportMedia", json!({"preset": "Waveform Audio 48 kHz 16-bit", "path": out, "captionSidecar": "srt", "wait": true})).unwrap();
    let srt = std::fs::read_to_string(dir.path("cap.srt")).unwrap();
    // Timed from In at 1 s and clipped to inclusive Out at 2 s + one 23.976 fps frame.
    assert!(srt.contains("Hello sidecar") && srt.contains("00:00:00,460 --> 00:00:01,042"), "{srt}");
    s.execute("file.exportMedia", json!({"preset": "Waveform Audio 48 kHz 16-bit", "path": dir.path("cap-vtt.wav"), "captionSidecar": "vtt", "wait": true}))
        .unwrap();
    assert!(std::fs::read_to_string(dir.path("cap-vtt.vtt")).unwrap().starts_with("WEBVTT"));
    // a bad preset name is a clean error
    assert!(s.execute("file.exportMedia", json!({"preset": "Nope", "path": out})).is_err());
}

#[test]
fn caption_sidecars_clip_cues_to_the_export_range() {
    use assembly_time::Tick;

    let dir = Scratch::new("sidecar-range");
    type TimedText = (f64, f64, &'static str);
    let cases: &[(&[TimedText], &[TimedText])] = &[
        (
            &[(0.0, 0.4, "Before"), (0.8, 1.2, "Crosses In"), (1.4, 1.6, "Inside"), (2.8, 3.2, "Crosses Out"), (3.4, 3.8, "After")],
            &[(0.0, 0.2, "Crosses In"), (0.4, 0.6, "Inside"), (1.8, 2.0, "Crosses Out")],
        ),
        (&[(0.5, 1.0, "Ends at In"), (1.0, 3.0, "Exact range"), (3.0, 3.5, "Starts at Out")], &[(0.0, 2.0, "Exact range")]),
        (&[(0.5, 3.5, "Spans range")], &[(0.0, 2.0, "Spans range")]),
    ];
    for (case, (captions, expected)) in cases.iter().enumerate() {
        let mut s = Session::default();
        s.execute("file.newSequence", json!({"name": "Caption range", "fps": 25})).unwrap();
        for &(start, end, text) in *captions {
            s.execute("captions.add", json!({"seconds": start, "durationSeconds": end - start, "text": text})).unwrap();
        }
        s.execute("markers.markIn", json!({"seconds": 1.0})).unwrap();
        // Out is inclusive: frame 74 ends at exactly three seconds at 25 fps.
        s.execute("markers.markOut", json!({"frame": 74})).unwrap();
        let original = s.active_sequence().unwrap().caption_tracks.clone();
        for range in ["custom", "inOut"] {
            for kind in ["srt", "vtt"] {
                let stem = format!("case-{case}-{range}-{kind}");
                let output = dir.path(&format!("{stem}.wav"));
                s.execute(
                    "file.exportMedia",
                    json!({"preset": "Waveform Audio 48 kHz 16-bit", "path": output, "captionSidecar": kind,
                        "range": range, "startSeconds": 1.0, "endSeconds": 3.0, "wait": true}),
                )
                .unwrap();
                assert_eq!(std::fs::metadata(&output).unwrap().len(), 44 + 96_000 * 4, "two seconds of stereo PCM");
                let bytes = std::fs::read(dir.path(&format!("{stem}.{kind}"))).unwrap();
                let doc = assembly_captions::parse(&bytes, assembly_captions::Format::from_name(kind).unwrap()).unwrap();
                let actual: Vec<_> = doc.cues.iter().map(|cue| (cue.start, cue.end, cue.text.as_str())).collect();
                let expected: Vec<_> = expected.iter().map(|&(start, end, text)| (Tick::from_seconds_f64(start), Tick::from_seconds_f64(end), text)).collect();
                assert_eq!(actual, expected, "{stem}");
                assert_eq!(s.active_sequence().unwrap().caption_tracks, original, "export must not trim project captions");
            }
        }
    }
}

/// EXP-031: Captions ▸ Embed in Output File: the first caption track becomes CEA-608 pop-on byte
/// pairs timed from the export start (decoding them gives the captions back), muxed as a
/// `c608` closed-caption track into H.264 MP4 and MOV. ffprobe (external oracle only) sees an
/// `eia_608` stream, and none when the option is off.
#[test]
fn embedded_cea608_captions_in_mp4_and_mov() {
    let dir = Scratch::new("embed-608");
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"name": "Embed", "fps": 25})).unwrap();
    s.execute("captions.add", json!({"seconds": 1.8, "durationSeconds": 0.6, "text": "Hello there"})).unwrap();
    s.execute("captions.add", json!({"seconds": 2.4, "durationSeconds": 1.0, "text": "Second caption"})).unwrap();
    let seq = s.state.active_sequence.unwrap();
    let (_, mut settings) = crate::export_tools::settings_from_params(&s, &json!({"settings": {"embedCaptions": true}}), "test").unwrap();
    assert!(settings.embed_captions);
    use assembly_time::Tick;
    settings.range = Some(assembly_time::TimeRange::from_bounds(Tick::from_seconds_f64(1.0), Tick::from_seconds_f64(4.0)));
    let pairs = crate::export_tools::embedded_cc608(&s.project, seq, &settings).unwrap();
    assert!(pairs.iter().all(|&(_, a, b)| a.count_ones() % 2 == 1 && b.count_ones() % 2 == 1), "odd parity");
    assert!(pairs.windows(2).all(|w| w[0].0 < w[1].0), "one pair per frame, ascending");
    let cues = assembly_captions::scc::decode_pairs(pairs, assembly_time::FrameRate::FPS_29_97);
    let texts: Vec<&str> = cues.iter().map(|c| c.text.as_str()).collect();
    assert_eq!(texts, ["Hello there", "Second caption"]);
    // pop-on: each caption appears at its start, 0.8 s and 1.4 s after the export start
    for (cue, start) in cues.iter().zip([0.8, 1.4]) {
        assert!((cue.start.seconds() - start).abs() < 0.05, "{} vs {start}", cue.start.seconds());
    }
    for (mux, embed) in [("mov", true), ("mp4", true), ("mp4", false)] {
        let out = dir.path(&format!("embed-{mux}-{embed}.{mux}"));
        s.execute(
            "file.exportMedia",
            json!({"format": "h264", "path": out, "width": 64, "height": 36, "audio": false, "range": "custom", "startSeconds": 1.0, "endSeconds": 4.0,
                "settings": {"multiplexer": mux, "embedCaptions": embed}, "wait": true}),
        )
        .unwrap_or_else(|e| panic!("{mux}: {e}"));
        let bytes = std::fs::read(&out).unwrap();
        assert_eq!(bytes.windows(4).any(|w| w == b"c608"), embed, "{mux}: caption track only when embedding");
        if let Some(j) = probe(&out) {
            assert_eq!(stream(&j, "video").unwrap()["codec_name"], "h264");
            match stream(&j, "subtitle") {
                Some(sub) => assert!(embed && sub["codec_name"] == "eia_608", "{mux}: {sub}"),
                None => assert!(!embed, "{mux}: ffprobe sees no caption stream: {j}"),
            }
        }
        // ffmpeg's own 608 decoder reads the captions back (external oracle only)
        if embed && let Some(ffmpeg) = assembly_testkit::ffmpeg_or_skip("embedded 608") {
            let o = std::process::Command::new(ffmpeg).args(["-v", "error", "-i", &out, "-map", "0:s:0", "-f", "srt", "-"]).output().unwrap();
            let srt = String::from_utf8_lossy(&o.stdout);
            assert!(srt.contains("00:00:00,801 --> ") && srt.contains("Hello there") && srt.contains("Second caption"), "{mux}: {srt}");
        }
    }
}

/// EXP-080: Export ▸ General ▸ Import into project imports the finished file (one undo step);
/// a failed export or an image sequence imports nothing.
#[test]
fn import_into_project_after_export() {
    let dir = Scratch::new("import-into-project");
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"name": "Import me", "fps": 25})).unwrap();
    let count = |s: &Session| s.project.items.len();
    let before = count(&s);
    let out = dir.path("imported.mp4");
    let params = |path: &str, import: bool| {
        json!({"format": "h264", "path": path, "width": 64, "height": 36, "audio": false, "range": "custom", "startSeconds": 0.0, "endSeconds": 0.4,
            "settings": {"importIntoProject": import}, "wait": true})
    };
    s.execute("file.exportMedia", params(&out, false)).unwrap();
    assert_eq!(count(&s), before, "off by default");
    s.execute("file.exportMedia", params(&dir.path("imported2.mp4"), true)).unwrap();
    assert_eq!(count(&s), before + 1);
    assert!(s.project.items.values().any(|i| i.name.starts_with("imported2")), "the export is in the project");
    assert!(s.export_imports.is_empty());
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(count(&s), before, "one undo removes it");
    // a failed export imports nothing
    let blocker = dir.path("blocker");
    std::fs::write(&blocker, b"file, not a folder").unwrap();
    let _ = s.execute("file.exportMedia", params(&format!("{blocker}/x.mp4"), true));
    crate::export_tools::import_finished_exports(&mut s);
    assert_eq!(count(&s), before);
    assert!(s.export_imports.is_empty());
}

/// GFX-035: every caption sidecar format, and plain text (one caption per paragraph, no markup).
#[test]
fn caption_sidecar_every_format_and_plain_text() {
    let dir = Scratch::new("sidecar-formats");
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"name": "Sidecars", "fps": 25})).unwrap();
    s.execute("captions.add", json!({"seconds": 0.2, "durationSeconds": 0.5, "text": "<b>Hello</b> there"})).unwrap();
    s.execute("captions.add", json!({"seconds": 1.0, "durationSeconds": 0.5, "text": "second line"})).unwrap();
    for kind in ["srt", "vtt", "scc", "mcc", "stl", "ttml", "dfxp", "txt"] {
        let output = dir.path(&format!("out-{kind}.wav"));
        s.execute(
            "file.exportMedia",
            json!({"preset": "Waveform Audio 48 kHz 16-bit", "path": output, "captionSidecar": kind, "range": "custom", "startSeconds": 0.0, "endSeconds": 2.0, "wait": true}),
        )
        .unwrap_or_else(|e| panic!("{kind}: {e}"));
        let bytes = std::fs::read(dir.path(&format!("out-{kind}.{kind}"))).unwrap_or_else(|e| panic!("{kind}: {e}"));
        if kind == "txt" {
            assert_eq!(String::from_utf8(bytes).unwrap(), "Hello there\n\nsecond line\n");
        } else {
            let doc = assembly_captions::parse(&bytes, assembly_captions::Format::from_name(kind).unwrap()).unwrap_or_else(|e| panic!("{kind}: {e}"));
            assert_eq!(doc.cues.len(), 2, "{kind}");
        }
    }
    assert!(
        s.execute("file.exportMedia", json!({"preset": "Waveform Audio 48 kHz 16-bit", "path": dir.path("bad.wav"), "captionSidecar": "docx", "wait": true}))
            .is_err()
    );
    // File ▸ Export ▸ Captions also writes plain text
    let txt = dir.path("captions.txt");
    let r = s.execute("captions.export", json!({"path": txt})).unwrap();
    assert_eq!(r["format"], "Plain Text");
    assert_eq!(std::fs::read_to_string(&txt).unwrap(), "Hello there\n\nsecond line\n");
}

/// Export mode asks for a default folder as soon as it opens. With no saved project and no
/// HOME (the web build) this used to reach `std::env::temp_dir()`, which panics on wasm32 and
/// killed the web app whenever the Export tab was clicked.
#[test]
fn default_export_dir_never_needs_a_real_filesystem() {
    let s = Session::default();
    let d = crate::export_tools::default_export_dir(&s);
    assert!(!d.as_os_str().is_empty());
    // the shared temp-dir helper is what every former `std::env::temp_dir()` call goes through
    assert!(!crate::temp_dir().as_os_str().is_empty());
    // a saved project exports next to itself
    let s = Session { path: Some("/projects/show/edit.assembly".into()), ..Default::default() };
    assert_eq!(crate::export_tools::default_export_dir(&s), std::path::PathBuf::from("/projects/show"));
}

#[test]
fn custom_export_ranges_use_target_sequence_timing() {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"name": "Target", "fps": 30})).unwrap();
    let target = s.state.active_sequence.unwrap();
    s.execute("file.newSequence", json!({"name": "Active", "fps": 24})).unwrap();
    let active = s.state.active_sequence;
    for (range, start) in [(json!({"startFrame": 30, "endFrame": 60}), 1.0), (json!({"startTimecode": "00:00:00:15", "endTimecode": "00:00:01:15"}), 0.5)] {
        let resolved = s.execute("export.resolve", json!({"sequence": target.0, "range": range})).unwrap();
        assert_eq!(resolved["frames"], 30, "{resolved}");
        assert_eq!(resolved["range"]["start"], assembly_time::Tick::from_seconds_f64(start).0);
        assert_eq!(resolved["range"]["duration"], assembly_time::Tick::from_seconds_f64(1.0).0);
        assert_eq!(s.state.active_sequence, active);
    }
    let rate = assembly_time::FrameRate::FPS_29_97;
    let target_sequence = std::sync::Arc::make_mut(&mut s.project).sequence_mut(target).unwrap();
    target_sequence.settings.frame_rate = rate;
    target_sequence.settings.drop_frame = true;
    let resolved = s
        .execute(
            "export.resolve",
            json!({"sequence": target.0, "range": {
                "startTimecode": "00;01;00;02", "endTimecode": "00;01;01;02"
            }}),
        )
        .unwrap();
    assert_eq!(resolved["range"]["start"], rate.tick_of(1800).0);
    assert_eq!(resolved["range"]["duration"], rate.tick_of(30).0);
    assert_eq!(resolved["frames"], 30);
    assert_eq!(s.state.active_sequence, active);
}

#[cfg(unix)]
#[test]
fn failed_caption_export_cleans_its_sidecar_and_retries() {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"name": "Retry captions", "fps": 30})).unwrap();
    s.execute("captions.add", json!({"seconds": 0, "durationSeconds": 1, "text": "Retry me"})).unwrap();
    let dir = Scratch::new("caption-failure-retry");
    let main = dir.path("retry.mov");
    let sidecar = dir.path("retry.srt");
    let invalid_overlay = dir.path("invalid-overlay.png");
    std::fs::write(&invalid_overlay, b"deliberately invalid image bytes").unwrap();
    let params = json!({"format": "mjpeg", "width": 32, "height": 32, "path": main, "captionSidecar": "srt", "wait": true});
    let mut failed_params = params.clone();
    failed_params["settings"] = json!({"effects": {"image_overlay": {"enabled": true, "path": invalid_overlay}}});
    // Overlay decoding runs inside the export worker, after the caption sidecar is written.
    let command_error = s.execute("file.exportMedia", failed_params).unwrap_err().to_string();
    assert!(command_error.contains("image overlay"), "{command_error}");
    assert!(!Path::new(&main).exists());
    assert!(!Path::new(&sidecar).exists(), "failed main must release its own sidecar");
    let result = s.jobs.last().unwrap().result.lock().unwrap();
    let error = result.as_ref().unwrap().as_ref().unwrap_err();
    assert!(error.contains("image overlay"), "{error}");
    drop(result);
    s.execute("file.exportMedia", params.clone()).unwrap();
    assert!(s.jobs.last().unwrap().result.lock().unwrap().as_ref().unwrap().is_ok());
    let bytes = std::fs::read(&sidecar).unwrap();
    assert!(!bytes.is_empty());
    let completed = std::fs::read(&main).unwrap();
    assert!(s.execute("file.exportMedia", params).is_err());
    assert_eq!(std::fs::read(&sidecar).unwrap(), bytes);
    assert_eq!(std::fs::read(&main).unwrap(), completed);
}

fn missing_picture_fixture(name: &str) -> (Session, assembly_project::ItemId, assembly_project::ItemId, Scratch) {
    use assembly_media::{Generator, MediaSource, generators::GeneratorSource};
    use assembly_project::{ItemKind, Label, MediaClip, MediaRef, Project, SequenceSettings, TrackKind};
    use assembly_time::{FrameRate, Tick, TimeRange};
    let directory = Scratch::new(name);
    let rate = FrameRate::FPS_24;
    let generator = Generator::ColorMatte { color: [0.2, 0.4, 0.6, 1.0] };
    let source = GeneratorSource::new(generator, 16, 16, rate, rate.tick_of(24));
    let mut project = Project::new("Picture preflight");
    let media = project.add_item(
        "Missing camera",
        Label::Iris,
        ItemKind::Media(MediaClip {
            media: MediaRef::File { path: directory.path("camera-original.mov") },
            info: source.info().clone(),
            interpret: Default::default(),
            mark_in: None,
            mark_out: None,
            markers: Vec::new(),
            offline: false,
            proxy: None,
            identity: None,
        }),
        None,
    );
    let sequence = project.new_sequence("Picture", SequenceSettings { width: 16, height: 16, frame_rate: rate, ..Default::default() }, 1, 0, None);
    let clip = project.make_track_item(media, TrackKind::Video, Tick::ZERO, TimeRange::new(Tick::ZERO, rate.tick_of(24)), rate).unwrap();
    project.sequence_mut(sequence).unwrap().video_tracks[0].items.push(clip);
    let mut session = Session { project: std::sync::Arc::new(project), ..Default::default() };
    session.state.active_sequence = Some(sequence);
    (session, sequence, media, directory)
}

fn picture_export_params(directory: &Scratch, name: &str) -> Value {
    json!({"format": "mjpeg", "path": directory.path(name), "settings": {"includeAudio": false}, "width": 16, "height": 16,
        "range": {"startFrame": 0, "endFrame": 1}, "wait": true})
}

#[test]
fn required_missing_picture_is_rejected_before_output_or_sidecar_creation() {
    let (mut session, _, _, directory) = missing_picture_fixture("picture-required");
    session.execute("captions.add", json!({"seconds": 0, "durationSeconds": 1, "text": "Must not publish"})).unwrap();
    let mut params = picture_export_params(&directory, "uncreated/export.mov");
    params["captionSidecar"] = json!("srt");
    let error = session.execute("file.exportMedia", params).unwrap_err().to_string();
    assert!(error.contains("Missing camera") && error.contains("camera-original.mov") && error.to_lowercase().contains("relink"), "{error}");
    assert!(!Path::new(&directory.path("uncreated")).exists());
    assert!(session.jobs.is_empty());
}

#[test]
fn missing_picture_is_ignored_when_not_required_by_the_export() {
    use assembly_media::Generator;
    use assembly_project::MediaRef;
    for mode in ["disabled-clip", "disabled-track", "off-range", "unplaced", "generator", "no-video-stream", "audio-only"] {
        let (mut session, sequence, media, directory) = missing_picture_fixture(&format!("picture-ignored-{mode}"));
        let project = std::sync::Arc::make_mut(&mut session.project);
        match mode {
            "disabled-clip" => project.sequence_mut(sequence).unwrap().video_tracks[0].items[0].enabled = false,
            "disabled-track" => project.sequence_mut(sequence).unwrap().video_tracks[0].enabled = false,
            "off-range" => project.sequence_mut(sequence).unwrap().video_tracks[0].items[0].start = assembly_time::FrameRate::FPS_24.tick_of(24),
            "unplaced" => project.sequence_mut(sequence).unwrap().video_tracks[0].items.clear(),
            "no-video-stream" => project.item_mut(media).unwrap().as_media_mut().unwrap().info.video = None,
            "generator" => {
                project.item_mut(media).unwrap().as_media_mut().unwrap().media = MediaRef::Generator(Generator::ColorMatte { color: [0.2, 0.4, 0.6, 1.0] })
            }
            _ => {}
        }
        let params = if mode == "audio-only" {
            json!({"format": "wav", "path": directory.path("audio.wav"), "range": {"startFrame": 0, "endFrame": 1}, "wait": true})
        } else {
            picture_export_params(&directory, "picture.mov")
        };
        session.execute("file.exportMedia", params).unwrap_or_else(|error| panic!("{mode}: {error}"));
    }
}

#[test]
fn required_subclip_and_reverse_or_held_nested_picture_are_checked() {
    use assembly_project::{ItemKind, Label, SequenceSettings, TrackKind};
    use assembly_time::{FrameRate, Tick, TimeRange};
    for mode in ["subclip", "nested-off-range", "reverse", "hold"] {
        let (mut session, inner, media, directory) = missing_picture_fixture(&format!("picture-nested-{mode}"));
        let project = std::sync::Arc::make_mut(&mut session.project);
        if mode == "subclip" {
            let subclip = project.add_item(
                "Camera subclip",
                Label::Iris,
                ItemKind::Subclip { parent: media, range: TimeRange::new(Tick::ZERO, FrameRate::FPS_24.tick_of(24)), restrict_trims: false },
                None,
            );
            project.sequence_mut(inner).unwrap().video_tracks[0].items[0].item = subclip;
        } else {
            let last_tick = FrameRate::FPS_24.tick_of(24) - Tick(1);
            let missing = &mut project.sequence_mut(inner).unwrap().video_tracks[0].items[0];
            missing.start = last_tick;
            missing.duration = Tick(1);
            let outer =
                project.new_sequence("Outer", SequenceSettings { width: 16, height: 16, frame_rate: FrameRate::FPS_24, ..Default::default() }, 1, 0, None);
            let mut nest = project
                .make_track_item(inner, TrackKind::Video, Tick::ZERO, TimeRange::new(Tick::ZERO, FrameRate::FPS_24.tick_of(24)), FrameRate::FPS_24)
                .unwrap();
            nest.reverse = mode == "reverse";
            if mode == "hold" {
                nest.frame_hold = Some(last_tick);
            }
            project.sequence_mut(outer).unwrap().video_tracks[0].items.push(nest);
            session.state.active_sequence = Some(outer);
        }
        let mut params = picture_export_params(&directory, "nested.mov");
        params["range"] = json!({"startTime": 0, "endTime": 1});
        let result = session.execute("file.exportMedia", params);
        if mode == "nested-off-range" {
            result.unwrap();
        } else {
            let error = result.unwrap_err().to_string();
            assert!(error.contains("camera-original.mov"), "{mode}: {error}");
        }
    }
}

#[test]
fn selected_multicam_picture_is_checked_even_when_angle_track_is_disabled() {
    use assembly_project::{ItemKind, Label, MediaRef, MulticamSel, SequenceSettings, Track, TrackId, TrackKind};
    use assembly_time::{FrameRate, Tick, TimeRange};
    for angle in [0, 1] {
        let (mut session, inner, media, directory) = missing_picture_fixture(&format!("picture-angle-{angle}"));
        let project = std::sync::Arc::make_mut(&mut session.project);
        let mut online = project.item(media).unwrap().as_media().unwrap().clone();
        online.media = MediaRef::Generator(assembly_media::Generator::ColorMatte { color: [0.2, 0.4, 0.6, 1.0] });
        let online = project.add_item("Online angle", Label::Iris, ItemKind::Media(online), None);
        let clip = project
            .make_track_item(online, TrackKind::Video, Tick::ZERO, TimeRange::new(Tick::ZERO, FrameRate::FPS_24.tick_of(24)), FrameRate::FPS_24)
            .unwrap();
        let mut track = Track::new(TrackId(project.next_id), TrackKind::Video, "Online".into());
        project.next_id += 1;
        track.items.push(clip);
        let nested = project.sequence_mut(inner).unwrap();
        nested.video_tracks[0].enabled = false;
        nested.video_tracks.push(track);
        let outer =
            project.new_sequence("Multicam edit", SequenceSettings { width: 16, height: 16, frame_rate: FrameRate::FPS_24, ..Default::default() }, 1, 0, None);
        let mut nest =
            project.make_track_item(inner, TrackKind::Video, Tick::ZERO, TimeRange::new(Tick::ZERO, FrameRate::FPS_24.tick_of(24)), FrameRate::FPS_24).unwrap();
        nest.multicam = Some(MulticamSel { enabled: true, angle });
        project.sequence_mut(outer).unwrap().video_tracks[0].items.push(nest);
        session.state.active_sequence = Some(outer);
        let result = session.execute("file.exportMedia", picture_export_params(&directory, "angle.mov"));
        if angle == 0 {
            assert!(result.unwrap_err().to_string().contains("camera-original.mov"));
        } else {
            result.unwrap();
        }
    }
}

#[test]
fn overlapping_transition_requires_picture_outside_nominal_clip_range() {
    use assembly_project::{Transition, TransitionAlign, TransitionId};
    use assembly_time::{FrameRate, Tick};
    let (mut session, sequence, _, directory) = missing_picture_fixture("picture-transition");
    let project = std::sync::Arc::make_mut(&mut session.project);
    let track = &mut project.sequence_mut(sequence).unwrap().video_tracks[0];
    track.items[0].start = FrameRate::FPS_24.tick_of(24);
    let clip = track.items[0].id;
    track.transitions.push(Transition {
        id: TransitionId(999),
        effect: assembly_project::find_effect("cross_dissolve").unwrap().instance(),
        start: Tick::ZERO,
        duration: FrameRate::FPS_24.tick_of(1),
        from: Some(clip),
        to: None,
        align: TransitionAlign::CenterAtCut,
        reverse: false,
    });
    let error = session.execute("file.exportMedia", picture_export_params(&directory, "transition.mov")).unwrap_err().to_string();
    assert!(error.contains("camera-original.mov"), "{error}");
}

#[test]
fn missing_picture_can_be_relinked_and_exported_to_the_same_destination() {
    let (mut session, _, media, directory) = missing_picture_fixture("picture-relink-retry");
    let params = picture_export_params(&directory, "retry.mov");
    assert!(session.execute("file.exportMedia", params.clone()).unwrap_err().to_string().contains("camera-original.mov"));
    assert!(!Path::new(&directory.path("retry.mov")).exists());
    let replacement = directory.0.join("replacement.mov");
    crate::media_test_util::make_movie(&replacement, assembly_media::DemoScene::Aurora, 16, 16, 1);
    // This known synthetic replacement adds demo audio; permit that intentional metadata change.
    session.execute("media.relink", json!({"item": media.0, "path": replacement.to_string_lossy(), "force": true, "relinkOthers": false})).unwrap();
    session.execute("file.exportMedia", params).unwrap();
    assert!(session.jobs.last().unwrap().result.lock().unwrap().as_ref().unwrap().is_ok());
    let bytes = std::fs::read(directory.path("retry.mov")).unwrap();
    let source = assembly_codecs::open_bytes("retry.mov", bytes.into()).unwrap();
    assert!(source.info().has_video());
    source.video_frame(assembly_media::FrameRequest::full(assembly_time::Tick::ZERO)).unwrap();
}

#[test]
fn transition_coverage_does_not_require_an_unused_underlying_picture() {
    use assembly_project::{ItemKind, Label, MediaRef, TrackKind, Transition, TransitionAlign, TransitionId};
    use assembly_time::{FrameRate, Tick, TimeRange};
    let (mut session, sequence, missing, directory) = missing_picture_fixture("picture-transition-underlying");
    let project = std::sync::Arc::make_mut(&mut session.project);
    let mut online = project.item(missing).unwrap().as_media().unwrap().clone();
    online.media = MediaRef::Generator(assembly_media::Generator::ColorMatte { color: [0.2, 0.4, 0.6, 1.0] });
    let online = project.add_item("Transition source", Label::Iris, ItemKind::Media(online), None);
    let clip = project
        .make_track_item(online, TrackKind::Video, FrameRate::FPS_24.tick_of(24), TimeRange::new(Tick::ZERO, FrameRate::FPS_24.tick_of(24)), FrameRate::FPS_24)
        .unwrap();
    let id = clip.id;
    let track = &mut project.sequence_mut(sequence).unwrap().video_tracks[0];
    track.items.push(clip);
    track.transitions.push(Transition {
        id: TransitionId(999),
        effect: assembly_project::find_effect("cross_dissolve").unwrap().instance(),
        start: Tick::ZERO,
        duration: FrameRate::FPS_24.tick_of(1),
        from: None,
        to: Some(id),
        align: TransitionAlign::CenterAtCut,
        reverse: false,
    });
    session.execute("file.exportMedia", picture_export_params(&directory, "visible-transition.mov")).unwrap();
}

#[test]
fn later_overlapping_picture_selection_does_not_require_an_earlier_missing_clip() {
    use assembly_project::{ItemKind, Label, MediaRef, TrackKind};
    use assembly_time::{FrameRate, Tick, TimeRange};
    for enabled in [false, true] {
        let (mut session, sequence, missing, directory) = missing_picture_fixture(&format!("picture-overlap-{enabled}"));
        let project = std::sync::Arc::make_mut(&mut session.project);
        let mut online = project.item(missing).unwrap().as_media().unwrap().clone();
        online.media = MediaRef::Generator(assembly_media::Generator::ColorMatte { color: [0.2, 0.4, 0.6, 1.0] });
        let online = project.add_item("Later selected picture", Label::Iris, ItemKind::Media(online), None);
        let mut clip = project
            .make_track_item(online, TrackKind::Video, Tick::ZERO, TimeRange::new(Tick::ZERO, FrameRate::FPS_24.tick_of(24)), FrameRate::FPS_24)
            .unwrap();
        clip.enabled = enabled;
        project.sequence_mut(sequence).unwrap().video_tracks[0].items.push(clip);
        session.execute("file.exportMedia", picture_export_params(&directory, "selected.mov")).unwrap();
    }
}

#[test]
fn picture_preflight_uses_actual_output_frame_samples_for_subframe_ranges() {
    use assembly_time::Tick;
    for leading_sample in [true, false] {
        let (mut session, sequence, _, directory) = missing_picture_fixture(&format!("picture-frame-sample-{leading_sample}"));
        let project = std::sync::Arc::make_mut(&mut session.project);
        let clip = &mut project.sequence_mut(sequence).unwrap().video_tracks[0].items[0];
        clip.duration = Tick(1);
        clip.start = if leading_sample { Tick::ZERO } else { Tick(1) };
        let mut params = picture_export_params(&directory, "sample.mov");
        if leading_sample {
            params["range"] = json!({"startTime": 1, "endTime": 2});
        }
        let result = session.execute("file.exportMedia", params);
        if leading_sample {
            assert!(result.unwrap_err().to_string().contains("camera-original.mov"));
        } else {
            result.unwrap();
        }
    }
}

#[test]
fn queue_survives_a_relaunch_and_comes_back_stopped() {
    let dir = Scratch::new("queue-persist");
    let file = dir.0.join("export-queue.json");
    let mut s = demo();
    crate::export_tools::load_queue(&mut s, file.clone());
    let a = s.execute("export.queue.add", json!({"path": dir.path("a.mp4")})).unwrap()["added"][0].as_u64().unwrap();
    let b = s.execute("export.queue.add", json!({"path": dir.path("b.mov"), "preset": "Apple ProRes 422 Proxy"})).unwrap()["added"][0].as_u64().unwrap();
    s.execute("export.queue.move", json!({"id": b, "to": 0})).unwrap();
    s.execute("export.queue.cancel", json!({"id": a})).unwrap();
    s.shutdown();
    assert!(file.exists());

    // a fresh session (another project open) gets the same queue back, stopped, nothing encoded
    let mut t = Session::default();
    crate::export_tools::load_queue(&mut t, file.clone());
    let items = queue(&mut t);
    let ids: Vec<u64> = items.iter().map(|i| i["id"].as_u64().unwrap()).collect();
    assert_eq!(ids, [b, a]);
    assert_eq!(items[0]["status"], "ready");
    assert_eq!(items[1]["status"], "cancelled");
    assert_eq!(items[0]["path"], dir.path("b.mov"));
    assert!(!t.export_queue.running);
    assert!(!Path::new(&dir.path("b.mov")).exists());
    // new ids continue after the restored ones; removing persists too
    let c = t.execute("export.queue.add", json!({"path": dir.path("c.mp4"), "sequence": items[0]["sequence"]}));
    assert!(c.is_err(), "the restored item's sequence is not in the open project");
    t.execute("export.queue.remove", json!({"id": a})).unwrap();
    t.poll_persistence();
    let mut u = Session::default();
    crate::export_tools::load_queue(&mut u, file.clone());
    assert_eq!(queue(&mut u).len(), 1);
    // a corrupt file loads as an empty queue
    std::fs::write(&file, b"{not json").unwrap();
    let mut v = Session::default();
    crate::export_tools::load_queue(&mut v, file);
    assert!(queue(&mut v).is_empty());
}

/// EXP-051: a Project-panel clip exports on its own (its In/Out range, its own frame size) through
/// a temporary sequence; the project gains no sequence and the queue keeps the clip's name.
#[test]
fn export_a_project_clip_through_a_temporary_sequence() {
    let mut s = demo();
    let dir = Scratch::new("export-clip");
    let clip = s.project.items.values().find(|i| i.as_media().is_some_and(|m| m.info.video.is_some())).map(|i| i.id).unwrap();
    let rate = s.project.item(clip).unwrap().as_media().unwrap().frame_rate();
    let sequences = s.project.sequences().count();
    let mut p = (*s.project).clone();
    let m = p.item_mut(clip).unwrap().as_media_mut().unwrap();
    m.mark_in = Some(rate.tick_of(2));
    m.mark_out = Some(rate.tick_of(7));
    let width = m.info.video.as_ref().unwrap().width;
    s.project = std::sync::Arc::new(p);
    let r = s.execute("export.resolve", json!({"item": clip.0, "path": dir.path("clip.mp4")})).unwrap();
    assert_eq!(r["frames"], json!(6), "In through Out: {r}");
    assert_eq!(r["output"]["width"], json!(width), "{r}");
    assert!(r["settings"]["path"].as_str().unwrap().ends_with("clip.mp4"));
    // a folder destination names the file after the clip
    let name = s.project.item(clip).unwrap().name.clone();
    let added = s.execute("export.queue.add", json!({"item": clip.0, "path": format!("{}/", dir.0.display())})).unwrap();
    assert_eq!(added["added"].as_array().unwrap().len(), 1);
    let q = queue(&mut s);
    assert_eq!(q[0]["sequenceName"], json!(name));
    assert!(q[0]["path"].as_str().unwrap().contains(&name), "{q:?}");
    // a real (tiny) export
    let out = s.execute("file.exportMedia", json!({"item": clip.0, "path": dir.path("clip.mp4"), "wait": true})).unwrap();
    assert!(out["result"]["error"].is_null(), "{out}");
    assert_eq!(out["result"]["frames"], json!(6), "{out}");
    assert_eq!(s.project.sequences().count(), sequences, "no sequence added to the project");
    // not a clip: refused; nothing to export: disabled
    let seq = s.state.active_sequence.unwrap();
    assert!(s.execute("file.exportMedia", json!({"item": seq.0, "path": dir.path("x.mp4")})).is_err());
    assert!(s.execute("file.exportMedia", json!({"item": u64::MAX, "path": dir.path("x.mp4")})).is_err());
    s.state.active_sequence = None;
    s.state.project_selection.clear();
    assert!(s.execute("file.exportMedia", json!({"item": clip.0, "path": dir.path("y.mp4")})).is_err(), "disabled without a sequence or a selected clip");
    s.state.project_selection = vec![clip];
    assert!(s.execute("export.resolve", json!({"item": clip.0})).is_ok(), "a selected clip enables export");
}

/// w12-prj: Embed in Output File ▸ Format CEA-708 writes a `c708` track (one `ccdp` caption
/// distribution packet per frame, 608 + 708 cc_data) next to the 608 track; the packets decode
/// back to the captions with our MCC reader, and ffprobe sees both caption tracks.
#[test]
fn embedded_cea708_captions_alongside_608() {
    let dir = Scratch::new("embed-708");
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"name": "Embed", "fps": 25})).unwrap();
    s.execute("captions.add", json!({"seconds": 1.8, "durationSeconds": 0.6, "text": "Hello there"})).unwrap();
    s.execute("captions.add", json!({"seconds": 2.4, "durationSeconds": 1.0, "text": "Second caption"})).unwrap();
    for (mux, w708) in [("mov", true), ("mp4", true), ("mov", false)] {
        let out = dir.path(&format!("embed708-{mux}-{w708}.{mux}"));
        s.execute(
            "file.exportMedia",
            json!({"format": "h264", "path": out, "width": 64, "height": 36, "audio": false, "range": "custom", "startSeconds": 1.0, "endSeconds": 4.0,
                "settings": {"multiplexer": mux, "embedCaptions": true, "embed708": w708}, "wait": true}),
        )
        .unwrap_or_else(|e| panic!("{mux}: {e}"));
        let bytes = std::fs::read(&out).unwrap();
        assert!(bytes.windows(4).any(|w| w == b"c608"), "{mux}: the 608 track stays");
        assert_eq!(bytes.windows(4).any(|w| w == b"c708"), w708, "{mux}: 708 track only with Format CEA-708");
        if !w708 {
            continue;
        }
        // every `ccdp` sample, as MCC lines, back through our 708-aware reader
        let mut mcc = String::from("File Format=MacCaption_MCC V1.0\n\nTime Code Rate=30\n\n");
        // the same packets with the 608 triplet blanked, so the reader decodes the 708 service
        let mut only708 = mcc.clone();
        let mut frame = 0i64;
        let mut i = 0;
        while let Some(k) = bytes[i..].windows(4).position(|w| w == b"ccdp").map(|k| k + i) {
            let size = u32::from_be_bytes([bytes[k - 4], bytes[k - 3], bytes[k - 2], bytes[k - 1]]) as usize;
            let cdp = &bytes[k + 4..k - 4 + size];
            assert_eq!(&cdp[..2], &[0x96, 0x69], "a CDP");
            assert_eq!(cdp.iter().map(|&b| b as u32).sum::<u32>() % 256, 0, "CDP checksum");
            let (_, hh, mm, ss, ff) = assembly_time::frames_to_fields(frame, assembly_time::FrameRate::FPS_29_97, false);
            mcc.push_str(&format!("{hh:02}:{mm:02}:{ss:02}:{ff:02}\t{}\n", assembly_captions::mcc::compress(cdp)));
            let mut no608 = cdp.to_vec();
            no608[9..12].copy_from_slice(&[0xfa, 0, 0]);
            only708.push_str(&format!("{hh:02}:{mm:02}:{ss:02}:{ff:02}\t{}\n", assembly_captions::mcc::compress(&no608)));
            frame += 1;
            i = k + 4;
        }
        assert!(frame > 40, "{mux}: one packet per frame from the export start ({frame})");
        for (what, text) in [("608", &mcc), ("708", &only708)] {
            let doc = assembly_captions::mcc::parse(text).unwrap();
            let texts: Vec<&str> = doc.cues.iter().map(|c| c.text.as_str()).collect();
            assert_eq!(texts, ["Hello there", "Second caption"], "{mux} {what}");
            assert!(
                (doc.cues[0].start.seconds() - 0.8).abs() < 0.1,
                "{what}: {:?}",
                doc.cues.iter().map(|c| (c.start.seconds(), c.end.seconds())).collect::<Vec<_>>()
            );
        }
        // external oracle: ffprobe lists both caption tracks (608 decoded, 708 by its tag)
        if let Some(j) = probe(&out) {
            let tags: Vec<String> = j["streams"].as_array().unwrap().iter().map(|s| s["codec_tag_string"].as_str().unwrap_or("").to_string()).collect();
            assert!(tags.iter().any(|t| t == "c608") && tags.iter().any(|t| t == "c708"), "{mux}: {tags:?}");
        }
    }
}

/// A one-frame PNG still asked for in seconds (the end a hair past the next frame's start, as a
/// script computes it) writes one file, not `000` and `001`.
#[test]
fn one_frame_png_still_in_seconds_writes_one_file() {
    let mut s = demo();
    let dir = Scratch::new("oneframe");
    let fps = 24000.0 / 1001.0;
    let (a, b) = (30.0 / fps, 31.0 / fps + 0.0005);
    let path = dir.0.join("still.png").to_string_lossy().to_string();
    let r = s
        .execute(
            "file.exportMedia",
            json!({"path": path, "format": "png", "range": "custom", "startSeconds": a, "endSeconds": b, "audio": false, "wait": true}),
        )
        .unwrap();
    assert_eq!(r["result"]["frames"], 1, "{r}");
    assert_eq!(files_in(&dir.0), vec!["still000.png".to_string()]);
}

/// A waited export runs the host's `while_exporting` work as the file encodes (the CLI's picture checks), with the
/// export job already running, and answers like any waited export; with GPU rendering Off the work is left for
/// after the export (it would see graphics drawn on the CPU).
#[test]
fn waited_export_runs_the_hosts_work_while_it_encodes() {
    let dir = Scratch::new("while-exporting");
    let run = |gpu: &str, name: &str| {
        let mut s = demo();
        let saw = std::sync::Arc::new(std::sync::Mutex::new(None));
        let o = saw.clone();
        s.while_exporting = Some(Box::new(move |s: &mut Session| *o.lock().unwrap() = Some(s.jobs.len())));
        let p = json!({"path": dir.path(name), "format": "h264", "range": "custom", "startSeconds": 0.0, "endSeconds": 0.5, "settings": {"gpu": gpu}, "wait": true});
        let v = s.execute("file.exportMedia", p).unwrap();
        assert!(v["result"]["frames"].as_u64().unwrap_or(0) > 0, "{v}");
        (saw.lock().unwrap().take(), s.while_exporting.is_some())
    };
    assert_eq!(run("auto", "auto.mp4"), (Some(1), false));
    assert_eq!(run("off", "off.mp4"), (None, true));
}
