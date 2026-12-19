//! SPIKE (2026-11-11): run real JS (Three.js WebGPURenderer, or plain Canvas-2D-style code)
//! inside the app, frame-driven and sandboxed. Not production code: see spike-out/REPORT.md.
//!
//! Stack: deno_core (V8) + deno_web/deno_webidl (Event, TextDecoder, URL, ...) + deno_webgpu
//! (WebGPU on wgpu-core 29) + our own extension (`js/host.js`) that owns determinism, the
//! fake canvas, readback and the Canvas-2D ops (tiny-skia).
//!
//! ponytail: spike crate. It uses `unwrap`-free Results but skips the app's full never-crash
//! rules audit (unsafe-free, but no catch_unwind around V8, no capped allocations on hostile sizes).

mod assets;
mod canvas2d;
pub mod contract;
mod dom;
mod embedded_js;
pub mod glsl;
mod scene;
pub mod scene_helper;
mod svg;
mod svg_anim;
mod video;

pub use scene::{CameraInfo, Ease, LabelInfo, LightInfo, MaterialInfo, ObjectKind, Override, Overrides, Property, SceneObject, SceneOutline, Value};
pub use video::{ReadFrame, VideoSource};

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use deno_core::error::ModuleLoaderError;
use deno_core::{
    JsRuntime, ModuleLoadOptions, ModuleLoadReferrer, ModuleLoadResponse, ModuleLoader, ModuleResolveResponse, ModuleSource, ModuleSourceCode, ModuleSpecifier,
    ModuleType, OpState, PollEventLoopOptions, RuntimeOptions, op2, resolve_import, url::Url,
};
use deno_error::JsErrorBox;

pub struct EngineConfig {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// Clip length in frames; `render` refuses frames outside `0..duration_frames`.
    pub duration_frames: u32,
    pub seed: u32,
    /// The only directory scripts may read files from (via `api.assets.read`).
    pub assets_dir: PathBuf,
    /// Vendored libraries (three.js, appa helpers). Served read-only to the module loader.
    pub vendor_dir: PathBuf,
    pub frame_limit: Duration,
    pub setup_limit: Duration,
}

/// Straight-alpha RGBA8, row-major, no padding (the same type the helper client returns).
pub use assembly_scene::Frame;

pub struct Engine {
    rt: JsRuntime,
    allowed: Rc<RefCell<Vec<PathBuf>>>,
    tokio: tokio::runtime::Runtime,
    cfg: EngineConfig,
    /// `Some(k)`: the script's live state is setup plus frames `0..k` rendered in order, so a
    /// sequential script can render frame `k` next without a replay. `None`: anything else.
    next: Option<u32>,
    /// Each frame's control values (`track[k]` for frame `k`), applied to the frames a sequential
    /// replay runs; empty = the requested frame's values for all of them.
    controls_track: Vec<String>,
    /// The values the caller last set (the requested frame's), restored after a replay.
    controls: Option<String>,
    /// Called every few hundred ms while a sequential replay runs frames (the helper tells its
    /// client the request is still making progress, so a long seek is not taken for a hang).
    progress: Option<Box<dyn FnMut(u32)>>,
    /// Sent with every host call (`__appaHost.as(key)` in js/host.js): user code never sees it,
    /// so it cannot call into the host itself.
    host_key: String,
    /// A web page (its CSS), not a clip ([`Self::set_page`]).
    page: Option<String>,
}

#[derive(Default)]
pub(crate) struct FrameOut(Option<Frame>);
/// The assets folder, then the loaded script's folder (see `assets::read_from`), and the bytes
/// read so far in this host call (`assets::charge`).
pub(crate) struct AssetsDir(pub(crate) PathBuf, Option<PathBuf>, u64);

impl Engine {
    pub fn new(cfg: EngineConfig) -> Result<Self, String> {
        if cfg.width == 0 || cfg.height == 0 || cfg.fps == 0 || cfg.duration_frames == 0 {
            return Err("engine config: width, height, fps and duration_frames must be above 0".into());
        }
        let tokio = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
        let _guard = tokio.enter();
        let allowed = Rc::new(RefCell::new(Vec::new()));
        let loader = SandboxLoader { vendor: cfg.vendor_dir.canonicalize().map_err(|e| format!("vendor dir: {e}"))?, allowed: allowed.clone() };
        let rt =
            JsRuntime::try_new(RuntimeOptions { module_loader: Some(Rc::new(loader)), extensions: extensions(cfg.assets_dir.clone())?, ..Default::default() })
                .map_err(|e| format!("engine start failed: {e}"))?;
        use std::hash::BuildHasher;
        let host_key = format!("{:016x}", std::collections::hash_map::RandomState::new().hash_one(std::process::id()));
        Ok(Self { rt, allowed, tokio, cfg, next: None, controls_track: Vec::new(), controls: None, progress: None, host_key, page: None })
    }

