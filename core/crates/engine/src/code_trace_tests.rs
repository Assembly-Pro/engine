//! LARP-29: live code — traces (parsing, cache, helper runs) and the typing / drawing schedule.
use super::*;

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("code-trace-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A tiny valid PNG of `w`x`h`.
fn png(path: &Path, w: u32, h: u32, rgba: [u8; 4]) {
    image::RgbaImage::from_pixel(w, h, image::Rgba(rgba)).save(path).unwrap();
}

/// A trace folder with `n` snapshots (lines from `lines`) and a final picture.
fn trace_dir(dir: &Path, lines: &[usize]) -> String {
    let mut snaps = Vec::new();
    for (k, l) in lines.iter().enumerate() {
        let name = format!("snap_{k:03}.png");
        png(&dir.join(&name), 4, 4, [k as u8, 0, 0, 255]);
        snaps.push(serde_json::json!({"file": name, "call": k * 10, "line": l, "op": "fillRect", "top": {"file": "draw.js", "line": l}}));
    }
    let fin = format!("snap_{:03}.png", lines.len());
    png(&dir.join(&fin), 4, 4, [255, 255, 255, 255]);
    let j = serde_json::json!({"format": FORMAT, "canvas": "cv", "t": 0.5, "size": [4, 4], "calls": lines.len() * 10 + 1,
        "focus": {"file": "draw.js", "first": 10, "last": 20}, "snaps": snaps, "final": fin});
    let text = j.to_string();
    std::fs::write(dir.join("trace.json"), &text).unwrap();
    text
}

#[test]
fn traces_parse_and_hostile_ones_are_refused_or_trimmed() {
    let d = tmp("parse");
    let text = trace_dir(&d, &[10, 12, 15]);
    let t = parse_trace(&d, "k", &text).unwrap();
    assert_eq!(t.snaps.len(), 4, "three snapshots and the finished picture");
    assert_eq!(t.snaps.iter().map(|s| s.call).collect::<Vec<_>>(), vec![0, 10, 20, 30]);
    assert_eq!((t.snap_line(0), t.snap_line(1), t.snap_line(3)), (Some(0), Some(2), None));
    assert!(t.useful());
    // hostile: wrong format, bad sizes, files outside the folder / not snapshots / missing, out of order, junk
    for bad in [
        "not json",
        "{}",
        r#"{"format":"appa-code-trace-1","calls":5,"size":[0,4],"snaps":[]}"#,
        r#"{"format":"appa-code-trace-1","calls":5,"size":[99999,4],"snaps":[]}"#,
        r#"{"format":"appa-code-trace-1","calls":5,"size":[4,4],"snaps":[{"file":"../snap_000.png","call":1}]}"#,
        r#"{"format":"appa-code-trace-1","calls":5,"size":[4,4],"snaps":[{"file":"trace.json","call":1}],"final":"/etc/passwd"}"#,
        r#"{"format":"appa-code-trace-1","calls":5,"size":[4,4],"snaps":[{"file":"snap_999.png","call":1}]}"#,
        r#"{"format":"appa-code-trace-1","calls":-1,"size":[4,4],"snaps":[]}"#,
    ] {
        assert!(parse_trace(&d, "k", bad).is_err(), "{bad}");
    }
    let odd = r#"{"format":"appa-code-trace-1","calls":50,"size":[4,4],"focus":{"file":"x","first":9,"last":2},
        "snaps":[{"file":"snap_001.png","call":20,"line":18446744073709551615,"op":"<script>fillRect","top":{"file":"a","line":-3}},
                 {"file":"snap_000.png","call":3},{"file":"snap_002.png","call":99999}]}"#;
    let t = parse_trace(&d, "k", odd).unwrap();
    assert_eq!(t.snaps.len(), 1, "out of order and past the call count: dropped");
    assert_eq!((t.snaps[0].op.as_str(), t.snaps[0].top.clone(), t.focus.clone()), ("scriptfillRect", None, None));
    assert_eq!(t.snap_line(0), None);
    assert!(!t.useful());
    // too many snapshots: capped
    let many: Vec<Value> = (0..500).map(|k| serde_json::json!({"file": "snap_000.png", "call": k})).collect();
    let j = serde_json::json!({"format": FORMAT, "calls": 1000, "size": [4, 4], "snaps": many}).to_string();
    assert!(parse_trace(&d, "k", &j).unwrap().snaps.len() <= MAX_SNAPS);
    let _ = std::fs::remove_dir_all(d);
}

