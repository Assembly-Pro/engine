//! Native three.js pages (2026-12-10): a local page whose drawing is a three.js scene is drawn by the 3D scene helper
//! (`appa-scene-helper`: V8 + WebGPU, the optional download that runs 3D clips) instead of a headless browser.
//! Flat frames only: the page's canvas becomes one image sequence in the capture format the browser route writes
//! (capture.json with one `canvas` raster and the page's `bg`, then the engine's own replay.mjs), so the replay places
//! it the same way and the page background follows the same rule. The page's own HTML (a title over the scene, a
//! gradient page background) is recorded by the built-in renderer without the 3D script, the frames under it.
//!
//! What this route can't draw goes to the browser route ([`Native::Fallback`] with a one-line reason): a script that
//! changes the page's HTML (or adds to it), other scripts from the web, several scripts or canvases, `onBeforeCompile`
//! shader edits or `gl_PointSize` on `Points` (WebGPU materials don't run them), a script error or a three.js
//! `console.error` (a file loaded from the web is one: the helper has no network), frames that come out one flat
//! colour, no helper installed. Raw WebGL without three.js is not taken ([`Native::NotThree`]).
//!
//! Time: the helper runs the page at 60 frames a second and capture frame `i` is helper frame `round(t * 60)`, so
//! `requestAnimationFrame` steps on the 60 Hz grid the browser capture uses (a `rotation += 0.01` loop moves at its
//! browser speed); the frames in between run without being drawn.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rayon::prelude::*;
use serde_json::{Value, json};

/// Why a page did not take the native route.
#[derive(Debug, Clone, PartialEq)]
pub enum Native {
    /// Not a local three.js page: the other routes take it as before.
    NotThree,
    /// A three.js page this route can't draw: why, in a few words (the browser records it).
    Fallback(String),
}

/// The line a fallback adds to the capture's output (and the `page` reply): this text, then why.
pub const FALLBACK: &str = "3D page recorded with the browser: ";

/// The page's inline script, written into the capture folder for the helper.
const INLINE: &str = "page-3d.js";
/// requestAnimationFrame rate of the browser capture (tools/capture: a 60 Hz display between frames).
const RAF_HZ: f64 = 60.0;
const SEED: u32 = 12345;
/// The canvas raster's key (capture-page.js `sig(el) + '|canvas'` for a canvas appended to the body).
const KEY: &str = "body>canvas|canvas";
/// Frames encoded together (memory: one 1080p frame is 8 MB).
const BATCH: usize = 8;

enum Main {
    Inline(String),
    File(PathBuf),
}

/// Record `page` into `dir` with the 3D helper and replay it to native layers; `opts` as for
/// [`crate::graphic_code::capture_page`]. Returns the lines the capture prints, like the other routes. A page with
/// HTML of its own (a title over the scene, a gradient page background) has that HTML recorded by the built-in
/// renderer without the 3D script, and the 3D frames go under it. On a [`Native::Fallback`] nothing it wrote is left
/// in `dir`.
pub fn record(page: &str, dir: &Path, opts: &[String]) -> Result<String, Native> {
    let Ok((o, id)) = assembly_html::plan(page, dir, opts) else { return Err(Native::NotThree) };
    let Ok(html) = std::fs::read_to_string(&o.page) else { return Err(Native::NotThree) };
    let folder = o.page.parent().map(Path::to_path_buf).unwrap_or_default();
    let main = match main_script(&html, &folder) {
        Ok(Some(m)) => m,
        Ok(None) => return Err(Native::NotThree),
        Err(why) => return Err(Native::Fallback(why)),
    };
    let fall = |w: &str| Native::Fallback(w.to_string());
    if o.control.is_some() {
        return Err(fall("it is seeked with --control"));
    }
    // shader source kept in the page's `<script type="x-shader/...">` tags: an inline script reads it from there
    let main = match main {
        Main::Inline(c) => Main::Inline(with_script_text(&c, &html)),
        m => m,
    };
    let code = match &main {
        Main::Inline(c) => c.clone(),
        Main::File(p) => std::fs::read_to_string(p).unwrap_or_default(),
    };
    if code.contains("CSS3DRenderer") {
        return Err(fall("its CSS 3D elements are drawn by the browser"));
    }
    if let Some(why) = shader_why(&code) {
        return Err(fall(why));
    }
    if let Some(why) = script_html_why(&code, &html) {
        return Err(Native::Fallback(why));
    }
    let css = strip_comments(&blocks(&html, "style").concat());
    let has_html = match body_why(&html, &css) {
        Some(Html::Several) => return Err(fall("the page has several canvases")),
        Some(Html::Shown) => true,
        None => false,
    };
    let Ok(cfg) = assembly_scene::HelperConfig::locate() else {
        return Err(fall("the 3D helper is not installed (a separate download)"));
    };
    std::fs::create_dir_all(dir).map_err(|e| Native::Fallback(format!("{}: {e}", dir.display())))?;
    let before = names_in(dir);
    let started = Instant::now();
    let page_html = (has_html || !page_bg(&html, &css).2).then(|| (page, opts, without_scripts(&html)));
    let done = draw(&o, &id, main, &html, &css, &folder, dir, cfg, page_html)
        .and_then(|n| assembly_html::tools::replay(dir).map(|r| (n, r)).map_err(|e| format!("replay: {e}")));
    match done {
        Ok((n, replayed)) => {
            let ms = started.elapsed().as_millis();
            let summary = json!({"id": id, "route": "page", "renderer": "native-3d", "frames": n, "ms": {"total": ms}});
            Ok(format!("{summary}\n{replayed}\n"))
        }
        Err(why) => {
            // everything this route (and the built-in renderer under it) wrote goes
            for f in names_in(dir).into_iter().filter(|f| !before.contains(f)) {
                let _ = std::fs::remove_file(dir.join(f));
            }
            Err(Native::Fallback(why))
        }
    }
}