    /// The script is a web page drawn natively (the engine's page route), with `css` its style sheets: they apply to
    /// the elements the script makes, and every three.js renderer it makes starts clearing to transparent, as the
    /// browser capture makes it. Call before `load`.
    pub fn set_page(&mut self, css: Option<String>) {
        self.page = css;
    }

    /// Load a user script (ES module exporting `render(frame, api)`, optional `setup(api)` and
    /// `controls`). `controls_json` overrides the script's declared control defaults.
    pub fn load(&mut self, script: &Path, controls_json: &str) -> Result<(), String> {
        self.load_inner(script, controls_json, true)?;
        self.next = Some(0);
        Ok(())
    }

    /// The script keeps state from frame to frame (a pasted browser loop, `getDelta()`,
    /// `mixer.update(dt)`, OrbitControls autoRotate), so frames render in order: asking for an
    /// earlier frame replays from frame 0, a later one runs the frames in between (not drawn).
    /// Frame N is the same picture whatever order frames are asked for.
    pub fn is_sequential(&self) -> bool {
        self.rt.op_state().borrow().has::<contract::Sequential>()
    }

    /// Run `code` (a host call that runs and draws the script's frame `n`).
    pub(crate) fn run_frame(&mut self, n: u32, code: String, what: &str) -> Result<(), String> {
        let seq = self.is_sequential();
        if seq {
            self.seek(n)?;
        }
        let in_order = self.next.take() == Some(n);
        self.run(code.clone(), self.cfg.frame_limit, what)?;
        if !seq && !in_order && self.is_sequential() {
            // It just turned out stateful, after frames ran out of order: redo it from frame 0.
            self.seek(n)?;
            self.next = None;
            self.run(code, self.cfg.frame_limit, what)?;
        }
        if in_order || self.is_sequential() {
            self.next = Some(n + 1);
        }
        Ok(())
    }

    /// Editor introspection of frame `n` (outline, pick, snapshot): `code(true)` runs `render(n)`
    /// without drawing and describes the scene, `code(false)` describes the scene as it is. A
    /// sequential script is brought to "frames `0..=n` ran" and described without running frame
    /// `n` again, so describing the frame just rendered (or rendering the frame just described)
    /// costs no replay.
    pub(crate) fn describe_frame(&mut self, n: u32, code: impl Fn(bool) -> String, what: &str) -> Result<(), String> {
        if !self.is_sequential() {
            // A capture run skips the scene draw, which leaves the state off the sequence.
            self.next = None;
            self.run(code(true), self.cfg.frame_limit, what)?;
            if !self.is_sequential() {
                return Ok(());
            }
        }
        if self.next != Some(n + 1) {
            self.seek(n + 1)?;
        }
        self.run(code(false), self.cfg.frame_limit, what)
    }

    /// Each frame's control values for sequential replays (see [`Self::set_controls`]).
    pub fn set_controls_track(&mut self, track: Vec<String>) {
        if track != self.controls_track && self.is_sequential() {
            self.next = None; // the frames so far ran with other values
        }
        self.controls_track = track;
    }

    /// Report replay progress (the frame being run) to `f`, at most every 250 ms.
    pub fn on_progress(&mut self, f: impl FnMut(u32) + 'static) {
        self.progress = Some(Box::new(f));
    }