/// The circle / split / pieces page: lines 0 (clear), 2 (circle), 4 (split), then a loop over lines 6–7 (6 fills
/// pieces, 7 strokes their edges), 3 passes.
fn page_snaps() -> Vec<Option<usize>> {
    vec![Some(0), Some(2), Some(4), Some(6), Some(7), Some(6), Some(7), Some(6), Some(7), None]
}

#[test]
fn snapshots_follow_the_lines_typed_in_call_order_and_loops_wait_for_their_body() {
    let lines = vec![10usize; 9]; // 9 lines, 10 characters each
    let s = Schedule::new(&page_snaps(), &lines);
    let total: usize = lines.iter().sum();
    let mut last_snap: Option<usize> = None;
    let mut last_typed = 0usize;
    let mut seen_loop_play = false;
    for i in 0..=1000 {
        let a = s.at(i as f64 / 1000.0);
        assert!(a.typed >= last_typed, "the code only grows");
        assert!(a.snap >= last_snap, "the picture only moves forward, in call order");
        last_typed = a.typed;
        last_snap = a.snap;
        let lines_in = a.typed / 10; // complete lines typed
        if let Some(k) = a.snap {
            // every snapshot shown so far needs only lines already typed (except the final one, at the end)
            for j in 0..=k {
                if let Some(l) = page_snaps()[j] {
                    assert!(l < lines_in.max(1) || a.typed == total, "snapshot {j} (line {l}) shown with {lines_in} lines in");
                }
            }
        }
        // the loop's first pass shows as its lines go in; its other passes play once its whole body (lines 6–7) is in
        if a.snap.is_some_and(|k| (4..=8).contains(&k)) {
            assert!(lines_in >= 8, "loop body typed first: {lines_in}");
            if a.playing {
                seen_loop_play = true;
                assert_eq!(a.exec, page_snaps()[a.snap.unwrap()], "the executing line is the snapshot's own");
            }
        }
        if a.typed < 30 {
            assert!(a.snap.is_none_or(|k| k == 0), "before the circle's line nothing but the clear");
        }
    }
    assert!(seen_loop_play);
    // circle then split then pieces: in that order, each right after its line
    let first_at = |k: usize| (0..=1000).map(|i| i as f64 / 1000.0).find(|p| s.at(*p).snap.is_some_and(|x| x >= k)).unwrap();
    assert!(first_at(1) < first_at(2) && first_at(2) < first_at(3));
    assert!(s.at(first_at(1)).typed >= 30 && s.at(first_at(2)).typed >= 50);
    // the end: everything typed, the finished picture
    let end = s.at(1.0);
    assert_eq!((end.typed, end.snap, end.playing), (total, Some(9), false));
    assert_eq!(s.at(f64::NAN), end);
}

