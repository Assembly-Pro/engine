use super::*;
use crate::podcast_replay::META_DIR;

fn tmp(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("appa-graphic-code-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn saved_session(root: &Path) -> Session {
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width": 320, "height": 180, "fps": 30})).unwrap();
    s.path = Some(root.join("show.assembly").to_string_lossy().into_owned());
    s
}

#[test]
fn capture_folders_sit_next_to_the_project_and_never_reuse_one() {
    let root = tmp("dirs");
    let project = root.join("show.assembly");
    let first = new_capture_dir(&project, "Bar chart / v2");
    assert_eq!(first, root.join("captures/Bar chart _ v2"));
    std::fs::create_dir_all(&first).unwrap();
    assert_eq!(new_capture_dir(&project, "Bar chart / v2"), root.join("captures/Bar chart _ v2 2"));
    assert_eq!(new_capture_dir(&project, "///").file_name().unwrap(), "___");
    assert_eq!(new_capture_dir(&project, "  ").file_name().unwrap(), "capture");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn the_repo_tools_are_found_in_dev_builds() {
    if std::env::var_os("APPA_CAPTURE_TOOLS").is_none() {
        assert!(tools_dir().unwrap().join("replay.mjs").is_file());
    }
}

#[test]
fn capture_refuses_before_writing_anything_when_it_cannot_run() {
    let root = tmp("refuse");
    let mut s = Session::default();
    s.execute("file.newSequence", json!({"width": 320, "height": 180, "fps": 30})).unwrap();
    let err = s.execute(CAPTURE, json!({"code": "<html></html>", "seconds": 2})).unwrap_err().to_string();
    assert!(err.contains("save the project first"), "{err}");
    s.path = Some(root.join("show.assembly").to_string_lossy().into_owned());
    assert!(s.execute(CAPTURE, json!({"seconds": 2})).unwrap_err().to_string().contains("code is required"));
    assert!(s.execute(CAPTURE, json!({"code": "<p>x</p>"})).unwrap_err().to_string().contains("seconds is required"));
    assert!(s.execute(CAPTURE, json!({"code": "<p>x</p>", "seconds": 2, "file": "../x.html"})).unwrap_err().to_string().contains("file is one file name"));
    assert!(!root.join("graphics").exists(), "nothing written for a refused call");
    let _ = std::fs::remove_dir_all(root);
}

/// A graphic placed from a hand-made capture folder (as tools/capture writes it), with its code file.
fn placed(s: &mut Session, root: &Path) -> (u64, u64) {
    let code_dir = root.join("graphics/Bob");
    std::fs::create_dir_all(&code_dir).unwrap();
    std::fs::write(code_dir.join("index.html"), "<div id=bob>Bob</div>").unwrap();
    let cap = root.join("captures/Bob");
    std::fs::create_dir_all(&cap).unwrap();
    let spec = json!({"format": "appa-comp-spec-1", "root": "Bob", "comps": {"Bob": {"size": [320, 180], "fps": 30, "duration": 2, "layers": [
        {"name": "Name", "text": {"text": "Bob", "size": 20}, "position": [40, 150]}]}}});
    std::fs::write(cap.join("spec.json"), spec.to_string()).unwrap();
    std::fs::write(cap.join("source.json"), json!({"path": code_dir.join("index.html"), "sha256": "abc"}).to_string()).unwrap();
    std::fs::write(cap.join("capture.json"), json!({"W": 320, "H": 180, "fps": 30, "t0": 0, "t1": 2}).to_string()).unwrap();
    let r = s.execute("podcast.graphic.replay", json!({"capture": cap.to_string_lossy(), "name": "Bob"})).unwrap();
    (r["items"][0].as_u64().unwrap(), r["clips"][0]["id"].as_u64().or(r["clips"][0].as_u64()).unwrap_or(0))
}

#[test]
fn read_hands_back_the_code_a_graphic_was_captured_from() {
    let root = tmp("read");
    let mut s = saved_session(&root);
    let (item, _) = placed(&mut s, &root);
    let r = s.execute(READ, json!({"item": item})).unwrap();
    assert_eq!(r["code"], "<div id=bob>Bob</div>");
    assert_eq!((r["file"].as_str(), r["seconds"].as_f64(), r["size"].clone()), (Some("index.html"), Some(2.0), json!([320, 180])));
    // a graphic not made from code says so
    s.execute("metadata.set", json!({"item": item, "fields": {META_DIR: ""}})).unwrap();
    assert!(s.execute(READ, json!({"item": item})).unwrap_err().to_string().contains("not made from code"));
    let _ = std::fs::remove_dir_all(root);
}

/// A tiny page captured for real: the engine's own no-browser renderer records it (no Node, no browser needed).
#[test]
fn capture_writes_the_code_and_a_capture_a_replay_places() {
    let root = tmp("real");
    let mut s = saved_session(&root);
    let page = "<html><body style=\"margin:0\"><div id=n style=\"position:absolute;left:20px;top:120px;font:600 24px sans-serif;color:#fff;animation:a 1s forwards\">Bob</div><style>@keyframes a{from{opacity:0}to{opacity:1}}</style></body></html>";
    let r = s.execute(CAPTURE, json!({"code": page, "seconds": 1, "name": "Bob"})).unwrap();
    assert!(Path::new(r["capture"].as_str().unwrap()).join("spec.json").is_file());
    let cap = std::fs::read_to_string(Path::new(r["capture"].as_str().unwrap()).join("capture.json")).unwrap();
    assert!(cap.contains("\"renderer\":\"no-browser\""));
    assert_eq!(std::fs::read_to_string(r["code"].as_str().unwrap()).unwrap(), page);
    assert_eq!(r["size"], json!([320, 180]));
    let placed = s.execute("podcast.graphic.replay", json!({"capture": r["capture"]})).unwrap();
    let item = placed["items"][0].as_u64().unwrap();
    // a change of that code keeps the graphic's size and writes new folders (the old code stays for Undo)
    let again = s.execute(CAPTURE, json!({"code": page.replace("Bob", "Bob Rivera"), "item": item})).unwrap();
    assert_eq!((again["item"].as_u64(), again["name"].as_str(), again["seconds"].as_f64()), (Some(item), Some("Bob"), Some(1.0)));
    assert_ne!(again["capture"], r["capture"]);
    let _ = std::fs::remove_dir_all(root);
}

/// A converted spec as the editor's converter writes it (`<capture>/editable/spec.json` + conversion.json).
fn editable(root: &Path, text: &str) -> PathBuf {
    let dir = root.join("captures/Bob/editable");
    std::fs::create_dir_all(&dir).unwrap();
    let spec = json!({"format": "appa-comp-spec-1", "root": "Bob", "comps": {"Bob": {"size": [320, 180], "fps": 30, "duration": 2, "layers": [
        {"name": "Name", "text": {"text": text, "size": 20}, "position": [40, 150]}, {"name": "Bar", "solid": {"color": "#ffffff", "size": [100, 4]}, "position": [40, 160]}]}}});
    std::fs::write(dir.join("spec.json"), spec.to_string()).unwrap();
    std::fs::write(dir.join("conversion.json"), json!({"route": "capture"}).to_string()).unwrap();
    dir.join("spec.json")
}

fn clips_of(s: &Session, item: u64) -> Vec<u64> {
    s.active_sequence().into_iter().flat_map(|q| q.video_tracks.iter().flat_map(|t| &t.items)).filter(|c| c.item.0 == item).map(|c| c.id.0).collect()
}

fn layer_names(s: &mut Session, item: u64) -> Vec<String> {
    let spec = s.execute("podcast.graphic.toSpec", json!({"item": item})).unwrap()["spec"].clone();
    let root = spec["root"].as_str().unwrap().to_string();
    spec["comps"][&root]["layers"].as_array().unwrap().iter().filter_map(|l| l["name"].as_str().map(str::to_string)).collect()
}

/// Chat's Apply of a graphic converted before placing (chat-gundo): ONE undo step that places the editable layers,
/// marked converted (so the editor's watcher leaves it alone), and one Undo takes the whole graphic away.
#[test]
fn an_editable_capture_is_placed_converted_in_one_undo_step() {
    let root = tmp("editable");
    let mut s = saved_session(&root);
    let (_, _) = placed(&mut s, &root); // writes the capture folder (and places a first graphic)
    let spec = editable(&root, "Bob Rivera");
    let depth = s.history.undo.len();
    let r = s
        .execute("podcast.graphic.replay", json!({"capture": root.join("captures/Bob").to_string_lossy(), "name": "Bob", "editable": spec.to_string_lossy()}))
        .unwrap();
    assert_eq!(r["editable"], true);
    assert_eq!(s.history.undo.len(), depth + 1, "Apply is one undo step");
    let item = r["items"][0].as_u64().unwrap();
    assert_eq!(layer_names(&mut s, item), vec!["Name", "Bar"], "the converted layers, not the capture's");
    let meta = s.execute("metadata.get", json!({"item": item})).unwrap()["metadata"].clone();
    assert!(meta["convert.sha256"].as_str().is_some_and(|v| v.len() == 64), "{meta}");
    assert_eq!(meta["convert.route"], "capture");
    assert!(meta["convert.dir"].as_str().unwrap().ends_with("editable"));
    assert!(meta["capture.dir"].as_str().unwrap().ends_with("captures/Bob"));
    assert_eq!(clips_of(&s, item).len(), 1);
    s.execute("edit.undo", json!({})).unwrap();
    assert!(clips_of(&s, item).is_empty(), "one Undo removes the graphic");
    let _ = std::fs::remove_dir_all(root);
}

/// The converter could not make it editable: the playable replay, labelled "Not editable yet", the reason kept (so
/// the watcher does not retry it), still one undo step.
#[test]
fn a_capture_that_could_not_be_converted_is_placed_labelled_in_one_step() {
    let root = tmp("noteditable");
    let mut s = saved_session(&root);
    placed(&mut s, &root);
    let depth = s.history.undo.len();
    let r = s
        .execute("podcast.graphic.replay", json!({"capture": root.join("captures/Bob").to_string_lossy(), "name": "Bob", "not_editable": "pixels only"}))
        .unwrap();
    assert_eq!(r["not_editable"], "pixels only");
    assert_eq!(s.history.undo.len(), depth + 1);
    let item = r["items"][0].as_u64().unwrap();
    assert_eq!(s.project.item(assembly_project::ItemId(item)).unwrap().name, "Bob - Not editable yet");
    let meta = s.execute("metadata.get", json!({"item": item})).unwrap()["metadata"].clone();
    assert_eq!(meta["convert.error"], "pixels only");
    assert!(meta.get("convert.sha256").is_none_or(|v| v == ""), "{meta}");
}

/// "Change a graphic Chat made": the recaptured, converted code swaps into the same clip as ONE step, marked
/// converted; Undo gives back the graphic as it was (and a piece that cannot be converted is labelled, then unlabelled
/// again by a later change that converts).
#[test]
fn a_changed_graphic_swaps_in_converted_in_one_step() {
    let root = tmp("change");
    let mut s = saved_session(&root);
    let (item, _) = placed(&mut s, &root);
    let clip = clips_of(&s, item)[0];
    let spec = editable(&root, "Bob Rivera");
    let cap = root.join("captures/Bob").to_string_lossy().into_owned();
    let depth = s.history.undo.len();
    let r = s.execute("podcast.graphic.replay", json!({"capture": cap, "item": item, "editable": spec.to_string_lossy()})).unwrap();
    assert_eq!((r["replaced"].as_bool(), r["editable"].as_bool()), (Some(true), Some(true)));
    assert_eq!(s.history.undo.len(), depth + 1);
    assert_eq!(clips_of(&s, item), vec![clip], "same clip");
    assert_eq!(layer_names(&mut s, item), vec!["Name", "Bar"]);
    assert!(s.execute("metadata.get", json!({"item": item})).unwrap()["metadata"]["convert.sha256"].as_str().is_some_and(|v| !v.is_empty()));
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(layer_names(&mut s, item), vec!["Name"], "Undo: the graphic as it was");
    // not editable: labelled, one step; a later converted change takes the label off
    let depth = s.history.undo.len();
    s.execute("podcast.graphic.replay", json!({"capture": cap, "item": item, "not_editable": "no layers"})).unwrap();
    assert_eq!(s.history.undo.len(), depth + 1, "swap + labels are one step");
    let name = |s: &Session| s.project.item(assembly_project::ItemId(item)).unwrap().name.clone();
    assert_eq!(name(&s), "Bob - Not editable yet");
    let clip_name = |s: &Session| s.active_sequence().and_then(|q| q.find_item(assembly_project::ClipId(clip)).map(|c| c.1.name.clone()));
    assert_eq!(clip_name(&s).as_deref(), Some("Bob - Not editable yet"));
    s.execute("podcast.graphic.replay", json!({"capture": cap, "item": item, "editable": spec.to_string_lossy()})).unwrap();
    assert_eq!(name(&s), "Bob");
    let _ = std::fs::remove_dir_all(root);
}

/// The converter is run as `node auto.mjs --capture <dir> --name <name>`; its last line says what it made, a failure
/// or a hang (stopped at the limit) is a reason, never a crash. Skipped without Node.
#[test]
fn convert_capture_reads_the_converters_answer_and_stops_a_hang() {
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("skipped: no node");
        return;
    }
    let root = tmp("convert");
    let cap = root.join("captures/Bob");
    std::fs::create_dir_all(&cap).unwrap();
    let spec = editable(&root, "Bob");
    let conv = |tag: &str, body: &str| {
        let d = root.join(tag);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("auto.mjs"), body).unwrap();
        d
    };
    let ok = conv(
        "ok",
        &format!(
            "const a=process.argv;console.error('[convert] log');console.log(JSON.stringify({{spec:{:?},layers:a[a.indexOf('--name')+1]==='Bob'?2:0}}));",
            spec.to_string_lossy()
        ),
    );
    let limit = std::time::Duration::from_secs(20);
    assert_eq!(convert_capture(&ok, &cap, "Bob", limit), Converted::Editable(spec.clone(), 2));
    let none = conv("none", "console.log(JSON.stringify({error:'pixels only (no layer to edit)'}));process.exit(1);");
    assert_eq!(convert_capture(&none, &cap, "Bob", limit), Converted::NotEditable("pixels only (no layer to edit)".into()));
    let crash = conv("crash", "throw new Error('boom');");
    assert!(matches!(convert_capture(&crash, &cap, "Bob", limit), Converted::NotEditable(w) if w.contains("boom")));
    let hang = conv("hang", "setInterval(()=>{},1000);");
    let t = std::time::Instant::now();
    assert!(matches!(convert_capture(&hang, &cap, "Bob", std::time::Duration::from_secs(1)), Converted::NotEditable(w) if w.contains("longer than")));
    assert!(t.elapsed() < std::time::Duration::from_secs(10));
    let _ = std::fs::remove_dir_all(root);
}