    /// Bring a sequential script's state to "frames `0..n` rendered".
    /// ponytail: replays from frame 0 (no checkpoints: one V8 isolate per process and no live-heap
    /// snapshots), so seeking back to frame N costs N undrawn frames (1.5-3 ms each at 640x360,
    /// ~13 ms for a heavy 1080p scene). Progress is reported so the client never takes it for a hang.
    /// Upgrade: a pool of helper processes parked at checkpoint frames.
    fn seek(&mut self, n: u32) -> Result<(), String> {
        let mut tracked = false;
        if self.next.is_none_or(|k| k > n) {
            self.next = None;
            self.run("__appaHost.reset()".into(), self.cfg.setup_limit, "failed during setup")?;
            self.next = Some(0);
        }
        let mut told = std::time::Instant::now();
        while let Some(k) = self.next.filter(|&k| k < n) {
            self.next = None;
            if let Some(c) = self.controls_track.get(k as usize).cloned() {
                self.apply_controls(&c)?;
                tracked = true;
            }
            self.run(format!("__appaHost.frame({k}, false)"), self.cfg.frame_limit, &format!("failed at frame {k}"))?;
            self.next = Some(k + 1);
            if told.elapsed() > Duration::from_millis(250) {
                told = std::time::Instant::now();
                if let Some(f) = self.progress.as_mut() {
                    f(k);
                }
            }
        }
        if let Some(c) = self.controls.clone().filter(|_| tracked) {
            self.apply_controls(&c)?;
        }
        Ok(())
    }

    /// Validate a script without running `setup`: static lint, then import it and check the
    /// entry points and controls. Returns the normalized controls schema (JSON).
    pub fn check(&mut self, script: &Path) -> Result<String, String> {
        self.load_inner(script, "{}", false)?;
        self.controls_schema().ok_or_else(|| "script rejected: controls schema missing".to_string())
    }

    /// Normalized controls schema (JSON object of name -> spec) of the loaded script.
    pub fn controls_schema(&self) -> Option<String> {
        self.rt.op_state().borrow().try_borrow::<contract::ControlsSchema>().map(|s| s.0.clone())
    }

    /// Set control values (JSON object, partial) for the frames rendered after this call. The app
    /// sends each frame's evaluated keyframe values here; render(N) is a function of N and these.
    /// A sequential replay runs the earlier frames with [`Self::set_controls_track`]'s values.
    pub fn set_controls(&mut self, controls_json: &str) -> Result<(), String> {
        self.apply_controls(controls_json)?;
        self.controls = Some(controls_json.to_string());
        Ok(())
    }

    fn apply_controls(&mut self, controls_json: &str) -> Result<(), String> {
        let code = format!("__appaHost.setControls({controls_json:?})");
        self.run(code, self.cfg.frame_limit, "failed to set controls")
    }

    fn load_inner(&mut self, script: &Path, controls_json: &str, run_setup: bool) -> Result<(), String> {
        let script = script.canonicalize().map_err(|e| format!("script: {e}"))?;
        let source = std::fs::read_to_string(&script).map_err(|e| format!("script: {e}"))?;
        let issues = contract::lint(&source);
        if !issues.is_empty() {
            let file = script.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
            return Err(contract::rejection(&file, &issues));
        }
        if let Some(dir) = script.parent() {
            // ponytail: the script's own folder is readable by the loader (for its sibling modules)
            // and by asset loads (a page's own files sit next to its script).
            self.allowed.borrow_mut().push(dir.to_path_buf());
            self.rt.op_state().borrow_mut().borrow_mut::<AssetsDir>().1 = Some(dir.to_path_buf());
        }
        let url = Url::from_file_path(&script).map_err(|_| "bad script path".to_string())?;
        let c = &self.cfg;
        let code = format!(
            "__appaHost.load({:?}, {}, {}, {}, {}, {:?}, {}, {}, {})",
            url.as_str(),
            c.width,
            c.height,
            c.fps,
            c.seed,
            controls_json,
            c.duration_frames,
            run_setup,
            serde_json::to_string(&self.page).unwrap_or_else(|_| "null".into())
        );
        self.run(code, self.cfg.setup_limit, "failed during setup")
    }

    /// Make a host-decoded video available to scripts as `api.video(name)`. Call before `load`.
    pub fn add_video(&mut self, name: &str, source: VideoSource) -> Result<(), String> {
        let state = self.rt.op_state();
        let mut state = state.borrow_mut();
        let videos = state.try_borrow_mut::<video::VideoSources>().ok_or("engine has no video registry")?;
        videos.0.insert(name.to_string(), source);
        Ok(())
    }

    pub fn render(&mut self, frame: u32) -> Result<Frame, String> {
        self.render_overlay(frame, None)
    }

    /// Render `frame` with an editor overlay (grid, selection) drawn into this frame only.
    pub fn render_overlay(&mut self, frame: u32, overlay: Option<&scene::Overlay>) -> Result<Frame, String> {
        self.render_at(frame, 0.0, overlay)
    }