#[test]
fn no_lines_typed_is_a_snapshot_flip_and_no_snapshots_is_typing_only() {
    let flip = Schedule::new(&page_snaps(), &[]);
    let shown: Vec<Option<usize>> = (0..=20).map(|i| flip.at(i as f64 / 20.0).snap).collect();
    assert_eq!(shown.first().copied().flatten(), Some(0));
    assert!(shown.windows(2).all(|w| w[0] <= w[1]));
    assert_eq!(shown.last().copied().flatten(), Some(9));
    let typing = Schedule::new(&[], &[5, 5]);
    assert_eq!(typing.at(0.5).typed, 5);
    assert_eq!(typing.at(0.5).snap, None);
    assert_eq!(typing.at(1.0).typed, 10);
    let empty = Schedule::new(&[], &[]);
    assert_eq!(empty.at(0.5), LiveAt::default());
    // lines past what is typed (shed at speed) wait for the end of the typing
    let shed = Schedule::new(&[Some(0), Some(5), Some(1)], &[4, 4]);
    let a = (0..=100).map(|i| shed.at(i as f64 / 100.0)).find(|a| a.snap == Some(1)).unwrap();
    assert_eq!(a.typed, 8, "snapshot of line 5 (not typed at this speed) only after all the typing");
}

#[test]
fn the_cache_keeps_to_its_bound_least_recently_used_first() {
    let cache = tmp("evict");
    let mk = |name: &str, bytes: usize, age: u64| {
        let d = cache.join(name);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("snap_000.png"), vec![0u8; bytes]).unwrap();
        std::fs::write(d.join("trace.json"), b"{}").unwrap();
        let f = std::fs::File::options().write(true).open(d.join("trace.json")).unwrap();
        f.set_modified(SystemTime::now() - Duration::from_secs(age)).unwrap();
    };
    let names: Vec<String> = (0..5).map(|i| format!("{i:032x}")).collect();
    for (i, n) in names.iter().enumerate() {
        mk(n, 1000, 100 - i as u64 * 10); // 0 oldest
    }
    std::fs::create_dir_all(cache.join("not-ours")).unwrap();
    std::fs::write(cache.join("not-ours").join("x"), vec![0u8; 5000]).unwrap();
    // keep the oldest: it stays though it is least recently used
    let left = evict(&cache, 3100, Some(names[0].as_str()));
    assert!(left <= 3100, "{left}");
    assert!(cache.join(&names[3]).is_dir(), "only as many as needed go");
    assert!(cache.join(&names[0]).is_dir(), "kept");
    assert!(!cache.join(&names[1]).exists() && !cache.join(&names[2]).exists(), "oldest go first");
    assert!(cache.join(&names[4]).is_dir(), "newest stays");
    assert!(cache.join("not-ours").is_dir(), "other folders are never touched");
    // touching makes an entry recent
    touch(&cache.join(&names[3]));
    let _ = evict(&cache, 1100, None);
    assert!(cache.join(&names[3]).is_dir() && !cache.join(&names[4]).exists());
    let _ = std::fs::remove_dir_all(cache);
}

/// A capture folder whose page has canvas `cv` (raster 8x6) and a script.
fn capture(dir: &Path, script: &str) -> PathBuf {
    let page = dir.join("page.html");
    std::fs::write(&page, "<canvas id=cv width=8 height=6></canvas><script src=draw.js></script>").unwrap();
    std::fs::write(dir.join("draw.js"), script).unwrap();
    let raster = dir.join("raster_0.png");
    png(&raster, 8, 6, [0, 0, 0, 0]);
    let cap = serde_json::json!({"format": "appa-capture-1", "W": 64, "H": 48, "fps": 30, "t0": 1.0, "control": "fn:renderAt", "unit": "s",
        "rasters": {"#cv|canvas": {"file": raster, "box": [0, 0, 8, 6]}}, "frames": []});
    std::fs::write(dir.join("capture.json"), cap.to_string()).unwrap();
    std::fs::write(dir.join("source.json"), serde_json::json!({"path": page}).to_string()).unwrap();
    std::fs::write(dir.join("loaded.json"), serde_json::json!([dir.join("draw.js")]).to_string()).unwrap();
    page
}