/// The file names in `dir` (empty when it can't be read).
fn names_in(dir: &Path) -> Vec<std::ffi::OsString> {
    std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.file_name()).collect()
}

/// Run the page in the helper and write the frames, capture.json and source.json into `dir`. With `page_html`
/// (the page, its capture options and its text without scripts) the built-in renderer records the page's HTML first
/// and the frames go under it. Returns the frame count.
#[allow(clippy::too_many_arguments)]
fn draw(
    o: &assembly_html::Opts,
    id: &str,
    main: Main,
    html: &str,
    css: &str,
    folder: &Path,
    dir: &Path,
    cfg: assembly_scene::HelperConfig,
    page_html: Option<(&str, &[String], String)>,
) -> Result<usize, String> {
    let (w, h) = o.size;
    let fps = o.fps;
    let t0 = o.start;
    let n = ((o.seconds * fps).round() as usize).max(1);
    let script = match main {
        Main::File(p) => p,
        Main::Inline(code) => {
            let p = dir.join(INLINE);
            std::fs::write(&p, code).map_err(|e| format!("{}: {e}", p.display()))?;
            p
        }
    };
    let time_of = |i: usize| t0 + i as f64 / fps;
    let frame_of = |t: f64| (t * RAF_HZ).round().clamp(0.0, f64::from(u32::MAX - 1)) as u32;
    let load = assembly_scene::SceneLoad {
        script,
        assets_dir: folder.to_path_buf(),
        vendor_dir: assembly_scene::vendor_dir(&cfg.exe),
        controls_json: "{}".into(),
        fps: RAF_HZ as u32,
        duration_frames: frame_of(time_of(n.saturating_sub(1))).saturating_add(1),
        seed: SEED,
        width: w,
        height: h,
        frame_limit_ms: 20_000,
        setup_limit_ms: 60_000,
        overrides: None,
        videos: Vec::new(),
        page: Some(css.to_string()),
    };
    let cfg = assembly_scene::HelperConfig { frame_timeout: Duration::from_secs(30), load_timeout: Duration::from_secs(90), ..cfg };
    let mut helper = assembly_scene::SceneHelper::start_collecting_log(cfg).map_err(|e| format!("the 3D helper did not start: {e}"))?;
    let frames = run_frames(&mut helper, load, n, dir, &time_of, &frame_of);
    helper.stop();
    let Frames { same_as, flat } = frames?;
    if flat {
        return Err("the 3D frames came out as one flat colour".into());
    }
    let file = |i: usize| dir.join(format!("native3d_{i:05}.png"));
    let changed = same_as.iter().skip(1).any(|s| *s != Some(0));
    let mut raster = json!({"file": file(0), "box": [0, 0, w, h], "clip": [0, 0, w, h], "t": t0});
    if changed {
        // an unchanged frame is a hard link to the one it repeats (as the capture tools do)
        for (i, s) in same_as.iter().enumerate() {
            let Some(j) = *s else { continue };
            let to = file(i);
            let _ = std::fs::remove_file(&to);
            std::fs::hard_link(file(j), &to).or_else(|_| std::fs::copy(file(j), &to).map(drop)).map_err(|e| format!("{}: {e}", to.display()))?;
        }
        raster["frames"] = json!((0..n).map(file).collect::<Vec<_>>());
    }
    // the canvas: under the page's HTML, over its page background (z 0 in the built-in renderer's snapshot)
    let item = json!({"key": KEY, "k": "raster", "tag": "canvas", "w": w, "h": h, "m": [1, 0, 0, 1, 0, 0], "op": 1, "z": 0.25});
    // no Page background unless html / body paint a colour: the renderers clear to transparent (`SceneLoad::page`),
    // as on the browser route (capture-page.js `__capThree`)
    let clear_bg = |c: &str| {
        let c = c.replace(' ', "").to_ascii_lowercase();
        c.is_empty() || c == "transparent" || (c.starts_with("rgba(") && c.ends_with(",0)"))
    };
    let flag = "three.js page drawn natively (3D helper, no browser)";
    let cap_file = dir.join("capture.json");
    if let Some((page, opts, source)) = page_html {
        // the page's HTML (titles, labels, page background) by the built-in renderer, the 3D frames slotted under it
        assembly_html::record_source(page, dir, opts, Some(source)).map_err(|e| format!("the page's HTML: {}", short(e.why())))?;
        let text = std::fs::read_to_string(&cap_file).map_err(|e| format!("{}: {e}", cap_file.display()))?;
        let mut cap: Value = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", cap_file.display()))?;
        if let Some(frames) = cap["frames"].as_array_mut() {
            for f in frames.iter_mut() {
                if let Some(items) = f["items"].as_array_mut() {
                    items.push(item.clone());
                }
            }
        }
        cap["rasters"][KEY] = raster;
        let (hb, bb) = (cap["bg"]["html"].as_str().unwrap_or("").to_string(), cap["bg"]["body"].as_str().unwrap_or("").to_string());
        if clear_bg(&hb) && clear_bg(&bb) && cap["bg"].is_object() {
            cap["bg"]["transparent"] = json!(true);
        }
        cap["renderer"] = json!("native-3d");
        if let Some(flags) = cap["flags"].as_array_mut() {
            flags.push(json!(flag));
        }
        std::fs::write(&cap_file, cap.to_string()).map_err(|e| format!("{}: {e}", cap_file.display()))?;
        return Ok(n);
    }
    // reference stills (--refs), on the frame grid like capture.mjs `refTimes`
    let (t1, refs) = (t0 + n as f64 / fps, o.refs);
    let ctimes: Vec<f64> =
        (0..refs).map(|i| ((t0 + (t1 - t0) * (i as f64 + 0.5) / refs as f64) * 1000.0).round() / 1000.0).map(|t| (t * fps).round() / fps).collect();
    for (j, ct) in ctimes.iter().enumerate() {
        let i = (((ct - t0) * fps).round().max(0.0) as usize).min(n - 1);
        let (from, to) = (if changed { file(i) } else { file(0) }, dir.join(format!("ref_{j}.png")));
        std::fs::copy(&from, &to).map_err(|e| format!("{}: {e}", to.display()))?;
    }
    let page_abs = std::fs::canonicalize(&o.page).unwrap_or_else(|_| o.page.clone());
    let sha = {
        use sha2::{Digest, Sha256};
        let bytes = std::fs::read(&o.page).map_err(|e| format!("{}: {e}", o.page.display()))?;
        Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect::<String>()
    };
    let mut source = json!({"path": page_abs, "sha256": sha});
    if t0 > 0.0 {
        source["start"] = json!(t0);
    }
    let (html_bg, body_bg, _) = page_bg(html, css);
    let mut bg = json!({"html": html_bg, "body": body_bg});
    if clear_bg(&html_bg) && clear_bg(&body_bg) {
        bg["transparent"] = json!(true);
    }
    let frames: Vec<Value> = (0..n).map(|i| json!({"t": (time_of(i) * 1e6).round() / 1e6, "items": [item.clone()]})).collect();
    let cap = json!({
        "format": "appa-capture-1", "route": "page", "renderer": "native-3d", "id": id, "source": source, "webFonts": [], "W": w, "H": h, "fps": fps,
        "sampleFps": fps, "t0": t0, "t1": t1, "control": "native-3d", "unit": "s", "ctimes": ctimes, "bg": bg,
        "flags": [flag], "rasters": {KEY: raster}, "logs": [], "frames": frames,
    });
    for (name, v) in [("source.json", &source), ("capture.json", &cap)] {
        let p = dir.join(name);
        std::fs::write(&p, v.to_string()).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    Ok(n)
}

struct Frames {
    /// Per capture frame: `Some(j)` when it repeats frame `j`'s pixels (no file of its own yet).
    same_as: Vec<Option<usize>>,
    /// Every frame is one and the same flat colour.
    flat: bool,
}

/// Load the page and render capture frames `0..n`, writing each new picture as `native3d_<i>.png` (not `frames_*`: the built-in renderer owns those names).
fn run_frames(
    helper: &mut assembly_scene::SceneHelper,
    load: assembly_scene::SceneLoad,
    n: usize,
    dir: &Path,
    time_of: &dyn Fn(usize) -> f64,
    frame_of: &dyn Fn(f64) -> u32,
) -> Result<Frames, String> {
    let (w, h) = (load.width, load.height);
    helper.load(load).map_err(|e| short(&e.to_string()))?;
    log_why(helper)?;
    let mut out = Frames { same_as: Vec::with_capacity(n), flat: true };
    let mut first_px: Option<[u8; 4]> = None;
    let (mut last, mut last_k, mut last_new): (Vec<u8>, Option<u32>, usize) = (Vec::new(), None, 0);
    let mut batch: Vec<(PathBuf, Vec<u8>)> = Vec::new();
    for i in 0..n {
        let k = frame_of(time_of(i));
        let rgba = if last_k == Some(k) {
            None
        } else {
            let f = helper.frame(k, w, h).map_err(|e| short(&e.to_string()))?;
            log_why(helper)?;
            Some(f.rgba)
        };
        last_k = Some(k);
        match rgba {
            Some(px) if px != last => {
                let first = *first_px.get_or_insert_with(|| px.get(..4).and_then(|p| p.try_into().ok()).unwrap_or([0; 4]));
                out.flat &= px.chunks_exact(4).all(|p| p == first);
                batch.push((dir.join(format!("native3d_{i:05}.png")), px.clone()));
                last = px;
                last_new = i;
                out.same_as.push(None);
            }
            _ => out.same_as.push(Some(last_new)),
        }
        if batch.len() >= BATCH {
            encode(std::mem::take(&mut batch), w, h)?;
        }
    }
    encode(batch, w, h)?;
    log_why(helper)?; // what the last frames logged
    Ok(out)
}

/// Write straight-alpha RGBA frames as PNGs, in parallel.
fn encode(batch: Vec<(PathBuf, Vec<u8>)>, w: u32, h: u32) -> Result<(), String> {
    use image::ImageEncoder;
    batch.par_iter().try_for_each(|(file, px)| {
        let f = std::fs::File::create(file).map_err(|e| format!("{}: {e}", file.display()))?;
        let enc = image::codecs::png::PngEncoder::new_with_quality(
            std::io::BufWriter::new(f),
            image::codecs::png::CompressionType::Fast,
            image::codecs::png::FilterType::Adaptive,
        );
        enc.write_image(px, w, h, image::ExtendedColorType::Rgba8).map_err(|e| format!("{}: {e}", file.display()))
    })
}

/// Why the helper's log says this page is not drawn right: a script error (three.js logs one when it skips an
/// object), or HTML the script adds to the page (js/compat.js `htmlShown`).
fn log_why(helper: &assembly_scene::SceneHelper) -> Result<(), String> {
    let log = helper.log();
    if let Some(e) = log.iter().find_map(|l| l.strip_prefix("[script] error: ")) {
        return Err(format!("the scene logged an error: {}", short(e)));
    }
    if let Some(e) = log.iter().find_map(|l| l.strip_prefix("[script] page html: ")) {
        return Err(short(e));
    }
    Ok(())
}

/// One line of at most ~140 characters.
fn short(s: &str) -> String {
    let line = s.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
    if line.chars().count() > 140 { format!("{}...", line.chars().take(137).collect::<String>()) } else { line.to_string() }
}

// ------------------------------------------------------------------------------------------------ page reading

/// Each `<tag ...>body</tag>` of `html` (case-insensitive): (the opening tag's attributes, the body).
fn tags(html: &str, tag: &str) -> Vec<(String, String)> {
    let lower = html.to_ascii_lowercase();
    let (open, close) = (format!("<{tag}"), format!("</{tag}"));
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(i) = lower.get(at..).and_then(|r| r.find(&open)) {
        let start = at + i;
        let after = start + open.len();
        // `<scripts>` is not `<script>`
        if !lower.get(after..).and_then(|r| r.chars().next()).is_some_and(|c| c.is_whitespace() || c == '>' || c == '/') {
            at = after;
            continue;
        }
        let Some(gt) = lower.get(after..).and_then(|r| r.find('>')) else { break };
        let body = after + gt + 1;
        let end = lower.get(body..).and_then(|r| r.find(&close)).map_or(lower.len(), |j| body + j);
        out.push((html.get(after..after + gt).unwrap_or("").to_string(), html.get(body..end).unwrap_or("").to_string()));
        at = end.max(body);
    }
    out
}

fn blocks(html: &str, tag: &str) -> Vec<String> {
    tags(html, tag).into_iter().map(|(_, b)| b).collect()
}

/// Attribute `name` of an opening tag's attribute text (case-insensitive name, quoted or bare value).
fn attr(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = lower.get(from..)?.find(name) {
        let at = from + i;
        from = at + name.len();
        let starts = at == 0 || lower.get(..at).is_some_and(|b| b.ends_with(char::is_whitespace));
        let rest = lower.get(from..)?.trim_start();
        if !starts || !rest.starts_with('=') {
            continue;
        }
        let v = tag.get(tag.len() - rest.len() + 1..)?.trim_start();
        let val = if let Some(q) = v.strip_prefix('"') {
            q.split('"').next()
        } else if let Some(q) = v.strip_prefix('\'') {
            q.split('\'').next()
        } else {
            v.split(|c: char| c.is_whitespace() || c == '>').next()
        };
        return val.map(|s| s.trim().to_string());
    }
    None
}

/// A `<script src>` that is three.js itself (from a CDN or node_modules).
fn three_lib(src: &str) -> bool {
    let s = src.to_ascii_lowercase();
    let file = s.split(['?', '#']).next().unwrap_or("").rsplit('/').next().unwrap_or("");
    matches!(file, "three.module.js" | "three.module.min.js" | "three.min.js" | "three.js" | "three.webgpu.js" | "three.cjs")
}

/// The code imports three.js (bare, by subpath or by CDN URL) or uses the global `THREE`.
fn imports_three(code: &str) -> bool {
    static RE: std::sync::OnceLock<Option<regex::Regex>> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(r#"(?:\bfrom|\bimport)\s*\(?\s*['"](?:three(?:/[^'"]*)?|https?://[^'"]*/three(?:@[^/'"]*)?(?:/[^'"]*)?)['"]|\bTHREE\.[A-Z]"#).ok()
    })
    .as_ref()
    .is_some_and(|re| re.is_match(code))
}