    /// [`Self::render_overlay`] `sub` (0..1) of a frame past `frame` (a motion-blur sub-sample): the
    /// script's `frame` is `frame + sub` and its time matches. A script that keeps state from frame
    /// to frame draws the whole frame (its state only exists at whole frames).
    pub fn render_at(&mut self, frame: u32, sub: f64, overlay: Option<&scene::Overlay>) -> Result<Frame, String> {
        if frame >= self.cfg.duration_frames {
            return Err(format!("failed at frame {frame}: frame is outside the clip (0..{})", self.cfg.duration_frames));
        }
        let sub = if self.is_sequential() || !sub.is_finite() { 0.0 } else { sub.clamp(0.0, 0.999_999) };
        let overlay = serde_json::to_string(&overlay).map_err(|e| e.to_string())?;
        self.run_frame(frame, format!("__appaHost.frame({frame}, true, {overlay:?}, {sub})"), &format!("failed at frame {frame}"))?;
        let out = self.rt.op_state().borrow_mut().try_take::<FrameOut>();
        out.and_then(|f| f.0).ok_or_else(|| format!("failed at frame {frame}: script produced no image"))
    }

    /// Run `code` (which returns a promise) to completion under a watchdog. A runaway script
    /// is stopped with V8 TerminateExecution from another thread.
    fn run(&mut self, code: String, limit: Duration, what: &str) -> Result<(), String> {
        self.rt.op_state().borrow_mut().borrow_mut::<AssetsDir>().2 = 0;
        let code = match code.strip_prefix("__appaHost.") {
            Some(call) => format!("__appaHost.as({:?}).{call}", self.host_key),
            None => code,
        };
        let handle = self.rt.v8_isolate().thread_safe_handle();
        let fired = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel::<()>();
        let fired2 = fired.clone();
        let vendor = self.cfg.vendor_dir.clone();
        let watchdog = std::thread::spawn(move || {
            if let Err(mpsc::RecvTimeoutError::Timeout) = rx.recv_timeout(limit) {
                fired2.store(true, Ordering::SeqCst);
                handle.terminate_execution();
            }
        });
        // Timers scheduled synchronously by the script need the tokio reactor (else V8 aborts).
        let _reactor = self.tokio.enter();
        let res: Result<(), String> = match self.rt.execute_script("appa:host", code) {
            Err(e) => Err(contract::describe_js(&e, &vendor)),
            Ok(p) => {
                let fut = self.rt.resolve(p);
                self.tokio
                    .block_on(self.rt.with_event_loop_promise(fut, PollEventLoopOptions::default()))
                    .map(|_| ())
                    .map_err(|e| contract::describe(&e, &vendor))
            }
        };
        drop(tx);
        let _ = watchdog.join();
        if fired.load(Ordering::SeqCst) {
            self.rt.v8_isolate().cancel_terminate_execution();
            if res.is_err() {
                return Err(format!("{what}: script exceeded the {} ms time limit and was stopped", limit.as_millis()));
            }
        }
        res.map_err(|e| if e.starts_with("script rejected: ") { e } else { format!("{what}: {e}") })
    }
}

fn raw_extensions(assets_dir: PathBuf) -> Vec<deno_core::Extension> {
    vec![
        deno_webidl::deno_webidl::init(),
        deno_web::deno_web::init(Arc::new(deno_web::BlobStore::default()), None, false, deno_web::InMemoryBroadcastChannel::default()),
        deno_webgpu::deno_webgpu::init(),
        appa_script::init(assets_dir),
    ]
}

/// The engine's extensions with all their JS compiled in (no build-machine paths read at startup).
fn extensions(assets_dir: PathBuf) -> Result<Vec<deno_core::Extension>, String> {
    embedded_js::embed(raw_extensions(assets_dir))
}

/// Module loader: bare `three` / `three/addons/*` / `appa/*` map to the vendored copies; every
/// other import must be a file inside the vendor dir or an allowed script dir. No http(s), no
/// arbitrary files.
struct SandboxLoader {
    vendor: PathBuf,
    allowed: Rc<RefCell<Vec<PathBuf>>>,
}