#[test]
fn requests_come_from_the_capture_and_key_on_the_code_and_the_time() {
    let d = tmp("req");
    let page = capture(&d, "function renderAt(t) {}\n");
    let ex = crate::code_source::Excerpt { file: "draw.js".into(), func: "renderAt".into(), first_line: 1, lines: vec!["function renderAt(t) {}".into()] };
    let r = Request::for_capture(&d, None, "cv", 0.51, Some(&ex)).unwrap();
    assert_eq!(r.page, page);
    assert_eq!((r.size, r.snap_size, r.control.as_str(), r.fps), ((64, 48), Some((8, 6)), "fn:renderAt", 30.0));
    assert!((r.t - (1.0 + 15.0 / 30.0)).abs() < 1e-9, "page time on the frame grid: {}", r.t);
    assert_eq!(r.focus, Some(Focus { file: "draw.js".into(), first: 1, last: 1 }));
    let k = r.key();
    assert_eq!(k.len(), 32);
    assert_eq!(Request::for_capture(&d, None, "cv", 0.51, Some(&ex)).unwrap().key(), k, "stable");
    assert_ne!(Request::for_capture(&d, None, "cv", 0.9, Some(&ex)).unwrap().key(), k, "another frame");
    std::fs::write(d.join("draw.js"), "function renderAt(t) { /* changed */ }\n").unwrap();
    std::thread::sleep(Duration::from_millis(20));
    assert_ne!(Request::for_capture(&d, None, "cv", 0.51, Some(&ex)).unwrap().key(), k, "the code changed");
    // not a canvas of the capture / hostile ids and times
    assert!(Request::for_capture(&d, None, "nope", 0.5, None).is_none());
    assert!(Request::for_capture(&d, None, "../cv", 0.5, None).is_none());
    assert!(Request::for_capture(&d, None, "cv", f64::NAN, None).is_none());
    let nothing = tmp("nothing");
    assert!(Request::for_capture(&nothing, None, "cv", 0.5, None).is_none());
    let _ = std::fs::remove_dir_all(nothing);
    let _ = std::fs::remove_dir_all(d);
}

/// A tracer whose "Node" is the shell running `script` as trace.mjs.
#[cfg(unix)]
fn fake_tracer(tag: &str, script: &str, timeout: Duration) -> (Tracer, PathBuf, Request) {
    let d = tmp(tag);
    let tools = d.join("tools");
    std::fs::create_dir_all(&tools).unwrap();
    std::fs::write(tools.join("trace.mjs"), script).unwrap();
    std::fs::write(tools.join("capture.mjs"), "").unwrap();
    let cap = d.join("cap");
    std::fs::create_dir_all(&cap).unwrap();
    capture(&cap, "function renderAt(t) {}\n");
    let req = Request::for_capture(&cap, None, "cv", 0.0, None).unwrap();
    let cfg = Config { cache: Some(d.join("cache")), run: true, max_bytes: MAX_CACHE_BYTES, timeout, tools: Some(tools), node: Some("/bin/sh".into()) };
    (Tracer::new(cfg), d, req)
}

#[cfg(unix)]
#[test]
fn helper_failures_and_timeouts_are_remembered_never_retried_in_a_loop_and_leave_nothing() {
    let (t, d, req) = fake_tracer("fail", "echo '{\"error\":\"the page has no canvas #cv\"}'; exit 1\n", Duration::from_secs(20));
    assert!(t.ready(&req).is_none(), "never blocks");
    assert!(t.wait_idle(Duration::from_secs(20)));
    assert_eq!(t.status(&req.key()), Status::Failed("the page has no canvas #cv".into()));
    assert!(t.ready(&req).is_none());
    assert_eq!(t.usage().1 + t.usage().2, 0, "a failure is not run again");
    let cache = d.join("cache");
    assert_eq!(std::fs::read_dir(&cache).map(|r| r.count()).unwrap_or(0), 0, "no leftovers");
    let _ = std::fs::remove_dir_all(&d);

    let started = Instant::now();
    let (t, d, req) = fake_tracer("slow", "sleep 30\n", Duration::from_millis(600));
    assert!(t.ready(&req).is_none());
    assert!(t.wait_idle(Duration::from_secs(10)));
    assert!(started.elapsed() < Duration::from_secs(8), "stopped at its timeout");
    assert!(matches!(t.status(&req.key()), Status::Failed(e) if e.contains("longer than")), "{:?}", t.status(&req.key()));
    assert_eq!(std::fs::read_dir(d.join("cache")).map(|r| r.count()).unwrap_or(0), 0);
    let _ = std::fs::remove_dir_all(&d);

    // a helper writing a hostile trace: refused
    let (t, d, req) = fake_tracer("junk", "printf '{\"format\":\"appa-code-trace-1\"}' > \"$2/trace.json\"; echo '{\"ok\":true}'\n", Duration::from_secs(20));
    let _ = t.ready(&req);
    assert!(t.wait_idle(Duration::from_secs(20)));
    assert!(matches!(t.status(&req.key()), Status::Failed(_)));
    let _ = std::fs::remove_dir_all(&d);
}