/// The page's one script, when the page is a three.js page. `Ok(None)`: not one; `Err`: one this route can't run.
fn main_script(html: &str, folder: &Path) -> Result<Option<Main>, String> {
    let html = strip_html_comments(html);
    let (mut three, mut web, mut mains) = (false, None, Vec::new());
    for (tag, body) in tags(&html, "script") {
        let ty = attr(&tag, "type").unwrap_or_default().to_ascii_lowercase();
        if ty == "importmap" {
            three |= body.contains("three");
            continue;
        }
        if !(ty.is_empty() || ty == "module" || ty.contains("javascript") || ty.contains("ecmascript")) {
            continue; // shader source, JSON data...
        }
        match attr(&tag, "src") {
            Some(src) if three_lib(&src) => three = true,
            Some(src) if src.contains("://") || src.starts_with("//") => web = web.or(Some(src)),
            Some(src) => mains.push(Main::File(folder.join(src.trim_start_matches("./").trim_start_matches('/')))),
            None if body.trim().is_empty() => {}
            None => mains.push(Main::Inline(body)),
        }
    }
    three |= mains.iter().any(|m| match m {
        Main::Inline(c) => imports_three(c),
        Main::File(p) => std::fs::read_to_string(p).is_ok_and(|c| imports_three(&c)),
    });
    if !three {
        return Ok(None);
    }
    if let Some(src) = web {
        return Err(format!("it loads {} from the web", short(&src)));
    }
    match mains.len() {
        0 => Err("no script on the page draws the scene".into()),
        1 => Ok(mains.pop()),
        k => Err(format!("it has {k} scripts")),
    }
}