impl ModuleLoader for SandboxLoader {
    fn resolve(&self, specifier: &str, referrer: &str, _kind: deno_core::ResolutionKind) -> ModuleResolveResponse {
        // A three.js file on a CDN is the vendored copy; the other spellings of the addons path:
        // `three/examples/jsm/...` and no `.js` extension.
        let specifier = three_cdn(specifier).unwrap_or_else(|| specifier.to_string());
        let mut spec = specifier.strip_prefix("three/examples/jsm/").map_or_else(|| specifier.clone(), |r| format!("three/addons/{r}"));
        if spec.starts_with("three/addons/") && !spec.ends_with(".js") {
            spec.push_str(".js");
        }
        let specifier = spec.as_str();
        let mapped = match specifier {
            // compat lane: WebGPU build + clear errors for the WebGL-only names
            "three" => Some(self.vendor.join("appa/three-compat.js")),
            "three/webgpu" => Some(self.vendor.join("appa/three-webgpu.js")),
            "three/tsl" => Some(self.vendor.join("three/build/three.tsl.js")),
            // webgl-compat lane: every legacy EffectComposer pass is the WebGPU adapter module.
            s if s.starts_with("three/addons/postprocessing/") || s.starts_with("three/examples/jsm/postprocessing/") => {
                Some(self.vendor.join("appa/postprocessing.js"))
            }
            // DOM labels lane: the CSS renderers draw into the frame (js/dom.js).
            "three/addons/renderers/CSS2DRenderer.js" | "three/addons/renderers/CSS3DRenderer.js" => Some(self.vendor.join("appa/css-renderers.js")),
            s if s.starts_with("three/addons/") => Some(self.vendor.join("three/addons").join(&s["three/addons/".len()..])),
            s if s.starts_with("three/examples/jsm/") => Some(self.vendor.join("three/addons").join(&s["three/examples/jsm/".len()..])),
            // TTFLoader imports opentype.js from a CDN; serve the vendored copy instead.
            "https://cdn.jsdelivr.net/npm/opentype.js@1.3.4/+esm" => Some(self.vendor.join("opentype/opentype.module.js")),
            s if s.starts_with("appa/") => Some(self.vendor.join("appa").join(format!("{}.js", &s["appa/".len()..]))),
            _ => None,
        };
        match mapped {
            Some(p) => Url::from_file_path(p).map_err(|_| JsErrorBox::generic(format!("bad vendored path for {specifier}"))),
            None => {
                let mut url = resolve_import(specifier, referrer).map_err(JsErrorBox::from_err)?;
                // A sequential replay re-imports the script as `main.js?run=k`; its own relative
                // imports get the same query, so they are fresh module instances too.
                let run = Url::parse(referrer).ok().and_then(|r| r.query().filter(|q| q.starts_with("run=")).map(str::to_string));
                if let Some(q) = run.filter(|_| url.scheme() == "file" && url.to_file_path().is_ok_and(|p| !p.starts_with(&self.vendor))) {
                    url.set_query(Some(&q));
                }
                Ok(url)
            }
        }
    }

    fn load(&self, spec: &ModuleSpecifier, _referrer: Option<&ModuleLoadReferrer>, _options: ModuleLoadOptions) -> ModuleLoadResponse {
        ModuleLoadResponse::Sync(self.load_sync(spec))
    }
}

/// A three.js file on a CDN (`https://unpkg.com/three@0.160.0/build/three.module.js`, jsDelivr, esm.sh, Skypack:
/// pasted pages import it by URL) as its bare name, so the vendored copy serves it with no network:
/// `build/three.module.js` -> `three`, `build/three.webgpu.js` -> `three/webgpu`, `examples/jsm/X` or `addons/X`
/// -> `three/addons/X`. `None` for anything else.
fn three_cdn(spec: &str) -> Option<String> {
    let rest = spec.strip_prefix("https://").or_else(|| spec.strip_prefix("http://"))?;
    let at = rest.find("/three@").or_else(|| rest.find("/three/")).or_else(|| rest.strip_suffix("/three").map(str::len))?;
    let pkg = &rest[at + 1..];
    let path = pkg.split_once('/').map_or("", |(_, p)| p).split(['?', '#']).next().unwrap_or("");
    let build = |name: &str| path.strip_prefix("build/").is_some_and(|f| f == format!("{name}.js") || f.starts_with(&format!("{name}.")));
    if build("three.webgpu") {
        Some("three/webgpu".into())
    } else if build("three.tsl") {
        Some("three/tsl".into())
    } else if path.is_empty() || path == "+esm" || build("three") {
        Some("three".into()) // three.js, three.module.js, three.min.js, three.module.min.js
    } else {
        let addon = path.strip_prefix("examples/jsm/").or_else(|| path.strip_prefix("addons/"))?;
        Some(format!("three/addons/{addon}"))
    }
}

