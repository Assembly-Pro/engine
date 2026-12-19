//! The engine's no-browser capture: what `node capture.mjs <page> <dir> ...` then `node replay.mjs <dir>` do for a
//! local HTML / SVG page, with no Node and no browser. Same options, same files out (capture.json, source.json,
//! spec.json, replay-stats.json, audio.json, the stills), so `podcast.graphic.replay` places either the same way.
use std::path::{Path, PathBuf};

use crate::{Opts, Outcome};

/// Why the built-in renderer did not record a page; the caller records it with the browser instead.
#[derive(Debug, Clone, PartialEq)]
pub enum NotRecorded {
    /// Not a page this route takes (a URL, a folder, a JS module, a time unit other than seconds...).
    NotAPage(String),
    /// The page uses something the renderer does not support (WebGL, video, iframe, canvas read-back...).
    Unsupported(String),
    /// The renderer failed on it (an error or a crash inside it, caught).
    Failed(String),
}

impl NotRecorded {
    pub fn why(&self) -> &str {
        match self {
            NotRecorded::NotAPage(w) | NotRecorded::Unsupported(w) | NotRecorded::Failed(w) => w,
        }
    }
}

/// capture.mjs options, as `assembly replay` / `graphics.code.capture` pass them (`--seconds 6 --size 1080x1920 ...`).
fn opt<'a>(opts: &'a [String], k: &str) -> Option<&'a str> {
    opts.iter().position(|o| o == k).and_then(|i| opts.get(i + 1)).map(String::as_str)
}

fn num(opts: &[String], k: &str) -> Result<Option<f64>, NotRecorded> {
    match opt(opts, k) {
        None => Ok(None),
        Some(v) => v.trim().parse::<f64>().ok().filter(|x| x.is_finite()).map(Some).ok_or_else(|| NotRecorded::Failed(format!("{k} {v}: not a number"))),
    }
}

fn size(v: &str) -> Option<(u32, u32)> {
    let (w, h) = v.split_once('x')?;
    let (w, h) = (w.trim().parse::<u32>().ok()?, h.trim().parse::<u32>().ok()?);
    (w > 0 && h > 0 && w <= 16384 && h <= 16384).then_some((w, h))
}

/// A HyperFrames root's own size and length (`data-width` / `data-height` / `data-duration` on the
/// `data-composition-id` tag), like tools/capture/sources.mjs `hyperframesOf`.
fn hyperframes_root(html: &str) -> Option<(Option<(u32, u32)>, Option<f64>)> {
    if !html.contains("__timelines") {
        return None;
    }
    let at = html.find("data-composition-id")?;
    let start = html.get(..at)?.rfind('<')?;
    let tag = html.get(start..)?.split('>').next()?;
    let attr = |k: &str| -> Option<f64> {
        let i = tag.find(&format!("data-{k}"))? + k.len() + 5;
        let rest = tag.get(i..)?.trim_start().strip_prefix('=')?.trim_start().trim_start_matches(['"', '\'']);
        rest.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect::<String>().parse().ok()
    };
    let wh = match (attr("width"), attr("height")) {
        (Some(w), Some(h)) if w >= 1.0 && h >= 1.0 && w <= 16384.0 && h <= 16384.0 => Some((w as u32, h as u32)),
        _ => None,
    };
    Some((wh, attr("duration").filter(|d| *d > 0.0)))
}