fn strip_between(s: &str, open: &str, close: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find(open) {
        out.push_str(rest.get(..i).unwrap_or(""));
        rest = rest.get(i + open.len()..).and_then(|r| r.find(close).and_then(|j| r.get(j + close.len()..))).unwrap_or("");
    }
    out.push_str(rest);
    out
}

fn strip_comments(css: &str) -> String {
    strip_between(css, "/*", "*/")
}

fn strip_html_comments(html: &str) -> String {
    strip_between(html, "<!--", "-->")
}

/// CSS rules (lower case): (selector, declarations). Rules inside `@media` blocks count too.
fn rules(css: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(j) = css.get(from..).and_then(|r| r.find('}')) {
        let close = from + j;
        let seg = css.get(from..close).unwrap_or("");
        if let Some(o) = seg.rfind('{') {
            let head = seg.get(..o).unwrap_or("");
            let sel = head.rsplit(['{', ';']).next().unwrap_or(head).trim();
            out.push((sel.to_ascii_lowercase(), seg.get(o + 1..).unwrap_or("").to_ascii_lowercase()));
        }
        from = close + 1;
    }
    out
}

/// Declarations that paint something (a background, border or shadow that is not none / transparent / 0).
fn paints(decls: &str) -> bool {
    decls.split(';').any(|d| {
        let Some((k, v)) = d.split_once(':') else { return false };
        let (k, v) = (k.trim(), v.trim().trim_end_matches("!important").trim());
        let painted = k.starts_with("background") || k.starts_with("border") || k == "box-shadow" || k == "outline" || k == "backdrop-filter";
        let nothing = matches!(v, "" | "none" | "transparent" | "0" | "0px" | "initial" | "unset" | "inherit")
            || v.replace(' ', "").starts_with("rgba(0,0,0,0)")
            || k.starts_with("border") && (k.ends_with("radius") || k.ends_with("collapse"));
        painted && !nothing
    })
}