#[cfg(unix)]
#[test]
fn a_finished_trace_is_cached_and_found_again_from_disk() {
    let script = "printf 'P' > /dev/null\nOUT=\"$2\"\ncp \"$OUT/../../src.png\" \"$OUT/snap_000.png\"\ncp \"$OUT/../../src.png\" \"$OUT/snap_001.png\"\n\
        printf '{\"format\":\"appa-code-trace-1\",\"calls\":3,\"size\":[8,6],\"snaps\":[{\"file\":\"snap_000.png\",\"call\":1,\"line\":1,\"op\":\"fill\"}],\"final\":\"snap_001.png\"}' > \"$OUT/trace.json\"\n\
        echo '{\"ok\":true}'\n";
    let (t, d, req) = fake_tracer("ok", script, Duration::from_secs(20));
    png(&d.join("src.png"), 8, 6, [1, 2, 3, 255]);
    assert!(t.ready(&req).is_none());
    assert!(t.wait_idle(Duration::from_secs(20)));
    let tr = t.ready(&req).expect("ready");
    assert_eq!(tr.snaps.len(), 2);
    assert!(tr.snaps.iter().all(|s| s.path.starts_with(d.join("cache").join(req.key()))), "snapshots live in the cache entry");
    // a new tracer on the same cache finds it on disk without running anything
    let cfg = Config { run: false, ..t.config() };
    let t2 = Tracer::new(cfg);
    assert_eq!(t2.ready(&req).map(|x| x.snaps.len()), Some(2));
    assert_eq!(t2.usage(), (1, 0, 0));
    let id = t2.ready(&req).map(|x| x.id).expect("id");
    t2.release();
    assert_eq!(t2.usage(), (0, 0, 0));
    assert!(t2.by_id(id).is_some(), "a partial copy being made still resolves its snapshots");
    // a tracer that doesn't run traces never runs one
    let cold = Tracer::new(Config { cache: Some(d.join("other")), ..Config::default() });
    assert!(cold.ready(&req).is_none());
    assert_eq!(cold.usage(), (0, 0, 0));
    let _ = std::fs::remove_dir_all(&d);
}

/// The browser the capture tools would use, if any (the real tracer's own search, asked through Node).
fn browser_available(tools: &Path) -> bool {
    let node = crate::graphic_code::node_exe();
    let probe = format!(
        "import('{}').then(async m => {{ const b = await m.findBrowser('{}'); process.stdout.write(b ? 'yes' : 'no'); }})",
        tools.join("trace.mjs").display(),
        tools.display()
    );
    std::process::Command::new(node).args(["--input-type=module", "-e", &probe]).output().is_ok_and(|o| o.stdout == b"yes")
}