/// The renderer's options for `page` into `dir`, from capture.mjs options; NotAPage when this route does not take it.
pub fn plan(page: &str, dir: &Path, opts: &[String]) -> Result<(Opts, String), NotRecorded> {
    let is_url = page.find("://").is_some_and(|i| i > 0 && page[..i].chars().all(|c| c.is_ascii_alphabetic()));
    if is_url {
        return Err(NotRecorded::NotAPage("a URL".into()));
    }
    let input = PathBuf::from(page);
    // a folder: its page, found the way the capture tools find it (sources.mjs detectSource, run in the engine)
    let path = if input.is_dir() {
        match crate::tools::folder_page(&input) {
            Ok(Some(p)) => p,
            Ok(None) => return Err(NotRecorded::NotAPage("a code project folder".into())),
            Err(e) => return Err(NotRecorded::Failed(e)),
        }
    } else {
        input.clone()
    };
    if !path.is_file() {
        return Err(NotRecorded::NotAPage(format!("{page} not found")));
    }
    let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    if !matches!(ext.as_str(), "html" | "htm" | "svg" | "xhtml") {
        return Err(NotRecorded::NotAPage(format!("a .{ext} file")));
    }
    if opt(opts, "--unit").is_some_and(|u| u != "s") {
        return Err(NotRecorded::NotAPage("a time unit other than seconds".into()));
    }
    let html = std::fs::read_to_string(&path).map_err(|e| NotRecorded::Failed(format!("{page}: {e}")))?;
    let hf = if ext == "svg" { None } else { hyperframes_root(&html) };
    let mut seconds = num(opts, "--seconds")?.filter(|s| *s > 0.0);
    if seconds.is_none() {
        seconds = hf.and_then(|h| h.1);
    }
    let Some(seconds) = seconds else {
        return Err(NotRecorded::Failed("--seconds is needed (how long the page plays)".into()));
    };
    let wh = opt(opts, "--size").and_then(size).or_else(|| hf.and_then(|h| h.0)).or_else(|| opt(opts, "--default-size").and_then(size)).unwrap_or((1920, 1080));
    let fps = num(opts, "--fps")?.unwrap_or(30.0);
    if !(fps > 0.0 && fps <= 240.0) || seconds > 3600.0 {
        return Err(NotRecorded::Failed(format!("bad length: {seconds} s at {fps} fps")));
    }
    let mut o = Opts::new(&path, dir);
    o.seconds = seconds;
    o.fps = fps;
    o.start = num(opts, "--start")?.unwrap_or(0.0).max(0.0);
    o.size = wh;
    o.refs = num(opts, "--refs")?.unwrap_or(0.0).clamp(0.0, 100.0) as usize;
    o.control = opt(opts, "--control").map(str::to_string);
    o.facts = crate::FACTS.iter().filter_map(|k| Some((k.to_string(), crate::parse_fact(opt(opts, &format!("--{k}"))?)?))).collect();
    o.slots = opt(opts, "--slots").and_then(|v| serde_json::from_str(v).ok());
    o.page_times = opt(opts, "--page-times").and_then(|v| serde_json::from_str(v).ok());
    o.capture = true;
    let id = opt(opts, "--name").map(str::to_string).filter(|n| !n.is_empty()).unwrap_or_else(|| {
        // capture.mjs: the input's name without its extension (a folder's own name)
        let stem = input.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        if stem.is_empty() { "Captured graphic".to_string() } else { stem }
    });
    Ok((o, id))
}