/// What the page's own HTML shows besides the canvas.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Html {
    /// Text, images, styled boxes or CSS decorations: the built-in renderer records them over the 3D.
    Shown,
    /// More than one canvas: this route draws one.
    Several,
}

/// Whether the page's own HTML shows something besides its canvas.
fn body_why(html: &str, css: &str) -> Option<Html> {
    let html = strip_html_comments(html);
    let lower = html.to_ascii_lowercase();
    let start = lower.find("<body").and_then(|i| lower.get(i..)?.find('>').map(|j| i + j + 1)).or_else(|| lower.find("</head>").map(|i| i + 7)).unwrap_or(0);
    let end = lower.rfind("</body").filter(|e| *e >= start).unwrap_or(lower.len());
    let mut body = html.get(start..end)?.to_string();
    for t in ["script", "style", "noscript", "template"] {
        body = remove_tags(&body, t);
    }
    let rules = rules(css);
    let mut shown = rules.iter().any(|(sel, d)| (sel.contains(":before") || sel.contains(":after")) && d.contains("content"));
    let (mut text, mut canvases, mut rest) = (String::new(), 0, body.as_str());
    while let Some(i) = rest.find('<') {
        text.push_str(rest.get(..i).unwrap_or(""));
        let tag_end = rest.get(i..).and_then(|r| r.find('>')).map_or(rest.len(), |j| i + j);
        let tag = rest.get(i + 1..tag_end).unwrap_or("");
        rest = rest.get(tag_end + 1..).unwrap_or("");
        if tag.starts_with('/') || tag.starts_with('!') {
            continue;
        }
        let name = tag.split(|c: char| c.is_whitespace() || c == '/').next().unwrap_or("").to_ascii_lowercase();
        match name.as_str() {
            "canvas" => canvases += 1,
            "div" | "main" | "section" | "article" | "span" | "br" => shown |= styled(tag, &rules),
            _ => shown = true,
        }
    }
    text.push_str(rest);
    if canvases > 1 {
        return Some(Html::Several);
    }
    shown |= !text.replace("&nbsp;", " ").trim().is_empty();
    shown.then_some(Html::Shown)
}

/// The page's text with every `<script>` taken out (the HTML the built-in renderer records over the 3D).
fn without_scripts(html: &str) -> String {
    remove_tags(&strip_html_comments(html), "script")
}