impl SandboxLoader {
    fn load_sync(&self, spec: &ModuleSpecifier) -> Result<ModuleSource, ModuleLoaderError> {
        let denied = || JsErrorBox::type_error(format!("import blocked by sandbox: {spec}"));
        if spec.scheme() != "file" {
            return Err(denied());
        }
        let path = spec.to_file_path().map_err(|_| denied())?.canonicalize().map_err(|_| denied())?;
        let allowed = path.starts_with(&self.vendor) || self.allowed.borrow().iter().any(|d| path.starts_with(d));
        if !allowed {
            return Err(denied());
        }
        let code = std::fs::read_to_string(&path).map_err(|e| JsErrorBox::generic(format!("{spec}: {e}")))?;
        Ok(ModuleSource::new(ModuleType::JavaScript, ModuleSourceCode::String(code.into()), spec, None))
    }
}

// ---------------------------------------------------------------- ops

#[op2(fast)]
fn op_appa_print(#[string] msg: &str, _is_err: bool) {
    // All script output goes to stderr: stdout carries the scene helper's protocol.
    eprintln!("[script] {msg}");
}

/// Read a file from the project assets folder or the script's folder (rules in `assets::read_from`).
#[op2]
#[buffer]
fn op_appa_asset(state: &mut OpState, #[string] name: &str) -> Result<Vec<u8>, JsErrorBox> {
    let AssetsDir(assets, script, used) = state.borrow_mut::<AssetsDir>();
    let roots: Vec<&Path> = std::iter::once(assets.as_path()).chain(script.as_deref()).collect();
    let bytes = assets::read_from(&roots, name).map_err(JsErrorBox::type_error)?;
    assets::charge(used, bytes.len(), name).map_err(JsErrorBox::range_error)?;
    Ok(bytes)
}

/// Decode PNG/JPEG/WebP (or SVG, rasterized at its own size) bytes -> [w u32 LE][h u32 LE][RGBA8...].
/// ponytail: 8-byte header instead of a serde struct; fine for a spike.
#[op2]
#[buffer]
fn op_appa_decode_image(state: &mut OpState, #[buffer] bytes: &[u8]) -> Result<Vec<u8>, JsErrorBox> {
    let (w, h, px) = if assembly_motion_svg::looks_like_svg(bytes) {
        svg::decode_image(state, bytes)?
    } else {
        let img = image::load_from_memory(bytes).map_err(|e| JsErrorBox::generic(format!("image decode: {e}")))?.to_rgba8();
        (img.width(), img.height(), img.into_raw())
    };
    let mut out = Vec::with_capacity(8 + px.len());
    out.extend_from_slice(&w.to_le_bytes());
    out.extend_from_slice(&h.to_le_bytes());
    out.extend_from_slice(&px);
    Ok(out)
}

/// Receive a depth readback (`vendor/appa/scene.js` depth: one f32 per pixel, rows top to bottom,
/// no padding) and store its bytes as the frame ([`Engine::render_depth`]).
#[op2(fast)]
fn op_appa_submit_depth(state: &mut OpState, #[buffer] data: &[u8], width: u32, height: u32) -> Result<(), JsErrorBox> {
    let len = (width as usize).checked_mul(height as usize).and_then(|n| n.checked_mul(4));
    if len != Some(data.len()) {
        return Err(JsErrorBox::generic("depth readback has the wrong size"));
    }
    state.put(FrameOut(Some(Frame { width, height, rgba: data.to_vec() })));
    Ok(())
}