/// A capture is reused only for the same page files, options and route: the earlier capture's own files are taken over with
/// their folder path made the new folder's, and nothing is reused when a JSON file would still name the old folder.
#[test]
fn an_unchanged_page_reuses_its_capture_with_paths_moved() {
    // a resolved folder (as the given path and the disk's are the same, each is moved once)
    let root = std::fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("appa-capture-reuse-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (page_dir, tools, captures) = (root.join("titles/bg"), root.join("tools"), root.join("project/captures"));
    for d in [&page_dir, &tools, &captures] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(tools.join("capture.mjs"), "// tool").unwrap();
    std::fs::write(page_dir.join("index.html"), "<p>hi</p>").unwrap();
    std::fs::write(page_dir.join("logo.svg"), "<svg/>").unwrap();
    let page = page_dir.join("index.html").to_string_lossy().into_owned();
    let opts = vec!["--seconds".to_string(), "3".to_string()];
    let first = captures.join("bg");
    const ROUTE: &str = "built-in renderer, browser fallback";
    let key = capture_key_for(&page, &first, &opts, Some(&tools), ROUTE, true).unwrap();
    // what a capture writes: frames named by absolute path, plus a file the replay adds later (not taken over)
    std::fs::create_dir_all(&first).unwrap();
    let frame = first.join("flat_0_00000.png");
    std::fs::write(&frame, [1u8, 2, 3]).unwrap();
    std::fs::write(first.join("spec.json"), json!({"src": frame.to_string_lossy()}).to_string()).unwrap();
    std::fs::write(first.join(CAPTURE_KEY), json!({"key": key, "files": ["flat_0_00000.png", "spec.json"], "out": "{\"id\":\"bg\"}\n"}).to_string()).unwrap();
    std::fs::create_dir_all(first.join("editable")).unwrap();
    std::fs::write(first.join("editable/spec.json"), "{}").unwrap();

    // same files, same options: the same key, and the capture is taken over
    let second = captures.join("bg 2");
    assert_eq!(capture_key_for(&page, &second, &opts, Some(&tools), ROUTE, true).as_deref(), Some(key.as_str()));
    let out = reuse_capture(&key, &second).expect("reused");
    assert!(out.contains("\"reused\":\"bg\"") && out.ends_with("{\"id\":\"bg\"}\n"), "{out}");
    assert_eq!(std::fs::read(second.join("flat_0_00000.png")).unwrap(), vec![1u8, 2, 3]);
    let spec = std::fs::read_to_string(second.join("spec.json")).unwrap();
    assert_eq!(spec, json!({"src": second.join("flat_0_00000.png").to_string_lossy()}).to_string());
    assert!(!second.join("editable").exists(), "only the capture's own files");
    // into a folder that exists: never
    assert!(reuse_capture(&key, &second).is_none());

    // any change to the page's folder or the options: another key
    std::fs::write(page_dir.join("logo.svg"), "<svg width='2'/>").unwrap();
    assert_ne!(capture_key_for(&page, &second, &opts, Some(&tools), ROUTE, true).as_deref(), Some(key.as_str()));
    std::fs::write(page_dir.join("logo.svg"), "<svg/>").unwrap();
    assert_ne!(capture_key_for(&page, &second, &["--seconds".to_string(), "4".to_string()], Some(&tools), ROUTE, true).as_deref(), Some(key.as_str()));
    // the other route (built-in renderer off): another key, so a browser capture never stands in for a built-in one
    assert_ne!(capture_key_for(&page, &second, &opts, Some(&tools), "browser", true).as_deref(), Some(key.as_str()));
    std::fs::write(tools.join("capture.mjs"), "// tool v2").unwrap();
    assert_ne!(capture_key_for(&page, &second, &opts, Some(&tools), ROUTE, true).as_deref(), Some(key.as_str()));
    // a URL, or a page folder holding the captures: never reused
    assert!(capture_key_for("https://example.com/a.html", &second, &opts, Some(&tools), ROUTE, true).is_none());
    let inside = root.join("project/page.html").to_string_lossy().into_owned();
    assert!(capture_key_for(&inside, &second, &opts, Some(&tools), ROUTE, true).is_none());

    // a JSON file that names the old folder in a form not moved (another absolute prefix): nothing reused, nothing left
    std::fs::write(first.join("spec.json"), json!({"src": "/elsewhere/project/captures/bg/flat_0_00000.png"}).to_string()).unwrap();
    std::fs::remove_dir_all(&second).unwrap(); // (a good copy would be taken over instead)
    let third = captures.join("bg 3");
    assert!(reuse_capture(&key, &third).is_none());
    assert!(!third.exists());
    let _ = std::fs::remove_dir_all(&root);
}

/// bench episode (2026-12-03): a thumbnail page in `graphics/thumb/` showed `../img/thumb.png`; the image changed, the page did
/// not, and the replay reused the old capture (the key hashed only the page's folder). The key now also covers every
/// file the page loaded, wherever it is: a changed image outside the folder records again, an unchanged one is reused.
#[test]
fn an_image_outside_the_page_folder_that_changed_is_captured_again() {
    if !nobrowser_on() {
        return;
    }
    let root = std::fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("appa-capture-deps-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (page_dir, img_dir, captures) = (root.join("graphics/thumb"), root.join("graphics/img"), root.join("project/captures"));
    for d in [&page_dir, &img_dir, &captures] {
        std::fs::create_dir_all(d).unwrap();
    }
    let png = |rgb: [u8; 3]| assembly_export::encode_png([rgb[0], rgb[1], rgb[2], 255].repeat(64 * 36), 64, 36).unwrap();
    std::fs::write(img_dir.join("thumb.png"), png([200, 30, 30])).unwrap();
    std::fs::write(
        page_dir.join("index.html"),
        "<!doctype html><html><body style=\"margin:0;background:transparent\"><img src=\"../img/thumb.png?v=1\" style=\"width:64px;height:36px\"></body></html>",
    )
    .unwrap();
    let page = page_dir.join("index.html").to_string_lossy().into_owned();
    let opts: Vec<String> = ["--seconds", "0.1", "--size", "64x36"].iter().map(|x| x.to_string()).collect();

    let first = capture_page(&page, &captures.join("thumb"), &opts).expect("recorded");
    assert!(!first.contains("\"reused\""), "{first}");
    let key: Value = serde_json::from_slice(&std::fs::read(captures.join("thumb").join(CAPTURE_KEY)).unwrap()).unwrap();
    let deps = key["deps"].as_object().expect("deps listed");
    assert!(deps.keys().any(|k| k.ends_with("graphics/img/thumb.png")), "the image outside the page folder is listed: {key}");
    // unchanged: reused
    let again = capture_page(&page, &captures.join("thumb 2"), &opts).unwrap();
    assert!(again.contains("\"reused\":\"thumb\""), "{again}");
    // the image changed, the page did not: recorded again (before: reused, the stale picture)
    std::fs::write(img_dir.join("thumb.png"), png([30, 200, 30])).unwrap();
    let changed = capture_page(&page, &captures.join("thumb 3"), &opts).unwrap();
    assert!(!changed.contains("\"reused\""), "a changed image outside the page folder must record again: {changed}");

    // a layout page (`page.place`, combine 12-03) takes the same rule on its own route: never a replay's capture
    let laid = capture_layout_page(&page, &captures.join("page thumb"), &opts).unwrap();
    assert!(!laid.contains("\"reused\""), "a layout page never takes a replay's capture: {laid}");
    let laid_again = capture_layout_page(&page, &captures.join("page thumb 2"), &opts).unwrap();
    assert!(laid_again.contains("\"reused\":\"page thumb\""), "{laid_again}");
    std::fs::write(img_dir.join("thumb.png"), png([30, 30, 200])).unwrap();
    let laid_changed = capture_layout_page(&page, &captures.join("page thumb 3"), &opts).unwrap();
    assert!(!laid_changed.contains("\"reused\""), "a changed image outside the layout page's folder must record again: {laid_changed}");
    let _ = std::fs::remove_dir_all(&root);
}

/// crab bench (2026-12-17): 29 pages shared one folder (`s1_1.html` ... loading `lib.js` and their own `sN.js`); the key
/// hashed the whole folder, so editing one scene's script captured all 29 again. A built-in capture is keyed by the
/// files its page loaded: a page whose own files did not change is reused, one whose script (or shared script) changed
/// records again, and a file a page asked for that was missing then made later records it again too.
#[test]
fn pages_sharing_a_folder_record_again_only_when_a_file_they_load_changed() {
    if !nobrowser_on() {
        return;
    }
    let root = std::fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("appa-capture-shared-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (pages, captures) = (root.join("pages"), root.join("project/captures"));
    for d in [&pages, &captures] {
        std::fs::create_dir_all(d).unwrap();
    }
    let html = |n: &str| {
        format!(
            "<!doctype html><html><body style=\"margin:0;background:#000\"><div id=\"b\" style=\"width:32px;height:18px\"></div><script src=\"lib.js\"></script><script src=\"{n}.js\"></script></body></html>"
        )
    };
    std::fs::write(pages.join("a.html"), html("a")).unwrap();
    std::fs::write(pages.join("b.html"), html("b") + "<script src=\"later.js\"></script>").unwrap();
    std::fs::write(pages.join("lib.js"), "var C = '#c00';").unwrap();
    std::fs::write(pages.join("a.js"), "document.getElementById('b').style.background = C;").unwrap();
    std::fs::write(pages.join("b.js"), "document.getElementById('b').style.background = '#0c0';").unwrap();
    let opts: Vec<String> = ["--seconds", "0.1", "--size", "32x18"].iter().map(|x| x.to_string()).collect();
    let page = |n: &str| pages.join(format!("{n}.html")).to_string_lossy().into_owned();
    let mut round = 0;
    let mut build = |n: &str| {
        round += 1;
        capture_page(&page(n), &captures.join(format!("{n} {round}")), &opts).expect("captured")
    };
    for n in ["a", "b"] {
        assert!(!build(n).contains("\"reused\""));
    }
    let key: Value = serde_json::from_slice(&std::fs::read(captures.join("a 1").join(CAPTURE_KEY)).unwrap()).unwrap();
    assert!(key["deps"].as_object().is_some_and(|d| d.keys().any(|k| k.ends_with("pages/a.js")) && d.keys().any(|k| k.ends_with("pages/a.html"))), "{key}");
    // nothing changed: both reused
    assert!(build("a").contains("\"reused\""));
    assert!(build("b").contains("\"reused\""));
    // b's own script changed: a is still reused, b records again (before: both recorded, the whole folder was the key)
    std::fs::write(pages.join("b.js"), "document.getElementById('b').style.background = '#00c';").unwrap();
    assert!(build("a").contains("\"reused\""), "a does not load b.js");
    assert!(!build("b").contains("\"reused\""), "b's script changed");
    // a file in the folder no page loads: both reused
    std::fs::write(pages.join("notes.txt"), "draft").unwrap();
    assert!(build("a").contains("\"reused\""));
    assert!(build("b").contains("\"reused\""));
    // the shared script changed: both pages that load it record again
    std::fs::write(pages.join("lib.js"), "var C = '#cc0';").unwrap();
    assert!(!build("a").contains("\"reused\""));
    assert!(!build("b").contains("\"reused\""));
    // b asked for later.js, which was missing: made now, b records again; a never asked for it
    std::fs::write(pages.join("later.js"), "document.body.style.background = '#fff';").unwrap();
    assert!(build("a").contains("\"reused\""));
    assert!(!build("b").contains("\"reused\""), "a file the page asked for appeared");
    let _ = std::fs::remove_dir_all(&root);
}

/// A rebuild re-captures a page into `<name> N`: the save after it deletes the earlier captures of that name nothing
/// uses any more, and only those (one still used by an older version or another project file stays; other names,
/// newer folders, folders that hold no capture and anything outside `captures/` stay).
#[test]
fn a_save_after_a_recapture_clears_the_old_unused_captures_of_that_page_only() {
    let root = tmp("sweep");
    let mut s = saved_session(&root);
    let caps = root.join("captures");
    let made = |n: &str| {
        let d = caps.join(n);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("capture.json"), "{}").unwrap();
        d
    };
    let (unused, in_old_version, in_other_file, other_name) = (made("card"), made("card 2"), made("card 4"), made("cardigan"));
    let not_a_capture = caps.join("card 5");
    std::fs::create_dir_all(&not_a_capture).unwrap();
    let footage = root.join("footage");
    std::fs::create_dir_all(&footage).unwrap();
    std::fs::write(root.join("other.assembly"), format!("{{\"x\":\"{}/frame_1.png\"}}", in_other_file.display())).unwrap();
    // an older version of the edit still uses "card 2"
    let old = s.state.active_sequence.unwrap();
    s.execute("metadata.set", json!({"item": old.0, "fields": {META_DIR: in_old_version.to_string_lossy(), "appa.version": "1"}})).unwrap();
    // the page captured again: a new folder, used by the newest version
    let new = new_capture_dir(&root.join("show.assembly"), "card");
    assert_eq!(new, caps.join("card 3"));
    made("card 3");
    let newer = made("card 9");
    s.execute("file.newSequence", json!({"width": 320, "height": 180, "fps": 30})).unwrap();
    let v2 = s.state.active_sequence.unwrap();
    s.execute("metadata.set", json!({"item": v2.0, "fields": {META_DIR: new.to_string_lossy(), "appa.version": "2"}})).unwrap();
    assert!(unused.is_dir(), "nothing is cleared before the save");
    s.execute("file.save", json!({})).unwrap();
    assert!(!unused.exists(), "the old capture nothing uses is gone");
    for kept in [&in_old_version, &in_other_file, &other_name, &not_a_capture, &new, &newer, &footage] {
        assert!(kept.is_dir(), "{} kept", kept.display());
    }
    // a save with nothing captured again clears nothing
    s.execute("metadata.set", json!({"item": old.0, "fields": {META_DIR: ""}})).unwrap();
    s.execute("file.save", json!({})).unwrap();
    assert!(in_old_version.is_dir());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_missing_page_says_page_not_found() {
    let root = tmp("missing");
    let page = root.join("gone.html");
    let err = record_page(page.to_str().unwrap(), &root.join("cap"), &["--seconds".into(), "1".into()]).unwrap_err();
    assert_eq!(err, format!("page not found: {}", page.display()));
    let _ = std::fs::remove_dir_all(root);
}