/// Why the page's script changes the page's own HTML (changes an element that shows something, looks up several, or
/// looks one up by a computed name): the built-in renderer records that HTML without the script, so the browser takes
/// such a page. Looking up the canvas, an empty container, or a container only to put the canvas in is fine.
fn script_html_why(code: &str, html: &str) -> Option<String> {
    static RE: std::sync::OnceLock<Option<(regex::Regex, regex::Regex)>> = std::sync::OnceLock::new();
    let (lookup, computed) = RE
        .get_or_init(|| {
            let lookup = regex::Regex::new(
                r#"\b(getElementById|querySelector|querySelectorAll|getElementsByClassName|getElementsByTagName)\s*\(\s*(['"`])([^'"`]*)['"`]\s*\)"#,
            )
            .ok()?;
            let computed =
                regex::Regex::new(r#"\b(getElementById|querySelector|querySelectorAll|getElementsByClassName|getElementsByTagName)\s*\(\s*[^'"`\s)]"#).ok()?;
            Some((lookup, computed))
        })
        .as_ref()?;
    if let Some(m) = computed.find(code) {
        return Some(format!("its script looks up page HTML by a computed name ({})", short(m.as_str())));
    }
    let body = remove_tags(&strip_html_comments(html), "script");
    for c in lookup.captures_iter(code) {
        let (how, what) = (c.get(1).map_or("", |m| m.as_str()), c.get(3).map_or("", |m| m.as_str()).trim());
        if what.to_ascii_lowercase().starts_with("canvas") {
            continue; // `canvas`, `canvas.webgl`, `canvas#c`: the output canvas
        }
        let found = match how {
            "getElementById" => elements(&body, |tag| attr(tag, "id").is_some_and(|i| i == what)),
            "getElementsByClassName" => elements(&body, |tag| attr(tag, "class").is_some_and(|c| c.split_whitespace().any(|x| x == what))),
            "getElementsByTagName" => elements(&body, |tag| tag_name(tag) == what.to_ascii_lowercase()),
            // simple selectors only: #id, .class, tag; anything else could reach any element
            _ => match what.strip_prefix('#') {
                Some(id) if is_name(id) => elements(&body, |tag| attr(tag, "id").is_some_and(|i| i == id)),
                _ => match what.strip_prefix('.') {
                    Some(cl) if is_name(cl) => elements(&body, |tag| attr(tag, "class").is_some_and(|c| c.split_whitespace().any(|x| x == cl))),
                    _ if is_name(what) => elements(&body, |tag| tag_name(tag) == what.to_ascii_lowercase()),
                    _ => return Some(format!("its script looks up page HTML with \"{}\"", short(what))),
                },
            },
        };
        // one element the script never changes (the renderer's parent, a container) is fine; several are fine while
        // none shows anything
        if found.iter().all(|(tag, _)| tag_name(tag) == "canvas") {
            continue;
        }
        let shows = found.iter().any(|(tag, inner)| tag_name(tag) != "canvas" && !remove_tags(inner, "canvas").trim().is_empty());
        let single = matches!(how, "getElementById" | "querySelector");
        if if single { changes(code, c.get(0).map_or(0, |m| m.start()), c.get(0).map_or(0, |m| m.end())) } else { shows } {
            return Some(format!("its script changes the page's HTML ({what})"));
        }
    }
    None
}

/// Whether the element a lookup at `code[start..end]` finds is changed: a property or method that changes an element
/// is used on the lookup itself, or on the variable it is kept in; a lookup not kept in a plain variable counts as
/// changed (it can't be followed).
fn changes(code: &str, start: usize, end: usize) -> bool {
    const CHANGE: &str = r"(?:textContent|innerHTML|innerText|outerHTML|style|classList|className|setAttribute|removeAttribute|toggleAttribute|insertAdjacentHTML|insertAdjacentText|replaceChildren|replaceWith|remove|hidden|dataset|animate|value|src|width|height)\b";
    let chained = regex::Regex::new(&format!(r"^\s*\??\.\s*{CHANGE}")).ok();
    let after = code.get(end..).unwrap_or("");
    if chained.is_none_or(|re| re.is_match(after)) {
        return true;
    }
    let before = code.get(..start).unwrap_or("");
    let bound = regex::Regex::new(r"(?:const|let|var)\s+([A-Za-z_$][\w$]*)\s*=\s*(?:window\.)?(?:document\s*\.\s*)?$")
        .ok()
        .and_then(|re| re.captures(before))
        .and_then(|c| c.get(1));
    // the lookup used straight away for something else (`....appendChild(renderer.domElement)`): no change
    if bound.is_none() && after.trim_start().starts_with('.') {
        return false;
    }
    let Some(name) = bound.map(|m| regex::escape(m.as_str())) else { return true };
    regex::Regex::new(&format!(r"\b{name}\s*\??\.\s*{CHANGE}")).ok().is_none_or(|re| re.is_match(code))
}

/// `code` with each `document.getElementById('id').textContent` (or `innerHTML` / `innerText` / `text`) of a
/// non-JavaScript `<script id>` of the page (shader source, JSON data) replaced by that text as a string: the helper has
/// no page HTML to look it up in. A lookup of it in any other form is left alone (and falls back).
fn with_script_text(code: &str, html: &str) -> String {
    let html = strip_html_comments(html);
    let mut out = code.to_string();
    for (tag, body) in tags(&html, "script") {
        let ty = attr(&tag, "type").unwrap_or_default().to_ascii_lowercase();
        let js = ty.is_empty() || ty == "module" || ty == "importmap" || ty.contains("javascript") || ty.contains("ecmascript");
        let Some(id) = attr(&tag, "id").filter(|_| !js) else { continue };
        let pattern =
            format!(r#"(?:document\s*\.\s*)?getElementById\s*\(\s*['"`]{}['"`]\s*\)\s*\.\s*(?:textContent|innerHTML|innerText|text)\b"#, regex::escape(&id));
        let Ok(re) = regex::Regex::new(&pattern) else { continue };
        let lit = serde_json::Value::String(body).to_string();
        out = re.replace_all(&out, regex::NoExpand(&lit)).into_owned();
    }
    out
}

fn is_name(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_')
}

fn tag_name(tag: &str) -> String {
    tag.split(|c: char| c.is_whitespace() || c == '/' || c == '>').next().unwrap_or("").to_ascii_lowercase()
}

/// The elements of `body` whose opening tag (its text after `<`) passes `pick`: (opening tag, the text up to the
/// next tag of the same name closing, or empty for a void element).
fn elements(body: &str, pick: impl Fn(&str) -> bool) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(i) = body.get(at..).and_then(|r| r.find('<')) {
        let open = at + i + 1;
        let Some(j) = body.get(open..).and_then(|r| r.find('>')) else { break };
        let tag = body.get(open..open + j).unwrap_or("");
        at = open + j + 1;
        if tag.starts_with('/') || tag.starts_with('!') || !pick(tag) {
            continue;
        }
        let close = format!("</{}", tag_name(tag));
        let inner = body.get(at..).and_then(|r| r.to_ascii_lowercase().find(&close).and_then(|k| r.get(..k))).unwrap_or("");
        out.push((tag.to_string(), inner.to_string()));
    }
    out
}

fn remove_tags(html: &str, tag: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let (open, close) = (format!("<{tag}"), format!("</{tag}>"));
    let mut out = String::with_capacity(html.len());
    let mut at = 0;
    while let Some(i) = lower.get(at..).and_then(|r| r.find(&open)) {
        out.push_str(html.get(at..at + i).unwrap_or(""));
        let from = at + i;
        at = lower.get(from..).and_then(|r| r.find(&close)).map_or(lower.len(), |j| from + j + close.len());
    }
    out.push_str(html.get(at..).unwrap_or(""));
    out
}

/// An element's inline style, or a page rule naming its id or one of its classes, paints something.
fn styled(tag: &str, rules: &[(String, String)]) -> bool {
    if attr(tag, "style").is_some_and(|s| paints(&s.to_ascii_lowercase())) {
        return true;
    }
    let mut names: Vec<String> = attr(tag, "id").map(|i| format!("#{}", i.to_ascii_lowercase())).into_iter().collect();
    names.extend(attr(tag, "class").unwrap_or_default().split_whitespace().map(|c| format!(".{}", c.to_ascii_lowercase())));
    let names_it = |sel: &str| {
        names.iter().any(|n| {
            sel.match_indices(n.as_str())
                .any(|(i, _)| !sel.get(i + n.len()..).and_then(|r| r.chars().next()).is_some_and(|c| c.is_alphanumeric() || c == '-' || c == '_'))
        })
    };
    rules.iter().any(|(sel, d)| names_it(sel) && paints(d))
}

/// The page's html and body background colours as CSS text (`rgba(0, 0, 0, 0)` when unset, like the browser's
/// computed style), and whether both are plain colours (no gradient or image).
fn page_bg(html: &str, css: &str) -> (String, String, bool) {
    let (mut on_html, mut on_body, mut plain) = (None::<String>, None::<String>, true);
    let mut apply = |decls: &str, to_html: bool, to_body: bool| {
        for d in decls.split(';') {
            let Some((k, v)) = d.split_once(':') else { continue };
            let (k, v) = (k.trim().to_ascii_lowercase(), v.trim().trim_end_matches("!important").trim().to_string());
            let color = match k.as_str() {
                "background-color" => Some(v),
                "background-image" => {
                    plain &= v.eq_ignore_ascii_case("none");
                    None
                }
                "background" => {
                    let l = v.to_ascii_lowercase();
                    if l.contains("gradient(") || l.contains("url(") {
                        plain = false;
                        None
                    } else if l.starts_with("rgb") || l.starts_with("hsl") || l.starts_with("color(") {
                        v.find(')').and_then(|i| v.get(..=i)).map(str::to_string)
                    } else {
                        v.split_whitespace().next().map(str::to_string)
                    }
                }
                _ => None,
            };
            if let Some(c) = color {
                if to_html {
                    on_html = Some(c.clone());
                }
                if to_body {
                    on_body = Some(c);
                }
            }
        }
    };
    for (sel, decls) in rules(css) {
        let names: Vec<&str> = sel.split(',').map(str::trim).collect();
        let (h, b) = (names.iter().any(|n| matches!(*n, "html" | ":root")), names.contains(&"body"));
        if h || b {
            apply(&decls, h, b);
        }
    }
    let html_nc = strip_html_comments(html);
    let lower = html_nc.to_ascii_lowercase();
    for (open, is_html) in [("<html", true), ("<body", false)] {
        let Some(i) = lower.find(open) else { continue };
        let tag = html_nc.get(i + open.len()..).and_then(|r| r.split('>').next()).unwrap_or("");
        if let Some(st) = attr(tag, "style") {
            apply(&st, is_html, !is_html);
        }
    }
    let none = || "rgba(0, 0, 0, 0)".to_string();
    (on_html.unwrap_or_else(none), on_body.unwrap_or_else(none), plain)
}

/// Shader code the helper's WebGPU materials don't run: `onBeforeCompile` edits are never called, and a GLSL
/// `gl_PointSize` on `Points` is dropped (WebGPU draws every such point at 1 px).
fn shader_why(code: &str) -> Option<&'static str> {
    if code.contains("onBeforeCompile") {
        return Some("it edits three.js shaders with onBeforeCompile, which the 3D helper does not run");
    }
    if code.contains("gl_PointSize") && code.contains("Points(") {
        return Some("its shader sizes points with gl_PointSize, which the 3D helper draws at 1 px");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shaders_the_helper_does_not_run_go_to_the_browser() {
        let points = "const m = new THREE.ShaderMaterial({ vertexShader: `void main(){ gl_PointSize = 4.0; }` });\nscene.add(new THREE.Points(g, m));";
        assert!(shader_why(points).is_some_and(|w| w.contains("gl_PointSize")));
        assert!(shader_why("material.onBeforeCompile = (s) => {};").is_some_and(|w| w.contains("onBeforeCompile")));
        // sized PointsMaterial points are drawn natively (instanced sprites); so is a shader without point size
        assert_eq!(shader_why("scene.add(new THREE.Points(g, new THREE.PointsMaterial({ size: 2 })));"), None);
        assert_eq!(shader_why("new THREE.Mesh(g, new THREE.ShaderMaterial({ vertexShader: v }))"), None);
    }

    #[test]
    fn three_pages_are_found_and_their_one_script_picked() {
        let dir = Path::new("/p");
        let page = |body: &str| format!("<html><head><style>body{{margin:0}}</style></head><body>{body}</body></html>");
        let map = r#"<script type="importmap">{"imports":{"three":"https://unpkg.com/three@0.160.0/build/three.module.js"}}</script>"#;
        let m = main_script(&page(&format!("{map}<script type=\"module\">import * as THREE from 'three';</script>")), dir).unwrap();
        assert!(matches!(m, Some(Main::Inline(c)) if c.contains("import * as THREE")));
        // a Vite page: the module file imports three, no import map
        let tmp = std::env::temp_dir().join(format!("appa-page3d-main-{}", std::process::id()));
        std::fs::create_dir_all(tmp.join("src")).unwrap();
        std::fs::write(tmp.join("src/main.js"), "import { Scene } from 'three';").unwrap();
        let m = main_script(&page("<script type=\"module\" src=\"/src/main.js\"></script>"), &tmp).unwrap();
        assert!(matches!(m, Some(Main::File(p)) if p == tmp.join("src/main.js")));
        let _ = std::fs::remove_dir_all(&tmp);
        // classic: three.min.js from a CDN + an inline script on the global THREE
        let m = main_script(
            &page("<script src=\"https://cdn.jsdelivr.net/npm/three@0.149/build/three.min.js\"></script><script>const s = new THREE.Scene();</script>"),
            dir,
        );
        assert!(matches!(m, Ok(Some(Main::Inline(_)))));
        // not three: a 2D canvas page, raw WebGL
        assert!(matches!(main_script(&page("<canvas></canvas><script>c.getContext('webgl')</script>"), dir), Ok(None)));
        // three pages this route can't run
        let gsap =
            format!("{map}<script src=\"https://cdn.jsdelivr.net/npm/gsap@3/dist/gsap.min.js\"></script><script type=\"module\">import 'three'</script>");
        assert_eq!(main_script(&page(&gsap), dir).err().as_deref(), Some("it loads https://cdn.jsdelivr.net/npm/gsap@3/dist/gsap.min.js from the web"));
        let two = format!("{map}<script type=\"module\">import 'three'</script><script>console.log(1)</script>");
        assert_eq!(main_script(&page(&two), dir).err().as_deref(), Some("it has 2 scripts"));
        // shader sources and commented-out scripts are not scripts
        let shaders = format!(
            "{map}<script type=\"x-shader/x-vertex\">void main(){{}}</script><!-- <script>old()</script> --><script type=\"module\">import 'three'</script>"
        );
        assert!(matches!(main_script(&page(&shaders), dir), Ok(Some(Main::Inline(_)))));
    }

    #[test]
    fn the_page_html_besides_the_canvas_is_seen() {
        let css = "#app{position:fixed;inset:0} .title{color:#fff;background:rgba(0,0,0,.5)} .clear{background:transparent}";
        let doc = |b: &str| format!("<body>{b}<script type=module>import 'three'; const x = '<h1>not html</h1>';</script></body>");
        assert_eq!(body_why(&doc("<div id=\"app\"></div><canvas id=c></canvas>"), css), None);
        assert_eq!(body_why(&doc("<div class=\"clear\"></div>"), css), None);
        assert_eq!(body_why(&doc("<!-- <p>old</p> -->&nbsp;"), css), None);
        for shown in ["<div class=\"title\"></div>", "<h1>Hello</h1>", "<div>Revenue up 40%</div>", "<div style=\"border:1px solid #fff\"></div>"] {
            assert_eq!(body_why(&doc(shown), css), Some(Html::Shown), "{shown}");
        }
        assert_eq!(body_why(&doc(""), "body::after{content:'';background:red}"), Some(Html::Shown));
        assert_eq!(body_why(&doc("<canvas></canvas><canvas></canvas>"), css), Some(Html::Several));
        let page = "<body><h1 id=\"title\">Hi</h1><div id=\"app\"><canvas id=\"c\"></canvas></div><p class=\"n\">1</p></body>";
        assert_eq!(without_scripts("<p>a</p><script>x()</script><script type=module src=m.js></script>"), "<p>a</p>");
        // the script reaches the canvas or an empty container: fine; text it may change: the browser
        assert_eq!(script_html_why("document.getElementById('app').appendChild(r.domElement); document.querySelector('#c')", page), None);
        assert_eq!(script_html_why("document.querySelector('canvas')", page), None);
        assert_eq!(script_html_why("document.getElementById('title').textContent = 'x'", page).as_deref(), Some("its script changes the page's HTML (title)"));
        assert_eq!(script_html_why("document.querySelectorAll('.n')", page).as_deref(), Some("its script changes the page's HTML (.n)"));
        // a container with the title in it, used only to hold the canvas: fine; its title changed: the browser
        assert_eq!(script_html_why("const stage = document.getElementById('title'); stage.prepend(renderer.domElement);", page), None);
        assert_eq!(
            script_html_why("const cap = document.getElementById('title');\nfunction f(t) { cap.style.opacity = t; }", page).as_deref(),
            Some("its script changes the page's HTML (title)")
        );
        assert_eq!(script_html_why("document.querySelector('canvas.webgl')", page), None);
        assert!(script_html_why("const els = [document.getElementById('title')];", page).is_some());
        // an empty element the script fills in: the browser
        let chip = "<body><div id=\"stage\"><div id=\"chip\"></div></div></body>";
        assert_eq!(
            script_html_why("const chip = document.getElementById('chip'); chip.innerHTML = 'x';", chip).as_deref(),
            Some("its script changes the page's HTML (chip)")
        );
        assert_eq!(script_html_why("const stage = document.getElementById('stage'); stage.appendChild(r.domElement);", chip), None);
        // shader source in script tags is read in, so its lookup is gone
        let shader = "<script id=\"vs\" type=\"x-shader/x-vertex\">void main() { gl_Position = vec4(1.0); }</script><body></body>";
        let code = with_script_text("const v = document.getElementById('vs').textContent; const f = document.getElementById(\"fs\").textContent;", shader);
        assert_eq!(code, "const v = \"void main() { gl_Position = vec4(1.0); }\"; const f = document.getElementById(\"fs\").textContent;");
        assert_eq!(script_html_why(&code, shader), None);
        assert!(script_html_why("document.getElementById(name)", page).is_some());
        assert!(script_html_why("document.querySelector('#app > h1')", page).is_some());
    }

    #[test]
    fn page_background_reads_like_the_browser() {
        let bg = |html: &str| {
            let css = strip_comments(&blocks(html, "style").concat());
            page_bg(html, &css)
        };
        assert_eq!(bg("<style>body{margin:0;background:#000}</style>"), ("rgba(0, 0, 0, 0)".into(), "#000".into(), true));
        assert_eq!(bg("<style>html, body { background-color: rgb(10, 20, 30) }</style>"), ("rgb(10, 20, 30)".into(), "rgb(10, 20, 30)".into(), true));
        assert!(!bg("<style>body{background:linear-gradient(#000,#123)}</style>").2);
        assert_eq!(bg("<html><body style=\"background: navy\"></body></html>").1, "navy");
        assert_eq!(bg("<p>x</p>"), ("rgba(0, 0, 0, 0)".into(), "rgba(0, 0, 0, 0)".into(), true));
    }

    #[test]
    fn attributes_and_tags_read_any_case() {
        assert_eq!(attr(" TYPE=\"Module\" src='./a.js' defer", "src").as_deref(), Some("./a.js"));
        assert_eq!(attr(" data-src=x src=y.js", "src").as_deref(), Some("y.js"));
        assert_eq!(attr(" type=module", "src"), None);
        assert_eq!(tags("<SCRIPT>a</SCRIPT><scripts>b</scripts><script >c</script>", "script").len(), 2);
    }

    #[test]
    fn not_a_three_page_is_left_to_the_other_routes() {
        let dir = std::env::temp_dir().join(format!("appa-page3d-not-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let page = dir.join("card.html");
        std::fs::write(&page, "<body><div>Hi</div><script>function renderAt(t){}</script></body>").unwrap();
        let opts: Vec<String> = ["--seconds", "1"].iter().map(|s| s.to_string()).collect();
        assert_eq!(record(page.to_str().unwrap(), &dir.join("cap"), &opts), Err(Native::NotThree));
        let three = dir.join("three.html");
        std::fs::write(
            &three,
            "<body><h1 id=t>Title</h1><script type=module>import * as THREE from 'three'; document.getElementById('t').textContent = 'x';</script></body>",
        )
        .unwrap();
        let r = record(three.to_str().unwrap(), &dir.join("cap2"), &opts);
        assert_eq!(r, Err(Native::Fallback("its script changes the page's HTML (t)".into())));
        assert!(!dir.join("cap2").exists(), "a fallback before drawing writes nothing");
        let _ = std::fs::remove_dir_all(dir);
    }
}