/// Receive a GPU readback (premultiplied, padded rows, RGBA or BGRA 8-bit, or RGBA 16-bit float)
/// and store straight RGBA. A pixel whose colour is above its alpha (additive blending onto a
/// transparent clear) gets alpha = its brightest channel, so it composites like the drawn light.
#[op2(fast)]
fn op_appa_submit_gpu_frame(
    state: &mut OpState,
    #[buffer] data: &[u8],
    width: u32,
    height: u32,
    bytes_per_row: u32,
    bgra: bool,
    half: bool,
) -> Result<(), JsErrorBox> {
    let (w, h, bpr) = (width as usize, height as usize, bytes_per_row as usize);
    if data.len() < bpr * h || bpr < w * if half { 8 } else { 4 } {
        return Err(JsErrorBox::generic("readback buffer too small"));
    }
    if half {
        state.put(FrameOut(Some(Frame { width, height, rgba: dither_half(data, w, h, bpr) })));
        return Ok(());
    }
    let mut rgba = Vec::with_capacity(w * h * 4);
    for row in data.chunks(bpr).take(h) {
        for px in row[..w * 4].chunks_exact(4) {
            let (r, g, b) = if bgra { (px[2], px[1], px[0]) } else { (px[0], px[1], px[2]) };
            // additive light on a transparent clear (glow, particles) has colour above its alpha: lift the alpha so
            // it shows (over black it is exactly the rendered picture), instead of losing it
            let a = px[3].max(r).max(g).max(b);
            rgba.extend_from_slice(&[unpremul(r, a), unpremul(g, a), unpremul(b, a), a]);
        }
    }
    state.put(FrameOut(Some(Frame { width, height, rgba })));
    Ok(())
}

/// 8x8 Bayer matrix: the ordered-dither thresholds (0..64).
const BAYER8: [[u8; 8]; 8] = [
    [0, 32, 8, 40, 2, 34, 10, 42],
    [48, 16, 56, 24, 50, 18, 58, 26],
    [12, 44, 4, 36, 14, 46, 6, 38],
    [60, 28, 52, 20, 62, 30, 54, 22],
    [3, 35, 11, 43, 1, 33, 9, 41],
    [51, 19, 59, 27, 49, 17, 57, 25],
    [15, 47, 7, 39, 13, 45, 5, 37],
    [63, 31, 55, 23, 61, 29, 53, 21],
];

/// Premultiplied RGBA16F rows -> straight RGBA8 with an ordered dither on color (no banding in
/// smooth shading). A fixed pattern keyed by pixel position, so frames stay deterministic.
fn dither_half(data: &[u8], w: usize, h: usize, bpr: usize) -> Vec<u8> {
    static HALF: std::sync::OnceLock<Vec<f32>> = std::sync::OnceLock::new();
    let half = HALF.get_or_init(|| (0..=u16::MAX).map(f16_to_f32).collect());
    let mut rgba = Vec::with_capacity(w * h * 4);
    for (y, row) in data.chunks(bpr).take(h).enumerate() {
        for (x, px) in row[..w * 8].chunks_exact(8).enumerate() {
            let c = |i: usize| half[usize::from(u16::from_le_bytes([px[i], px[i + 1]]))];
            let a = c(6).max(c(0)).max(c(2)).max(c(4)).clamp(0.0, 1.0); // lifted as above
            let k = if a > 0.0 { 255.0 / a } else { 0.0 };
            let t = (f32::from(BAYER8[y % 8][x % 8]) + 0.5) / 64.0 - 0.5;
            let q = |v: f32| (v * k + t).round().clamp(0.0, 255.0) as u8;
            rgba.extend_from_slice(&[q(c(0)), q(c(2)), q(c(4)), (a * 255.0).round() as u8]);
        }
    }
    rgba
}

/// IEEE half -> f32 (a NaN channel comes out 0 above: `as u8` saturates NaN to 0).
fn f16_to_f32(h: u16) -> f32 {
    let sign = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let (e, m) = (i32::from((h >> 10) & 0x1f), f32::from(h & 0x3ff));
    sign * match e {
        0 => m * 2f32.powi(-24),
        31 if m == 0.0 => f32::INFINITY,
        31 => f32::NAN,
        _ => (1.0 + m / 1024.0) * 2f32.powi(e - 15),
    }
}

fn unpremul(c: u8, a: u8) -> u8 {
    if a == 0 { 0 } else { ((c as u32 * 255 + a as u32 / 2) / a as u32).min(255) as u8 }
}