/// The real tracer on a synthetic page: a circle, split by a line, then cut into pieces by a loop. The snapshots come
/// in that order: the circle (red, no green line), then the line (green), then the pieces (blue) one by one.
/// Needs Node and a Chromium (Playwright's or the machine's): `cargo test -p assembly-engine -- --ignored live_code`.
#[test]
#[ignore = "needs Node and a headless Chromium"]
fn live_code_tracer_records_a_circle_then_a_split_then_pieces() {
    let tools = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/capture");
    if !browser_available(&tools) {
        eprintln!("no browser: skipped");
        return;
    }
    let d = tmp("real");
    let cap = d.join("cap");
    std::fs::create_dir_all(&cap).unwrap();
    let script = "var ctx = document.getElementById('cv').getContext('2d');\n\
function shape(t) {\n\
  ctx.clearRect(0, 0, 80, 60);\n\
  ctx.fillStyle = '#ff0000'; ctx.beginPath(); ctx.arc(40, 30, 25, 0, Math.PI * 2); ctx.fill();\n\
  ctx.strokeStyle = '#00ff00'; ctx.lineWidth = 3; ctx.beginPath(); ctx.moveTo(40, 0); ctx.lineTo(40, 60); ctx.stroke();\n\
  for (var i = 0; i < 4; i++) {\n\
    ctx.fillStyle = '#0000ff'; ctx.fillRect(18 + i * 12, 26, 8, 8);\n\
  }\n\
}\n\
function renderAt(t) { shape(t); }\n";
    let page = cap.join("page.html");
    std::fs::write(&page, "<!doctype html><body style=margin:0><canvas id=cv width=80 height=60></canvas><script src=draw.js></script>").unwrap();
    std::fs::write(cap.join("draw.js"), script).unwrap();
    png(&cap.join("raster_0.png"), 80, 60, [0, 0, 0, 0]);
    let capj = serde_json::json!({"format": "appa-capture-1", "W": 80, "H": 60, "fps": 30, "t0": 0, "control": "fn:renderAt", "unit": "s",
        "rasters": {"#cv|canvas": {"file": cap.join("raster_0.png"), "box": [0, 0, 80, 60]}}, "frames": []});
    std::fs::write(cap.join("capture.json"), capj.to_string()).unwrap();
    std::fs::write(cap.join("source.json"), serde_json::json!({"path": page}).to_string()).unwrap();
    std::fs::write(cap.join("loaded.json"), serde_json::json!([cap.join("draw.js")]).to_string()).unwrap();
    let files = vec![crate::code_source::SourceFile { name: "draw.js".into(), text: script.into() }];
    let (ex, _) = crate::code_source::excerpt_for_canvas("cv", &files).expect("excerpt");
    assert_eq!(ex.func, "shape");
    let req = Request::for_capture(&cap, None, "cv", 0.2, Some(&ex)).expect("request");
    let t = Tracer::new(Config { cache: Some(d.join("cache")), run: true, tools: Some(tools), ..Config::default() });
    assert!(t.ready(&req).is_none());
    assert!(t.wait_idle(Duration::from_secs(90)));
    let tr = match t.status(&req.key()) {
        Status::Ready(tr) => tr,
        other => panic!("{other:?}"),
    };
    assert!(tr.useful());
    let px = |k: usize, x: u32, y: u32| *image::open(&tr.snaps[k].path).unwrap().to_rgba8().get_pixel(x, y);
    let red = |p: image::Rgba<u8>| p[0] > 200 && p[1] < 60 && p[2] < 60;
    let green = |p: image::Rgba<u8>| p[1] > 200 && p[0] < 60;
    let blue = |p: image::Rgba<u8>| p[2] > 200 && p[0] < 60;
    let first = |f: &dyn Fn(usize) -> bool| (0..tr.snaps.len()).find(|k| f(*k));
    let circle = first(&|k| red(px(k, 30, 30))).expect("a circle");
    let split = first(&|k| green(px(k, 40, 15))).expect("a split");
    let piece = first(&|k| blue(px(k, 21, 29))).expect("pieces");
    let last_piece = first(&|k| blue(px(k, 57, 29))).expect("all pieces");
    assert!(circle < split && split < piece && piece < last_piece, "{circle} {split} {piece} {last_piece}");
    assert!(!green(px(circle, 40, 15)), "the circle comes before the line");
    // lines: the circle's, the split's, then the loop body's
    let line = |k: usize| tr.snap_line(k);
    assert_eq!(line(circle), Some(2));
    assert_eq!(line(split), Some(3));
    assert_eq!(line(piece), Some(5));
    // the finished picture is the canvas as the page left it
    let fin = tr.snaps.len() - 1;
    assert!(red(px(fin, 30, 15)) && green(px(fin, 40, 15)) && blue(px(fin, 57, 29)));
    let _ = std::fs::remove_dir_all(d);
}