/// Remove what a run that did not finish left in `dir`, so the browser route starts clean (capture.mjs does the same).
fn clean(dir: &Path) {
    for f in ["capture.json", "media.json", "nobrowser-stats.json", "source.json", crate::LOADED] {
        let _ = std::fs::remove_file(dir.join(f));
    }
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        let shot = |p: &str| {
            n.strip_prefix(p).and_then(|r| r.strip_suffix(".png")).is_some_and(|r| !r.is_empty() && r.chars().all(|c| c.is_ascii_digit() || c == '_'))
        };
        if shot("flat_") || shot("raster_") || shot("ref_") || shot("frames_") {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Stack for the renderer's thread: page scripts and style resolution recurse deeply.
const STACK: usize = 256 << 20;

/// Record `page` into `dir` with the built-in renderer and replay it to native layers: capture.json, source.json,
/// spec.json, replay-stats.json (and audio.json), as capture.mjs + replay.mjs write them. Returns the lines they
/// print (capture summary, then replay summary). Runs on its own thread: a panic inside the renderer comes back as
/// `Failed`, never takes the caller down.
pub fn record(page: &str, dir: &Path, opts: &[String]) -> Result<String, NotRecorded> {
    record_source(page, dir, opts, None)
}

/// [`record`] with the page's text given (`Opts::source`): the engine's native three.js route records a page's HTML
/// without its 3D script.
pub fn record_source(page: &str, dir: &Path, opts: &[String], source: Option<String>) -> Result<String, NotRecorded> {
    let (mut o, id) = plan(page, dir, opts)?;
    o.source = source;
    std::fs::create_dir_all(dir).map_err(|e| NotRecorded::Failed(format!("{}: {e}", dir.display())))?;
    let (page_path, dir_owned, t0) = (o.page.clone(), dir.to_path_buf(), o.start);
    let job = std::thread::Builder::new().name("html-capture".into()).stack_size(STACK).spawn(move || -> Result<String, NotRecorded> {
        let page_abs = std::fs::canonicalize(&page_path).unwrap_or(page_path);
        match crate::run(&o) {
            Ok(Outcome::Done(_)) => {}
            Ok(Outcome::Unsupported(why)) => return Err(NotRecorded::Unsupported(why)),
            Err(e) => return Err(NotRecorded::Failed(e)),
        }
        let summary = crate::tools::finish(&dir_owned, &page_abs, &id, t0).map_err(NotRecorded::Failed)?;
        let replayed = crate::tools::replay(&dir_owned).map_err(NotRecorded::Failed)?;
        Ok(format!("{summary}\n{replayed}\n"))
    });
    let result = match job {
        Ok(h) => h.join().unwrap_or_else(|p| {
            let msg = p.downcast_ref::<String>().cloned().or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default();
            Err(NotRecorded::Failed(format!("renderer crashed: {}", msg.chars().take(300).collect::<String>())))
        }),
        Err(e) => Err(NotRecorded::Failed(format!("could not start the renderer: {e}"))),
    };
    if result.is_err() {
        clean(dir);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn only_local_pages_take_this_route() {
        let dir = std::env::temp_dir().join(format!("appa-html-plan-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("out");
        assert!(matches!(plan("https://example.com/a.html", &out, &[]), Err(NotRecorded::NotAPage(_))));
        assert!(matches!(plan(dir.to_str().unwrap(), &out, &v(&["--seconds", "2"])), Err(NotRecorded::NotAPage(_))), "a folder with no page");
        std::fs::write(dir.join("m.js"), "export function drawFrame() {}").unwrap();
        assert!(matches!(plan(dir.join("m.js").to_str().unwrap(), &out, &v(&["--seconds", "2"])), Err(NotRecorded::NotAPage(_))));
        let page = dir.join("p.html");
        std::fs::write(&page, "<html><body>hi</body></html>").unwrap();
        assert!(matches!(plan(page.to_str().unwrap(), &out, &v(&["--seconds", "2", "--unit", "frame"])), Err(NotRecorded::NotAPage(_))));
        assert!(matches!(plan(page.to_str().unwrap(), &out, &[]), Err(NotRecorded::Failed(_))));
        let (o, id) = plan(page.to_str().unwrap(), &out, &v(&["--seconds", "2", "--default-size", "1080x1920", "--name", "Card"])).unwrap();
        assert_eq!((o.size, o.seconds, id.as_str(), o.capture), ((1080, 1920), 2.0, "Card", true));
        let (o, id) = plan(page.to_str().unwrap(), &out, &v(&["--seconds", "2", "--size", "640x360", "--default-size", "1080x1920"])).unwrap();
        assert_eq!((o.size, id.as_str()), ((640, 360), "p"));
        // facts about the picture under the page: CSS variables and window.assembly first in the head
        let (o, _) = plan(page.to_str().unwrap(), &out, &v(&["--seconds", "2", "--face", "800,64,1344,648", "--front", "nope"])).unwrap();
        assert_eq!(o.facts, vec![("face".to_string(), [800.0, 64.0, 1344.0, 648.0])], "a bad box is left out");
        let head = crate::facts_head(&o.facts);
        assert!(head.contains("--face-left:800px;--face-top:64px;--face-right:1344px;--face-bottom:648px;--face-width:544px"), "{head}");
        assert!(head.contains("window.assembly=Object.assign(window.assembly||{},{face:[800,64,1344,648]})"), "{head}");
        assert_eq!(crate::facts_head(&[]), "");
        // what plays under a layout's slots: window.assembly.slots, read at the page clock
        let (o, _) = plan(page.to_str().unwrap(), &out, &v(&["--seconds", "2", "--slots", r#"{"cam":[[0,1,5.5,1,"a.mp4",null]]}"#])).unwrap();
        let head = crate::slots_head(o.slots.as_ref());
        assert!(head.contains("S=A.slots={}") && head.contains("\"a.mp4\"") && head.contains("__capVT"), "{head}");
        assert_eq!(crate::slots_head(None), "");
        // its length and named times (`page times=`): window.assembly.seconds / .times
        let (o, _) = plan(page.to_str().unwrap(), &out, &v(&["--seconds", "2.5", "--page-times", r#"{"PUSH":1.25}"#])).unwrap();
        let head = crate::times_head(o.seconds, o.page_times.as_ref());
        assert!(head.contains("{seconds:2.5,times:{\"PUSH\":1.25}}"), "{head}");
        assert!(crate::times_head(2.0, None).contains("{seconds:2}"), "{}", crate::times_head(2.0, None));
        // a page folder: its index.html, named after the folder
        let card = dir.join("card");
        std::fs::create_dir_all(card.join("assets")).unwrap();
        std::fs::write(card.join("index.html"), "<p>card</p>").unwrap();
        std::fs::write(card.join("assets/app.js"), "document.body.dataset.x = 1;").unwrap();
        let (o, id) = plan(card.to_str().unwrap(), &out, &v(&["--seconds", "2"])).unwrap();
        assert_eq!((o.page.file_name().unwrap().to_str(), id.as_str()), (Some("index.html"), "card"));
        // an SVG frame module folder is a code project: the capture tools take it
        let svgmod = dir.join("svgmod");
        std::fs::create_dir_all(&svgmod).unwrap();
        std::fs::write(svgmod.join("render.mjs"), "export function renderSVG(t) { return `<svg width=\"10\" height=\"10\"></svg>`; }").unwrap();
        assert!(matches!(plan(svgmod.to_str().unwrap(), &out, &v(&["--seconds", "2"])), Err(NotRecorded::NotAPage(_))));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_hyperframes_root_names_its_size_and_length() {
        let html = r#"<div id="root" data-composition-id="main" data-width="1080" data-height="1920" data-duration="6.5"></div><script>window.__timelines = {}</script>"#;
        assert_eq!(hyperframes_root(html), Some((Some((1080, 1920)), Some(6.5))));
        assert_eq!(hyperframes_root("<div data-composition-id=\"x\"></div>"), None);
    }

    #[test]
    fn hostile_options_are_errors_not_crashes() {
        let dir = std::env::temp_dir().join(format!("appa-html-hostile-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let page = dir.join("p.html");
        std::fs::write(&page, "<p>x</p>").unwrap();
        let p = page.to_str().unwrap();
        for bad in [&["--seconds", "NaN"][..], &["--seconds", "1e9"], &["--seconds", "2", "--fps", "0"], &["--seconds", "2", "--fps", "-3"], &["--seconds"]] {
            assert!(plan(p, &dir, &v(bad)).is_err(), "{bad:?}");
        }
        let (o, _) = plan(p, &dir, &v(&["--seconds", "2", "--size", "0x0", "--refs", "-4", "--start", "-1"])).unwrap();
        assert_eq!((o.size, o.refs, o.start), ((1920, 1080), 0, 0.0));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_page_records_and_replays_with_no_browser_and_no_node() {
        let dir = std::env::temp_dir().join(format!("appa-html-record-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let page = dir.join("card.html");
        std::fs::write(
            &page,
            r#"<!doctype html><html><head><style>body{margin:0;background:#101820}
#t{position:absolute;left:40px;top:60px;font:bold 40px sans-serif;color:#fff;animation:in 1s linear both}
#b{position:absolute;left:40px;top:120px;width:200px;height:20px;background:#e33}
@keyframes in{from{opacity:0;transform:translateX(-40px)}to{opacity:1;transform:none}}</style></head>
<body><div id="t">Hello</div><div id="b"></div></body></html>"#,
        )
        .unwrap();
        let out = dir.join("cap");
        let printed = record(page.to_str().unwrap(), &out, &v(&["--seconds", "1", "--size", "320x180", "--name", "Card"])).unwrap();
        assert!(printed.contains("\"renderer\":\"no-browser\""), "{printed}");
        for f in ["capture.json", "source.json", "spec.json", "replay-stats.json"] {
            assert!(out.join(f).is_file(), "{f} missing");
        }
        assert!(!out.join("media.json").exists());
        let spec: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(out.join("spec.json")).unwrap()).unwrap();
        assert_eq!(spec["format"], "appa-comp-spec-1");
        let layers = spec["comps"]["Card"]["layers"].as_array().unwrap();
        let names: Vec<&str> = layers.iter().filter_map(|l| l["name"].as_str()).collect();
        assert!(names.contains(&"Page background") && names.len() >= 3, "{names:?}");
        let cap: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(out.join("capture.json")).unwrap()).unwrap();
        assert_eq!((cap["W"].as_u64(), cap["frames"].as_array().map(|f| f.len()), cap["id"].as_str()), (Some(320), Some(30), Some("Card")));

        // a 2D canvas that draws each frame (and puts pixels) plays back as an image sequence of its own pixels
        let moving = dir.join("moving.html");
        std::fs::write(&moving, "<body style=margin:0><canvas id=c width=160 height=90></canvas><script>const x=c.getContext('2d');const g=x.createImageData(8,8);for(let i=0;i<g.data.length;i+=4){g.data[i]=255;g.data[i+3]=255}function renderAt(t){x.clearRect(0,0,160,90);x.fillStyle='#39f';x.beginPath();x.arc(20+t*200,45,15,0,7);x.fill();x.putImageData(g,4,4)}</script>").unwrap();
        let out3 = dir.join("cap3");
        record(moving.to_str().unwrap(), &out3, &v(&["--seconds", "0.3", "--size", "160x90"])).unwrap();
        let cap: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(out3.join("capture.json")).unwrap()).unwrap();
        let frames = cap["rasters"]["body>canvas|canvas"]["frames"]
            .as_array()
            .map(Vec::len)
            .or_else(|| cap["rasters"].as_object().and_then(|o| o.values().find_map(|r| r["frames"].as_array().map(Vec::len))));
        assert_eq!(frames, Some(9), "{}", cap["rasters"]);
        let first = cap["rasters"].as_object().and_then(|o| o.values().next()).and_then(|r| r["frames"][0].as_str()).map(String::from).unwrap();
        let px = std::fs::read(first).unwrap();
        assert!(px.len() > 100);

        // a WebGL canvas page is sent back for the browser, with nothing left behind
        let canvas = dir.join("canvas.html");
        std::fs::write(&canvas, "<canvas id=c width=100 height=100></canvas><script>const x=c.getContext('webgl');function renderAt(t){}</script>").unwrap();
        let out2 = dir.join("cap2");
        let r = record(canvas.to_str().unwrap(), &out2, &v(&["--seconds", "0.2", "--size", "160x90"]));
        assert!(matches!(r, Err(NotRecorded::Unsupported(_))), "{r:?}");
        assert!(!out2.join("capture.json").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// CSS 3D replays as a composition of 3D layers: a camera at the perspective, a tilt and a turn null per plane (the
    /// face, and the text on it, parented to the turn), the scene placed in the page by a layer of its own. A page whose perspective moves
    /// nothing out of the page plane stays 2D.
    #[test]
    fn css_3d_replays_as_a_camera_and_3d_layers() {
        let dir = std::env::temp_dir().join(format!("appa-html-css3d-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let page = dir.join("chip.html");
        std::fs::write(
            &page,
            r#"<!doctype html><html><body style="margin:0;background:#000">
<div id="s" style="position:absolute;left:60px;top:20px;width:200px;height:140px;perspective:600px">
<div id="c" style="position:absolute;inset:0;transform-style:preserve-3d">
<div id="f" style="position:absolute;inset:0;background:#333;transform:translateZ(10px);color:#fff;font:20px sans-serif">M9</div>
</div></div>
<div id="flat" style="perspective:500px"><div style="position:absolute;left:0;top:0;width:20px;height:20px;background:red"></div></div>
<script>function renderAt(t){document.getElementById('c').style.transform='rotateX('+(50-20*t)+'deg)';}</script></body></html>"#,
        )
        .unwrap();
        let out = dir.join("cap");
        record(page.to_str().unwrap(), &out, &v(&["--seconds", "0.5", "--size", "320x180", "--name", "Chip"])).unwrap();
        let spec: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(out.join("spec.json")).unwrap()).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let names = |c: &str| spec["comps"][c]["layers"].as_array().unwrap().iter().map(|l| l["name"].as_str().unwrap_or("").to_string()).collect::<Vec<_>>();
        assert!(names("Chip").contains(&"s 3D".to_string()), "{:?}", names("Chip"));
        assert!(spec["comps"].as_object().unwrap().len() == 2, "the flat perspective stays 2D: {:?}", spec["comps"].as_object().unwrap().keys());
        let scene = spec["comps"]["s 3D"]["layers"].as_array().unwrap();
        assert_eq!(scene[0]["camera"], true);
        let tilt = scene.iter().find(|l| l["null"] == true && l["parent"].is_null()).unwrap();
        assert_eq!(tilt["switches"]["three_d"], true);
        assert!(tilt["rotationX"].is_object(), "the plane tilts over time: {tilt}");
        let turn = scene.iter().find(|l| l["null"] == true && l["parent"] == tilt["name"]).unwrap();
        let on = scene.iter().filter(|l| l["parent"] == turn["name"]).count();
        assert_eq!(on, 2, "the face and its text are on the plane: {scene:?}");
    }

    /// An outline under the fill (`paint-order: stroke`) and a glow of several text-shadows come through as drawn:
    /// the stroke behind the fill, and each further shadow a copy of the text that draws only that shadow, under it.
    #[test]
    fn outlined_and_glowing_text_keep_their_look() {
        let dir = std::env::temp_dir().join(format!("appa-html-outline-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let page = dir.join("t.html");
        std::fs::write(
            &page,
            r#"<body style="margin:0;background:#000"><style>#a{-webkit-text-stroke:8px #000;paint-order:stroke fill}
#b{text-shadow:0 0 10px #fff,0 0 30px #f80,0 4px 12px #0008}</style>
<p id="a" style="font:900 40px sans-serif;color:#fff">Out</p><p id="b" style="font:900 40px sans-serif;color:#fff">Glow</p></body>"#,
        )
        .unwrap();
        let out = dir.join("cap");
        record(page.to_str().unwrap(), &out, &v(&["--seconds", "0.2", "--size", "320x180", "--name", "T"])).unwrap();
        let spec: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(out.join("spec.json")).unwrap()).unwrap();
        let layers = spec["comps"]["T"]["layers"].as_array().unwrap();
        let named = |n: &str| layers.iter().find(|l| l["name"] == n).unwrap_or_else(|| panic!("{n} missing: {layers:?}"));
        let doc = &named("\"Out\"")["text"];
        assert_eq!((doc["apply_stroke"].as_bool(), doc["stroke_over_fill"].as_bool()), (Some(true), Some(false)), "{doc}");
        let names: Vec<&str> = layers.iter().filter_map(|l| l["name"].as_str()).collect();
        let glow = names.iter().position(|n| *n == "\"Glow\"").unwrap();
        assert_eq!(&names[glow + 1..glow + 3], ["\"Glow\" shadow", "\"Glow\" shadow 2"], "{names:?}");
        let under = &named("\"Glow\" shadow")["effects"][0]["Drop Shadow"];
        assert_eq!((under["color"].as_str(), under["shadowOnly"].as_bool()), (Some("#ff8800"), Some(true)), "{under}");
        let stats: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(out.join("replay-stats.json")).unwrap()).unwrap();
        assert!(stats["result"]["flags"].get("multiple shadows (first kept)").is_none(), "{}", stats["result"]["flags"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// An image laid out below the frame and brought in by a transform (an end card that slides up) keeps its
    /// pixels: its shot moves the view onto it (it used to be culled in every shot and dropped).
    #[test]
    fn an_image_that_slides_in_from_off_the_frame_keeps_its_pixels() {
        let dir = std::env::temp_dir().join(format!("appa-html-slidein-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let img = dir.join("pic.png");
        let f = std::fs::File::create(&img).unwrap();
        let mut e = png::Encoder::new(std::io::BufWriter::new(f), 4, 4);
        e.set_color(png::ColorType::Rgba);
        e.set_depth(png::BitDepth::Eight);
        e.write_header().unwrap().write_image_data(&[200u8, 30, 30, 255].repeat(16)).unwrap();
        let page = dir.join("card.html");
        std::fs::write(
            &page,
            r#"<html><body style="margin:0;background:#000"><div id="s" style="position:absolute;left:0;top:0;width:200px;height:400px">
<div style="position:absolute;left:0;top:200px;width:200px;height:200px;background:#222"><img src="pic.png" style="position:absolute;left:20px;top:20px;width:100px;height:60px"></div></div>
<script>function renderAt(t){document.getElementById('s').style.transform='translateY('+(-200*Math.min(1,t))+'px)'}</script></body></html>"#,
        )
        .unwrap();
        let out = dir.join("cap");
        record(page.to_str().unwrap(), &out, &v(&["--seconds", "1.2", "--size", "200x200"])).unwrap();
        let cap: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(out.join("capture.json")).unwrap()).unwrap();
        let r = cap["rasters"].as_object().unwrap();
        let shot = r.iter().find(|(k, _)| k.contains("img")).map(|(_, v)| v.clone()).unwrap_or_else(|| panic!("the image is shot: {r:?}"));
        assert_eq!((shot["clip"][2].as_u64(), shot["clip"][3].as_u64()), (Some(100), Some(60)), "{shot}");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A background-image layer bigger than the frame that jitters (film grain) is shot whole: cut at the frame, the
    /// moved image ran out and left a strip along the right and bottom edges (benchmark 12-06, side C run 2).
    #[test]
    fn a_layer_bigger_than_the_frame_is_shot_whole() {
        let dir = std::env::temp_dir().join(format!("appa-html-bigraster-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let img = dir.join("tile.png");
        let f = std::fs::File::create(&img).unwrap();
        let mut e = png::Encoder::new(std::io::BufWriter::new(f), 4, 4);
        e.set_color(png::ColorType::Rgba);
        e.set_depth(png::BitDepth::Eight);
        e.write_header().unwrap().write_image_data(&[200u8, 200, 200, 255].repeat(16)).unwrap();
        let page = dir.join("grain.html");
        std::fs::write(
            &page,
            r#"<html><body style="margin:0;background:#000;overflow:hidden;width:200px;height:100px"><div id="g" style="position:absolute;left:-16px;top:-16px;width:232px;height:132px;opacity:.1;background:url(tile.png) repeat;background-size:8px 8px"></div>
<script>function renderAt(t){document.getElementById('g').style.transform='translate('+(Math.round(t*10)%2?-8:8)+'px,0)'}</script></body></html>"#,
        )
        .unwrap();
        let out = dir.join("cap");
        record(page.to_str().unwrap(), &out, &v(&["--seconds", "0.5", "--size", "200x100"])).unwrap();
        let cap: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(out.join("capture.json")).unwrap()).unwrap();
        let r = cap["rasters"].as_object().unwrap();
        let shot = r.iter().find(|(k, _)| k.contains("#g")).map(|(_, v)| v.clone()).unwrap_or_else(|| panic!("the layer is shot: {r:?}"));
        assert_eq!((shot["clip"][2].as_u64(), shot["clip"][3].as_u64()), (Some(232), Some(132)), "{shot}");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Shooting an element alone (a flat SVG element here, every frame) must not start, stop or restart a CSS
    /// transition elsewhere on the page: the transitioning box keys the same opacities with and without it.
    #[test]
    fn overlay_pages_stay_transparent() {
        // the browser route reads `background: transparent` from html / body inline styles as well as style sheets
        let dir = std::env::temp_dir().join(format!("appa-html-overlay-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let clear = |name: &str, html: &str| -> bool {
            let p = dir.join(format!("{name}.html"));
            std::fs::write(&p, html).unwrap();
            let out = dir.join(name);
            record(p.to_str().unwrap(), &out, &v(&["--seconds", "1", "--size", "320x180"])).unwrap();
            let cap: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(out.join("capture.json")).unwrap()).unwrap();
            cap["bg"]["transparent"] == true
        };
        let body = r#"<div id="a" style="position:absolute;left:10px;top:10px;width:50px;height:50px;background:#e33"></div>"#;
        assert!(clear("inline", &format!(r#"<html style="background:transparent"><body style="margin:0;background:transparent">{body}</body></html>"#)));
        assert!(clear("sheet", &format!("<html><head><style>html,body{{background:transparent}}</style></head><body>{body}</body></html>")));
        assert!(!clear("unset", &format!("<html><body>{body}</body></html>")), "an unset background is the white page");
        // opaque black is not transparent (a page that sets its background from script starts at rgb(0, 0, 0))
        assert!(!clear("black", &format!(r#"<html><body style="margin:0;background:rgb(0, 0, 0)">{body}</body></html>"#)));
        assert!(!clear("black-sheet", &format!("<html><head><style>html,body{{background:rgb(0,0,0)}}</style></head><body>{body}</body></html>")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 12-15 launch-film bench: a page that faded its background (black to white) through `body`'s colour stayed
    /// black, so the agent rebuilt the fades as full-frame boxes. The page background is keyed when it changes, from
    /// body's colour when it propagates to the page and when body's box covers the frame over html's own colour.
    #[test]
    fn an_animated_page_background_is_keyed() {
        let dir = std::env::temp_dir().join(format!("appa-html-pagebg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let fade =
            "<script>function renderAt(t){const v=Math.round(255*Math.min(1,t/0.9));document.body.style.backgroundColor='rgb('+v+','+v+','+v+')'}</script>";
        let page_bg = |name: &str, html: &str| -> serde_json::Value {
            let p = dir.join(format!("{name}.html"));
            std::fs::write(&p, html).unwrap();
            let out = dir.join(name);
            record(p.to_str().unwrap(), &out, &v(&["--seconds", "1", "--size", "320x180", "--name", name])).unwrap();
            let spec: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(out.join("spec.json")).unwrap()).unwrap();
            spec["comps"][name]["layers"].as_array().unwrap().iter().find(|l| l["name"] == "Page background").cloned().unwrap()
        };
        let box_ = r#"<div style="position:absolute;left:10px;top:10px;width:50px;height:50px;background:#e33"></div>"#;
        for (name, style) in [("propagated", "body{margin:0;background:#000}"), ("over-html", "html,body{margin:0;width:320px;height:180px;background:#000}")] {
            let l = page_bg(name, &format!("<html><head><style>{style}</style></head><body>{box_}{fade}</body></html>"));
            let keys = l["shape"][1]["fill"]["color"]["keys"].as_array().unwrap_or_else(|| panic!("{name}: keyed colour {l}"));
            assert_eq!(keys.first().map(|k| &k[1]), Some(&serde_json::json!("#000000")), "{name}: {l}");
            assert_eq!(keys.last().map(|k| &k[1]), Some(&serde_json::json!("#ffffff")), "{name}: {l}");
        }
        // still: body's own colour over html's when its box covers the frame; html's when it does not
        let still = |name: &str, body: &str| {
            page_bg(name, &format!("<html style=\"background:#000\"><body style=\"margin:0;{body}background:#fff\">{box_}</body></html>"))["solid"]["color"]
                .clone()
        };
        assert_eq!(still("covers", "width:320px;height:180px;"), "#ffffff");
        assert_eq!(still("small", "width:100px;height:100px;"), "#000000");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 12-15 launch-film bench: orange periods in `<span>`s sat apart from their words. Each piece of a line (the
    /// text around and inside inline elements) is a native text layer placed where the page laid it out, so the
    /// engine must draw it at the page's width: `system-ui` is SF Pro (not a stand-in) and SF Pro's size-dependent
    /// tracking applies (macOS only: elsewhere these fonts do not exist).
    #[test]
    fn pieces_of_a_line_are_drawn_the_width_the_page_laid_them_out() {
        if assembly_text::fonts::apple_system_fonts().is_empty() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("appa-html-pieces-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let page = dir.join("line.html");
        // spaces lead the pieces: a piece's laid-out width counts a trailing space that it does not draw
        std::fs::write(
            &page,
            r#"<html><body style="margin:0;background:#000;color:#fff">
<div style="position:absolute;left:20px;top:20px;font:300 46px 'SF Pro Display';white-space:nowrap">Free<span style="color:#f70">.</span> Open source<span style="color:#f70">.</span></div>
<div style="position:absolute;left:20px;top:120px;font:400 60px system-ui;white-space:nowrap">A<b> bold</b> word and<i> italic</i> one<span style="color:#f70">!</span></div>
</body></html>"#,
        )
        .unwrap();
        let out = dir.join("cap");
        record(page.to_str().unwrap(), &out, &v(&["--seconds", "0.1", "--size", "960x240", "--name", "Line"])).unwrap();
        let cap: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(out.join("capture.json")).unwrap()).unwrap();
        let laid: std::collections::HashMap<String, f64> = cap["frames"][0]["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|it| it["k"] == "text")
            .map(|it| (it["text"].as_str().unwrap_or_default().to_string(), it["tw"].as_f64().unwrap_or(0.0)))
            .collect();
        let spec: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(out.join("spec.json")).unwrap()).unwrap();
        let mut pieces = 0;
        for l in spec["comps"]["Line"]["layers"].as_array().unwrap() {
            let Some(doc) = l["text"].as_object() else { continue };
            let text = doc["text"].as_str().unwrap();
            let style = assembly_text::TextStyle {
                family: doc["font"].as_str().unwrap().into(),
                style: doc["style"].as_str().unwrap().into(),
                size: doc["size"].as_f64().unwrap() as f32,
                ..Default::default()
            };
            let (drawn, want) = (f64::from(assembly_text::measure(text, &style)), laid[text]);
            assert!((drawn - want).abs() <= (want * 0.01).max(1.0), "{text:?} in {}: drawn {drawn:.1} px, laid out {want:.1} px", style.family);
            pieces += 1;
        }
        assert_eq!(pieces, 10, "{laid:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shots_leave_css_transitions_alone() {
        let dir = std::env::temp_dir().join(format!("appa-html-transition-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let page = |flat: bool| {
            format!(
                r#"<!doctype html><html><head><style>body{{margin:0;background:#000}}
#a{{position:absolute;left:10px;top:10px;width:100px;height:50px;background:#e33;opacity:0;transition:opacity 1s linear}}
#a.on{{opacity:1}}</style></head><body><div id="a"></div>{}
<script>function renderAt(t){{ document.getElementById('a').classList.toggle('on', t >= 0.2); }}</script></body></html>"#,
                if flat {
                    r##"<svg width="100" height="100" style="position:absolute;left:150px;top:10px"><defs><filter id="f"><feGaussianBlur stdDeviation="2"/></filter></defs><rect width="50" height="50" fill="#36f" filter="url(#f)"/></svg>"##
                } else {
                    ""
                }
            )
        };
        let opacities = |flat: bool| -> Vec<f64> {
            let p = dir.join(format!("p{flat}.html"));
            std::fs::write(&p, page(flat)).unwrap();
            let out = dir.join(format!("c{flat}"));
            record(p.to_str().unwrap(), &out, &v(&["--seconds", "1", "--size", "320x180"])).unwrap();
            let cap: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(out.join("capture.json")).unwrap()).unwrap();
            if flat {
                assert!(cap["frames"][5]["items"].as_array().unwrap().iter().any(|it| it["tag"] == "flat"), "the SVG rect is shot as a flat image");
            }
            cap["frames"]
                .as_array()
                .unwrap()
                .iter()
                .map(|f| {
                    f["items"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|it| it["key"].as_str().is_some_and(|k| k.contains("#a")))
                        .map_or(0.0, |it| it["op"].as_f64().unwrap_or(1.0))
                })
                .collect()
        };
        let (plain, shot) = (opacities(false), opacities(true));
        assert!(plain.iter().any(|o| *o > 0.1 && *o < 0.9), "the transition runs: {plain:?}");
        assert_eq!(plain, shot);
        let _ = std::fs::remove_dir_all(dir);
    }
}