deno_core::extension!(
    appa_script,
    deps = [deno_webidl, deno_web, deno_webgpu],
    ops = [
        op_appa_print,
        op_appa_asset,
        op_appa_decode_image,
        op_appa_submit_gpu_frame,
        op_appa_submit_depth,
        contract::op_appa_contract_schema,
        contract::op_appa_sequential,
        scene::op_appa_scene_overrides,
        scene::op_appa_scene_put,
        glsl::op_appa_glsl_to_wgsl,
        video::op_appa_video_size,
        video::op_appa_video_frame,
        canvas2d::op_c2d_new,
        canvas2d::op_c2d_resize,
        canvas2d::op_c2d_reset,
        canvas2d::op_c2d_size_ok,
        canvas2d::op_c2d_save,
        canvas2d::op_c2d_restore,
        canvas2d::op_c2d_transform,
        canvas2d::op_c2d_set_transform,
        canvas2d::op_c2d_get_transform,
        canvas2d::op_c2d_parse_color,
        canvas2d::op_c2d_color,
        canvas2d::op_c2d_gradient,
        canvas2d::op_c2d_pattern_new,
        canvas2d::op_c2d_pattern,
        canvas2d::op_c2d_num,
        canvas2d::op_c2d_str,
        canvas2d::op_c2d_dash,
        canvas2d::op_c2d_begin_path,
        canvas2d::op_c2d_move_to,
        canvas2d::op_c2d_line_to,
        canvas2d::op_c2d_quad_to,
        canvas2d::op_c2d_bezier_to,
        canvas2d::op_c2d_close_path,
        canvas2d::op_c2d_ellipse,
        canvas2d::op_c2d_arc_to,
        canvas2d::op_c2d_rect,
        canvas2d::op_c2d_round_rect,
        canvas2d::op_c2d_svg_path,
        canvas2d::op_c2d_path_stash,
        canvas2d::op_c2d_path_unstash,
        canvas2d::op_c2d_fill,
        canvas2d::op_c2d_stroke,
        canvas2d::op_c2d_clip,
        canvas2d::op_c2d_fill_rect,
        canvas2d::op_c2d_stroke_rect,
        canvas2d::op_c2d_clear_rect,
        canvas2d::op_c2d_draw_image,
        canvas2d::op_c2d_get,
        canvas2d::op_c2d_put,
        canvas2d::op_c2d_submit,
        canvas2d::op_c2d_add_font,
        canvas2d::op_c2d_text,
        canvas2d::op_c2d_measure,
        dom::op_dom_measure,
        dom::op_dom_draw,
        svg::op_appa_svg_frame,
        svg::op_appa_svg_at,
        svg::op_appa_parse_xml,
    ],
    esm_entry_point = "ext:appa_script/host.js",
    esm = [dir "js", "host.js", "contract.js", "assets.js", "compat.js", "canvas2d.js", "dom.js", "svg.js"],
    options = { assets_dir: PathBuf },
    state = |state, options| {
        state.put(AssetsDir(options.assets_dir, None, 0));
        state.put(FrameOut::default());
        state.put(video::VideoSources::default());
    },
);

pub(crate) fn put_frame(state: &mut OpState, f: Frame) {
    state.put(FrameOut(Some(f)));
}

#[cfg(test)]
mod tests {
    use super::three_cdn;

    #[test]
    fn three_cdn_urls_are_the_vendored_copy() {
        let cdn = |s: &str| three_cdn(s);
        assert_eq!(cdn("https://unpkg.com/three@0.160.0/build/three.module.js").as_deref(), Some("three"));
        assert_eq!(cdn("https://cdn.jsdelivr.net/npm/three@0.170/build/three.module.min.js").as_deref(), Some("three"));
        assert_eq!(cdn("https://esm.sh/three@0.160.0").as_deref(), Some("three"));
        assert_eq!(cdn("https://cdn.jsdelivr.net/npm/three/+esm").as_deref(), Some("three"));
        assert_eq!(cdn("https://unpkg.com/three@0.180.0/build/three.webgpu.js").as_deref(), Some("three/webgpu"));
        assert_eq!(cdn("https://unpkg.com/three@0.160.0/examples/jsm/controls/OrbitControls.js").as_deref(), Some("three/addons/controls/OrbitControls.js"));
        assert_eq!(cdn("https://cdn.jsdelivr.net/npm/three@0.170/addons/loaders/GLTFLoader.js?module").as_deref(), Some("three/addons/loaders/GLTFLoader.js"));
        assert_eq!(cdn("https://cdn.jsdelivr.net/npm/gsap@3/index.js"), None);
        assert_eq!(cdn("three"), None);
        assert_eq!(cdn("./three/build/three.module.js"), None);
    }
}