/// The function typed with a trace is the one that really drew the canvas: the scene function whose lines call each
/// part (not the one-line renderAt, not a one-line helper); each snapshot then belongs to the scene's line it came
/// from, through its call stack.
#[test]
fn the_painting_function_comes_from_the_call_stacks() {
    let text = "function quads() {\n  G.fill();\n}\n\
function bg() {\n  G.fillRect(0, 0, 9, 9);\n}\n\
function scene(F) {\n  bg();\n  quads();\n  G.fillText('x', 0, 0);\n}\n\
function markDraw() {\n  G.fillRect(1, 1, 2, 2);\n}\n\
function renderAt(t) { scene(t * 30); }\n";
    let files = vec![crate::code_source::SourceFile { name: "cut.js".into(), text: text.into() }];
    let f = |l: usize| ("cut.js".to_string(), l);
    let stacks: Vec<Stack> = vec![
        (vec![f(2), f(9), f(15)], 60), // quads' fill, from scene line 9
        (vec![f(5), f(8), f(15)], 30), // bg's fillRect, from scene line 8
        (vec![f(10), f(15)], 10),      // scene's own fillText
        (vec![f(13), f(99)], 1),       // markDraw (called from elsewhere)
        (vec![("other.js".into(), 4)], 5),
    ];
    let (e, _) = crate::code_source::best_painting(&files, &stacks).expect("a painting function");
    assert_eq!((e.func.as_str(), e.first_line, e.lines.len()), ("scene", 7, 5));
    // nothing qualifies: one line only, or under half of the calls
    assert!(crate::code_source::best_painting(&files, &[(vec![f(15)], 9)]).is_none());
    assert!(crate::code_source::best_painting(&files, &[(vec![f(13)], 1), (vec![("x.js".into(), 1)], 9)]).is_none());
    assert!(crate::code_source::best_painting(&files, &[]).is_none());
    // hostile frames: lines past the file, unknown files, zero counts
    assert!(crate::code_source::best_painting(&files, &[(vec![f(usize::MAX), f(0)], u64::MAX), (vec![], u64::MAX)]).is_none());
    // snapshots map to scene's lines through their stacks
    let d = tmp("stacks");
    let mut text = trace_dir(&d, &[2, 5, 10]);
    let mut j: Value = serde_json::from_str(&text).unwrap();
    for (k, st) in [0u64, 1, 2].iter().enumerate() {
        j["snaps"][k]["stack"] = serde_json::json!(st);
    }
    j["stacks"] = serde_json::json!(
        stacks
            .iter()
            .map(|(fr, n)| serde_json::json!({"n": n, "f": fr.iter().map(|(a, b)| serde_json::json!([a, b])).collect::<Vec<_>>()}))
            .collect::<Vec<_>>()
    );
    text = j.to_string();
    let t = parse_trace(&d, "k", &text).unwrap();
    assert_eq!(t.stacks.len(), 5);
    assert_eq!((t.line_in(0, &e), t.line_in(1, &e), t.line_in(2, &e), t.line_in(3, &e)), (Some(2), Some(1), Some(3), None));
    let _ = std::fs::remove_dir_all(d);
}
