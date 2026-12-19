//! Out-of-process scene rendering: the app talks to `appa-scene-helper`, a separate process that
//! hosts the V8 script engine (`crates/script-engine`). If the helper crashes or hangs, the request
//! fails with a [`SceneError::Helper`], the helper is killed, and the next request starts a fresh
//! one (replaying the last loaded scene and overrides). The calling process never panics.
//!
//! Wire format: one JSON [`Request`] per line on the helper's stdin, one JSON [`Reply`] per line
//! on its stdout. Pixels do not go through the pipe: the helper writes each frame's straight
//! RGBA bytes at offset 0 of a frame file the client created, and the client reads them back
//! (the file lives in the OS page cache, so this is two memcpys, no disk I/O in practice).
//! Script `console.*` output goes to the helper's stderr, which is inherited.

use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::{Overrides, SceneOutline};

/// Largest accepted frame side, in pixels (4K is 3840x2160; this leaves room for 8K).
pub const MAX_SIDE: u32 = 8192;

/// Wire protocol version. Bump it whenever [`Request`], [`Reply`] or [`SceneLoad`] change shape;
/// the client refuses a helper that answers the startup handshake with another number.
/// 4: `ControlsTrack`, and progress lines (`{"progress":k}`) before a long reply.
/// 5: structured scenes (`SceneLoad::structured`, `Edit`) removed with the editable 3D editor (V2).
/// 6: `Frame::sub` (motion-blur sub-frames) and `Frame::depth` (camera depth for depth of field).
/// 7: `SceneLoad::page` (a web page drawn natively: renderers clear to transparent, its style sheets apply).
pub const PROTOCOL: u32 = 7;

/// Build version shared by the app and the helper (both link this crate), for diagnostics.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Whether this platform can run the helper (macOS, Linux, Windows; Windows is unverified on real
/// hardware, see `docs/windows.md`). A missing or failing helper is the normal placeholder path.
pub const SUPPORTED: bool = cfg!(any(unix, windows));

/// File name of the helper executable.
pub const HELPER_NAME: &str = if cfg!(windows) { "appa-scene-helper.exe" } else { "appa-scene-helper" };

/// One rendered frame: straight-alpha sRGB RGBA8, row-major, no padding. Hand it to the render
/// pipeline with `assembly_frame::VideoFrame::rgba8(f.width, f.height, f.rgba)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Frame {
    /// A [`Pass::depth`] frame's per-pixel depth (scene units, 0 = nothing drawn).
    pub fn depth(&self) -> Vec<f32> {
        self.rgba.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect()
    }
}

/// A scene to load: an ES module exporting `render(frame, api)` (see `CLIP-CONTRACT.md`).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct SceneLoad {
    pub script: PathBuf,
    /// The only directory the script may read assets from.
    pub assets_dir: PathBuf,
    /// Vendored libraries (three.js, appa helpers); see [`vendor_dir`].
    pub vendor_dir: PathBuf,
    /// JSON object overriding the script's declared control defaults.
    pub controls_json: String,
    pub fps: u32,
    /// Clip length in frames (the contract's `ctx.durationFrames`).
    pub duration_frames: u32,
    pub seed: u32,
    /// Size `setup` runs at. A frame request at another size reloads the scene at that size.
    pub width: u32,
    pub height: u32,
    /// In-helper watchdogs (V8 TerminateExecution): a runaway script fails the frame/setup and
    /// the helper stays alive.
    pub frame_limit_ms: u64,
    pub setup_limit_ms: u64,
    /// Introspection overrides (keyed by outline object id), applied from frame 0.
    #[serde(default)]
    pub overrides: Option<Overrides>,
    /// Video sources the script can open with `api.video(name)`.
    #[serde(default)]
    pub videos: Vec<RawVideo>,
    /// A web page drawn natively (the engine's page route), not a clip: its style sheets (CSS text: they style the
    /// CSS2D / CSS3D labels the script makes), and every three.js renderer starts clearing to transparent, as the
    /// browser capture makes it (the page's own clear colour or scene background still wins).
    #[serde(default)]
    pub page: Option<String>,
}

/// The editor's free (view) camera: a perspective camera at `position` looking at `target`. The
/// helper draws through it instead of the shot camera until it is cleared; it never reaches the
/// model, export or other helpers.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct FreeCamera {
    pub position: [f64; 3],
    pub target: [f64; 3],
    /// Vertical field of view, degrees (0, 179).
    pub fov: f64,
}

/// Editor-only drawing on top of one frame (floor grid, selection outline). Sent per frame by the
/// 3D editor's viewer only; preview and export never send it, and it is not sticky, so it can never
/// reach an exported frame.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Overlay {
    #[serde(default)]
    pub grid: bool,
    /// Object ids to outline (the first is the active object).
    #[serde(default)]
    pub selected: Vec<String>,
}

/// What a frame request draws besides a whole frame's picture (compositions only; clips and the 3D
/// editor always draw whole frames).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pass {
    /// Fraction of a frame past `n`, `[0, 1)`: the script sees `frame` = n + sub and the matching
    /// time (motion-blur sub-samples). Ignored by scripts that keep state from frame to frame.
    pub sub: f64,
    /// Draw the camera depth instead of the picture: one little-endian `f32` per pixel (the
    /// frame's `rgba` bytes, rows top to bottom): distance in front of the camera along its view
    /// axis in scene units, 0 where nothing was drawn ([`Frame::depth`]).
    pub depth: bool,
}

/// What a [`SceneHelper::pick`] hit: the front-most visible object under the point.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PickHit {
    /// Outline object id (uuid for structured scenes).
    pub id: String,
    /// World-space hit point.
    pub point: [f64; 3],
}

/// A video handed to the helper as a file of back-to-back straight RGBA8 frames
/// (`width * height * 4` bytes each). Scene frame n shows video frame n, held on the last one.
/// ponytail: raw frames stand in for the app's decoder until it is wired in.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct RawVideo {
    pub name: String,
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
}

#[doc(hidden)]
#[derive(Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "op", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)] // one request at a time, serialized right away
pub enum Request {
    /// Startup handshake, sent once per started helper before anything else.
    Hello,
    Load(SceneLoad),
    /// `controls_json` (a JSON object, partial) is applied before rendering and stays in effect
    /// for later frames; send each frame's evaluated keyframe values with it.
    Frame {
        n: u32,
        width: u32,
        height: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        controls_json: Option<String>,
        /// Editor overlay for this frame only.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        overlay: Option<Overlay>,
        /// [`Pass::sub`] (protocol 6).
        #[serde(default, skip_serializing_if = "is_zero")]
        sub: f64,
        /// [`Pass::depth`] (protocol 6).
        #[serde(default, skip_serializing_if = "is_false")]
        depth: bool,
    },
    /// Replace all overrides; they apply from the next rendered frame on.
    SetOverrides(Overrides),
    /// Run frame `n`'s `render` without drawing and describe the scene.
    Outline {
        n: u32,
    },
    /// Ray-pick at (`x`, `y`), fractions of the frame from its top-left corner, at frame `n`.
    Pick {
        n: u32,
        x: f64,
        y: f64,
    },
    /// Draw through `view` (None = the shot camera again).
    SetView {
        view: Option<FreeCamera>,
    },
    /// Run frame `n`'s `render` without drawing, apply the overrides and describe every object's
    /// animatable values (`pose`); with `scene`, also the whole scene as Three.js `ObjectLoader`
    /// JSON (`scene.toJSON()`, the shot camera included). Used to convert code scenes (protocol 3).
    Snapshot {
        n: u32,
        #[serde(default)]
        scene: bool,
        /// Like [`Request::Frame`]'s: applied first and stays in effect.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        controls_json: Option<String>,
    },
    /// Each frame's control values (`track[k]` for frame `k`), for a script that keeps state from
    /// frame to frame: a replay of earlier frames runs each with its own values. Empty = none.
    ControlsTrack {
        track: Vec<String>,
    },
}

fn is_zero(v: &f64) -> bool {
    *v == 0.0
}

fn is_false(v: &bool) -> bool {
    !*v
}

/// While a request replays many frames, the helper writes this line every few hundred ms before
/// its reply; the client's timeout restarts at each one (up to [`MAX_PROGRESS_WAITS`] timeouts in all).
pub const PROGRESS_PREFIX: &str = "{\"progress\":";
/// A request that keeps sending progress lines may take this many times its timeout in all
/// (10 s frames: 5 min, enough to seek a heavy 1080p scene ~20000 frames), then the helper is restarted.
pub const MAX_PROGRESS_WAITS: u32 = 30;

#[doc(hidden)]
#[derive(Debug, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Reply {
    /// Set when the request failed inside the engine ("failed at frame N: ...").
    pub error: Option<String>,
    pub width: u32,
    pub height: u32,
    /// Engine time for this request (render + readback), measured inside the helper.
    pub engine_ms: f64,
    /// `Load` only: the script's normalized controls schema (JSON object of name -> spec).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controls_schema: Option<String>,
    /// `Outline` only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outline: Option<SceneOutline>,
    /// `Pick` only (None = nothing under the point).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pick: Option<PickHit>,
    /// `Snapshot` only: `{pose: [...], scene?, camera?, ids?}` (see `vendor/appa/scene.js` snapshot).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<serde_json::Value>,
    /// `Hello` only: the helper's [`PROTOCOL`] and [`VERSION`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SceneError {
    /// The script failed (exception, runaway loop stopped by the watchdog, nothing drawn, bad
    /// controls). The helper is still running; other frames may work.
    Script(String),
    /// The helper crashed, hung past its timeout, or could not be found/started/reached. It has
    /// been stopped; the next request starts a new one.
    Helper(String),
    /// The request itself was invalid (e.g. a zero or oversized frame, bad overrides).
    Invalid(String),
}

impl std::fmt::Display for SceneError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Script(m) | Self::Helper(m) | Self::Invalid(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for SceneError {}

pub struct HelperConfig {
    /// Path to the `appa-scene-helper` executable.
    pub exe: PathBuf,
    /// How long the client waits for a frame before declaring the helper hung. Keep it above
    /// the scene's `frame_limit_ms` so the in-helper watchdog gets the first chance.
    pub frame_timeout: Duration,
    /// Same for starting the engine + loading the scene (cold start, setup, shader compile).
    pub load_timeout: Duration,
}

impl HelperConfig {
    /// The located helper ([`helper_exe`]) with default timeouts (10 s per frame, 60 s per load).
    pub fn locate() -> Result<Self, SceneError> {
        Ok(Self { exe: helper_exe()?, frame_timeout: Duration::from_secs(10), load_timeout: Duration::from_secs(60) })
    }
}

/// Find the helper executable: `$APPA_SCENE_HELPER`, then next to the running executable, then
/// (dev builds) `<target>/script-engine/{release,debug}/` where `<target>` is `$CARGO_TARGET_DIR`
/// or the repo's `target/` (build it with `--target-dir <target>/script-engine`, see
/// `docs/scene3d.md`), then the `$CARGO_TARGET_DIR` this binary was built with, then the macOS
/// bundle's `../Resources/` and `../MacOS/` (see [`helper_candidates`]).
pub fn helper_exe() -> Result<PathBuf, SceneError> {
    if !SUPPORTED {
        return Err(SceneError::Helper("3D clips are not supported on this platform yet".into()));
    }
    if let Some(p) = std::env::var_os("APPA_SCENE_HELPER") {
        let p = PathBuf::from(p);
        return if p.is_file() { Ok(p) } else { Err(SceneError::Helper(format!("APPA_SCENE_HELPER points at {}, which is not a file", p.display()))) };
    }
    let exe_dir = std::env::current_exe().ok().as_deref().and_then(Path::parent).map(Path::to_path_buf);
    let target = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target"));
    // Built-time target dir too, so a copied dev/bench build still finds the helper.
    let mut tried = helper_candidates(exe_dir.as_deref(), target, option_env!("CARGO_TARGET_DIR").map(PathBuf::from));
    if PUBLIC_BUILD {
        // only the places next to the engine: never a target dir (the build machine's folders)
        tried.retain(|p| exe_dir.as_deref().is_some_and(|d| p.starts_with(d)));
    }
    if let Some(p) = tried.iter().find(|p| p.is_file()) {
        return Ok(p.clone());
    }
    Err(SceneError::Helper(not_found(&tried)))
}

/// The "not found" message. It names the first place (next to the engine, where an install puts the helper)
/// and only the other places whose folder exists on this machine, so a release build does not list the folders
/// of the machine that built it.
fn not_found(tried: &[PathBuf]) -> String {
    let shown: Vec<String> =
        tried.iter().enumerate().filter(|(i, p)| *i == 0 || p.parent().is_some_and(Path::is_dir)).map(|(_, p)| p.display().to_string()).collect();
    format!("3D scene helper not found (set APPA_SCENE_HELPER; looked in {})", shown.join(", "))
}

/// Where [`helper_exe`] looks, in order: next to the running executable, `<target>` (the run's
/// `$CARGO_TARGET_DIR` or the repo `target/`), then `built` (the target dir at build time), then
/// the macOS .app bundle's `Contents/Resources` and `Contents/MacOS`.
fn helper_candidates(exe_dir: Option<&Path>, target: PathBuf, built: Option<PathBuf>) -> Vec<PathBuf> {
    let mut tried = Vec::new();
    if let Some(dir) = exe_dir {
        tried.push(dir.join(HELPER_NAME));
    }
    let built = built.filter(|b| *b != target);
    for t in std::iter::once(target).chain(built) {
        for profile in ["release", "debug"] {
            tried.push(t.join("script-engine").join(profile).join(HELPER_NAME));
        }
    }
    if let Some(dir) = exe_dir {
        tried.push(dir.join("../Resources").join(HELPER_NAME));
        tried.push(dir.join("../MacOS").join(HELPER_NAME));
    }
    tried
}

/// The vendored three.js + appa helpers the scripts import: `$APPA_SCENE_VENDOR`, then `vendor/`
/// next to the helper executable, then `../Resources/scene-vendor` (macOS .app bundle, where the
/// helper sits in `Contents/MacOS`, which may hold only code), then the repo's
/// `crates/script-engine/vendor` (dev builds).
pub fn vendor_dir(helper: &Path) -> PathBuf {
    if let Some(p) = std::env::var_os("APPA_SCENE_VENDOR") {
        return PathBuf::from(p);
    }
    let dir = helper.parent().unwrap_or(Path::new(""));
    [dir.join("vendor"), dir.join("../Resources/scene-vendor")]
        .into_iter()
        .find(|p| p.is_dir())
        .unwrap_or_else(|| if PUBLIC_BUILD { dir.join("vendor") } else { Path::new(env!("CARGO_MANIFEST_DIR")).join("../script-engine/vendor") })
}

/// A public release build (`ASSEMBLY_PUBLIC_BUILD` set at compile time by the packaging scripts): the helper and its
/// `vendor/` are looked for next to the engine only, never in the build machine's folders. Dev builds keep those.
const PUBLIC_BUILD: bool = option_env!("ASSEMBLY_PUBLIC_BUILD").is_some();

/// Embedded scene code as a file the helper can load: `$TMPDIR/appa-scene3d-<hash>/scene.js`, alone
/// in its folder. The loader lets a script import from its own folder, so that folder must hold
/// nothing else (a script in the shared temp folder could import any `.js` planted there). A folder
/// with anything else in it, or other content, is replaced; a new one is filled under a temp name
/// and renamed into place, so concurrent callers never see a half-written script.
/// ponytail: trusts the per-user temp folder (macOS `$TMPDIR`); a shared `/tmp` would need an
/// owner check against a folder pre-made by another user.
pub fn embedded_script(code: &str) -> Result<PathBuf, String> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    static N: AtomicU32 = AtomicU32::new(0);
    let mut h = DefaultHasher::new();
    code.hash(&mut h);
    let dir = std::env::temp_dir().join(format!("appa-scene3d-{:016x}", h.finish()));
    let file = dir.join("scene.js");
    // Only `scene.js`, holding exactly `code`.
    let alone = |d: &Path| {
        let names: Option<Vec<_>> = std::fs::read_dir(d).ok().map(|rd| rd.flatten().map(|e| e.file_name()).collect());
        names.is_some_and(|n| n == ["scene.js"]) && std::fs::read(d.join("scene.js")).is_ok_and(|b| b == code.as_bytes())
    };
    if alone(&dir) {
        return Ok(file);
    }
    let fail = |e: std::io::Error| format!("could not write the scene script {}: {e}", file.display());
    let tmp = std::env::temp_dir().join(format!("appa-scene3d-{:016x}.{}.{}.tmp", h.finish(), std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir(&tmp).and_then(|()| std::fs::write(tmp.join("scene.js"), code)).map_err(fail)?;
    let _ = std::fs::remove_dir_all(&dir);
    if std::fs::rename(&tmp, &dir).is_err() {
        // Another caller placed it first.
        let _ = std::fs::remove_dir_all(&tmp);
    }
    if alone(&dir) { Ok(file) } else { Err(format!("could not write the scene script {}", file.display())) }
}

struct Running {
    child: Child,
    stdin: ChildStdin,
    replies: Receiver<String>,
}

/// Client handle for one helper process. Not thread-safe by design: one request at a time.
pub struct SceneHelper {
    cfg: HelperConfig,
    frame_path: PathBuf,
    frame_file: File,
    running: Option<Running>,
    scene: Option<SceneLoad>,
    controls_schema: Option<String>,
    last_engine_ms: f64,
    helper_version: Option<String>,
    view: Option<FreeCamera>,
    track: Vec<String>,
    /// The helper's stderr lines (script `console.*` output), when collected ([`Self::start_collecting_log`]).
    log: Option<Arc<Mutex<Vec<String>>>>,
}

/// Most stderr lines a collecting client keeps.
const LOG_LINES: usize = 1000;

impl SceneHelper {
    /// Create the frame file and start the helper.
    pub fn start(cfg: HelperConfig) -> Result<Self, SceneError> {
        Self::start_with(cfg, None)
    }

    /// [`Self::start`], with the helper's stderr (script `console.*` output: `[script] ...` lines) collected for
    /// [`Self::log`] instead of printed.
    pub fn start_collecting_log(cfg: HelperConfig) -> Result<Self, SceneError> {
        Self::start_with(cfg, Some(Arc::default()))
    }

    /// The stderr lines collected so far (empty unless started with [`Self::start_collecting_log`]).
    pub fn log(&self) -> Vec<String> {
        self.log.as_ref().map(|l| l.lock().unwrap_or_else(PoisonError::into_inner).clone()).unwrap_or_default()
    }

    fn start_with(cfg: HelperConfig, log: Option<Arc<Mutex<Vec<String>>>>) -> Result<Self, SceneError> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let frame_path = std::env::temp_dir().join(format!("appa-scene-{}-{}.rgba", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        let frame_file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&frame_path)
            .map_err(|e| SceneError::Helper(format!("could not create frame file: {e}")))?;
        let mut me = Self {
            cfg,
            frame_path,
            frame_file,
            running: None,
            scene: None,
            controls_schema: None,
            last_engine_ms: 0.0,
            helper_version: None,
            view: None,
            track: Vec::new(),
            log,
        };
        me.ensure_running()?;
        Ok(me)
    }

    /// Process id of the running helper, if any (for diagnostics and tests).
    pub fn pid(&self) -> Option<u32> {
        self.running.as_ref().map(|r| r.child.id())
    }

    /// Engine time (render + GPU readback) of the last successful frame, measured in the helper.
    /// Wall time minus this is the transport + IPC overhead.
    pub fn last_engine_ms(&self) -> f64 {
        self.last_engine_ms
    }

    /// [`VERSION`] reported by the running helper in the startup handshake.
    pub fn helper_version(&self) -> Option<&str> {
        self.helper_version.as_deref()
    }

    /// The loaded script's normalized controls schema (JSON object of name -> spec).
    pub fn controls_schema(&self) -> Option<&str> {
        self.controls_schema.as_deref()
    }

    /// Stop the helper. The next request starts a new one.
    pub fn stop(&mut self) {
        if let Some(mut r) = self.running.take() {
            let _ = r.child.kill();
            let _ = r.child.wait();
        }
    }

    /// Load (or replace) the scene. Script errors during setup come back as
    /// [`SceneError::Script`] ("failed during setup: ...").
    pub fn load(&mut self, scene: SceneLoad) -> Result<(), SceneError> {
        check_size(scene.width, scene.height)?;
        if let Some(o) = &scene.overrides {
            o.validate().map_err(SceneError::Invalid)?;
        }
        self.scene = None;
        self.controls_schema = None;
        self.track = Vec::new();
        self.ensure_running()?;
        let timeout = self.cfg.load_timeout;
        let reply = self.request(&Request::Load(scene.clone()), timeout, "failed during setup")?;
        self.controls_schema = reply.controls_schema;
        self.scene = Some(scene);
        Ok(())
    }

    /// Render frame `n` of the loaded scene at `width`x`height`.
    pub fn frame(&mut self, n: u32, width: u32, height: u32) -> Result<Frame, SceneError> {
        self.render(n, width, height, None)
    }

    /// Like [`Self::frame`], first applying `controls_json` (this frame's evaluated control
    /// values, a JSON object; they stay in effect for later frames).
    pub fn frame_with_controls(&mut self, n: u32, width: u32, height: u32, controls_json: &str) -> Result<Frame, SceneError> {
        self.render(n, width, height, Some(controls_json.to_string()))
    }

    /// Each frame's evaluated control values (`track[k]` for frame `k`, the JSON
    /// [`Self::frame_with_controls`] takes) for a script that keeps state from frame to frame, so
    /// frame N is the same whatever frame was rendered before it. Empty = none (the scene has no
    /// keyframed controls). Survives a helper restart; a load clears it.
    pub fn set_controls_track(&mut self, track: Vec<String>) -> Result<(), SceneError> {
        if track == self.track {
            return Ok(());
        }
        self.track = track.clone();
        if self.running.is_some() && self.scene.is_some() {
            let timeout = self.cfg.frame_timeout;
            self.request(&Request::ControlsTrack { track }, timeout, "failed to set the controls track")?;
        }
        Ok(())
    }

    /// Replace all overrides (validated first). They apply from the next frame on and survive a
    /// helper restart.
    pub fn set_overrides(&mut self, overrides: Overrides) -> Result<(), SceneError> {
        overrides.validate().map_err(SceneError::Invalid)?;
        let Some(scene) = self.scene.as_mut() else {
            return Err(SceneError::Invalid("no scene loaded".into()));
        };
        scene.overrides = Some(overrides.clone());
        if self.running.is_some() {
            let timeout = self.cfg.frame_timeout;
            self.request(&Request::SetOverrides(overrides), timeout, "failed to set overrides")?;
        }
        Ok(())
    }

    /// Describe the scene the script renders at frame `n` (objects, transforms, materials,
    /// lights, cameras, shot camera). Values are the script's own; overrides are not reflected.
    pub fn outline(&mut self, n: u32) -> Result<SceneOutline, SceneError> {
        let what = format!("scene outline at frame {n}");
        self.revive(&what)?;
        let timeout = self.cfg.frame_timeout;
        let reply = self.request(&Request::Outline { n }, timeout, &what)?;
        reply.outline.ok_or_else(|| SceneError::Script(format!("{what}: no outline produced")))
    }

    /// The 3D editor's viewer frame: like [`Self::frame_with_controls`] plus an editor `overlay`
    /// (grid, selection outline) drawn into this frame only. Never use it for preview or export.
    pub fn frame_editor(&mut self, n: u32, width: u32, height: u32, controls_json: Option<&str>, overlay: Overlay) -> Result<Frame, SceneError> {
        self.render_with(n, width, height, controls_json.map(str::to_string), Some(overlay), Pass::default())
    }

    /// The front-most object at (`x`, `y`) (fractions of the frame from its top-left) at frame `n`,
    /// through the current camera (the free camera when set).
    pub fn pick(&mut self, n: u32, x: f64, y: f64) -> Result<Option<PickHit>, SceneError> {
        if !(0.0..=1.0).contains(&x) || !(0.0..=1.0).contains(&y) {
            return Err(SceneError::Invalid(format!("pick point ({x}, {y}) is outside the frame (0..=1)")));
        }
        let what = format!("pick at frame {n}");
        self.revive(&what)?;
        let timeout = self.cfg.frame_timeout;
        Ok(self.request(&Request::Pick { n, x, y }, timeout, &what)?.pick)
    }

    /// Frame `n` as data, for converting a code scene (see [`Request::Snapshot`]).
    pub fn snapshot(&mut self, n: u32, scene: bool, controls_json: Option<&str>) -> Result<serde_json::Value, SceneError> {
        let what = format!("scene snapshot at frame {n}");
        self.revive(&what)?;
        let timeout = self.cfg.frame_timeout;
        self.request(&Request::Snapshot { n, scene, controls_json: controls_json.map(str::to_string) }, timeout, &what)?
            .snapshot
            .ok_or_else(|| SceneError::Script(format!("{what}: no snapshot produced")))
    }

    /// Draw through the editor's free camera (None = the shot camera). Survives a helper restart.
    pub fn set_view(&mut self, view: Option<FreeCamera>) -> Result<(), SceneError> {
        if let Some(v) = &view
            && !(v.position.iter().chain(&v.target).all(|x| x.is_finite()) && v.fov > 0.0 && v.fov < 179.0)
        {
            return Err(SceneError::Invalid("free camera needs finite position/target and a fov in (0, 179)".into()));
        }
        self.view = view;
        if self.running.is_some() && self.scene.is_some() {
            let timeout = self.cfg.frame_timeout;
            self.request(&Request::SetView { view }, timeout, "failed to set the view camera")?;
        }
        Ok(())
    }

    fn render(&mut self, n: u32, width: u32, height: u32, controls_json: Option<String>) -> Result<Frame, SceneError> {
        self.render_with(n, width, height, controls_json, None, Pass::default())
    }

    /// Like [`Self::frame_with_controls`], drawing `pass`: a motion-blur sub-frame, or the camera
    /// depth instead of the picture.
    pub fn frame_pass(&mut self, n: u32, pass: Pass, width: u32, height: u32, controls_json: &str) -> Result<Frame, SceneError> {
        if !(0.0..1.0).contains(&pass.sub) {
            return Err(SceneError::Invalid(format!("sub-frame {} is outside 0..1", pass.sub)));
        }
        self.render_with(n, width, height, Some(controls_json.to_string()), None, pass)
    }

    fn render_with(
        &mut self,
        n: u32,
        width: u32,
        height: u32,
        controls_json: Option<String>,
        overlay: Option<Overlay>,
        pass: Pass,
    ) -> Result<Frame, SceneError> {
        check_size(width, height)?;
        let what = format!("failed at frame {n}");
        self.revive(&what)?;
        let timeout = self.cfg.frame_timeout;
        let Pass { sub, depth } = pass;
        let reply = self.request(&Request::Frame { n, width, height, controls_json, overlay, sub, depth }, timeout, &what)?;
        if (reply.width, reply.height) != (width, height) {
            return Err(SceneError::Script(format!("{what}: helper returned {}x{}, expected {width}x{height}", reply.width, reply.height)));
        }
        self.last_engine_ms = reply.engine_ms;
        let mut rgba = vec![0u8; rgba_len(width, height)];
        let mut file = &self.frame_file;
        file.seek(SeekFrom::Start(0)).and_then(|_| file.read_exact(&mut rgba)).map_err(|e| SceneError::Helper(format!("{what}: could not read frame: {e}")))?;
        Ok(Frame { width, height, rgba })
    }

    /// After a crash/hang: start a new helper and bring the scene back before the next request.
    fn revive(&mut self, what: &str) -> Result<(), SceneError> {
        if self.running.is_some() {
            return Ok(());
        }
        let scene = self.scene.clone().ok_or_else(|| SceneError::Invalid(format!("{what}: no scene loaded")))?;
        self.ensure_running()?;
        let timeout = self.cfg.load_timeout;
        self.request(&Request::Load(scene), timeout, what)?;
        if let Some(view) = self.view {
            let timeout = self.cfg.frame_timeout;
            self.request(&Request::SetView { view: Some(view) }, timeout, what)?;
        }
        if !self.track.is_empty() {
            let timeout = self.cfg.frame_timeout;
            self.request(&Request::ControlsTrack { track: self.track.clone() }, timeout, what)?;
        }
        Ok(())
    }

    fn ensure_running(&mut self) -> Result<(), SceneError> {
        if self.running.is_some() {
            return Ok(());
        }
        let mut command = Command::new(&self.cfg.exe);
        let stderr = if self.log.is_some() { Stdio::piped() } else { Stdio::inherit() };
        command.arg(&self.frame_path).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(stderr);
        // The Windows release app has no console: stop the helper from opening one.
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000); // CREATE_NO_WINDOW
        let mut child = command.spawn().map_err(|e| SceneError::Helper(format!("could not start {}: {e}", self.cfg.exe.display())))?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(SceneError::Helper("helper started without pipes".into()));
        };
        if let (Some(log), Some(err)) = (self.log.clone(), child.stderr.take()) {
            // Ends when the helper's stderr closes; a thread that can't start only loses the log.
            let _ = std::thread::Builder::new().name("appa-scene-helper-log".into()).spawn(move || {
                for line in BufReader::new(err).lines() {
                    let Ok(line) = line else { break };
                    let mut l = log.lock().unwrap_or_else(PoisonError::into_inner);
                    if l.len() < LOG_LINES {
                        l.push(line);
                    }
                }
            });
        }
        let (tx, replies) = mpsc::channel();
        // The reader thread ends when the helper's stdout closes (exit or crash).
        let reader = std::thread::Builder::new().name("appa-scene-helper-reader".into()).spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        if let Err(e) = reader {
            let _ = child.kill();
            let _ = child.wait();
            return Err(SceneError::Helper(format!("could not start the helper reader thread: {e}")));
        }
        self.running = Some(Running { child, stdin, replies });
        // Handshake: a helper from another build must not get requests it may misread.
        let what = format!("3D scene helper {}", self.cfg.exe.display());
        // Starting V8 is part of a cold start (slow on a busy machine), not of a frame.
        let timeout = self.cfg.load_timeout;
        let reply = match self.request(&Request::Hello, timeout, &what) {
            Ok(r) => r,
            // A helper too old to know `hello` answers with a script-level error.
            Err(SceneError::Script(e)) => Reply { error: Some(e), ..Reply::default() },
            Err(e) => return Err(e),
        };
        if reply.protocol != Some(PROTOCOL) {
            self.stop();
            let theirs = reply.protocol.map_or("an older protocol (no handshake)".to_string(), |p| format!("protocol {p}"));
            let version = reply.version.unwrap_or_else(|| "unknown".into());
            return Err(SceneError::Helper(format!(
                "{what} does not match this app: it speaks {theirs} (version {version}), the app needs protocol {PROTOCOL} (version {VERSION}). Reinstall the app or rebuild the helper."
            )));
        }
        self.helper_version = reply.version;
        Ok(())
    }

    /// Send one request and wait for its reply. Any transport failure stops the helper.
    fn request(&mut self, req: &Request, timeout: Duration, what: &str) -> Result<Reply, SceneError> {
        let line = serde_json::to_string(req).map_err(|e| SceneError::Invalid(format!("{what}: bad request: {e}")))?;
        let Some(r) = self.running.as_mut() else {
            return Err(SceneError::Helper(format!("{what}: helper is not running")));
        };
        let sent = writeln!(r.stdin, "{line}").and_then(|_| r.stdin.flush());
        // Progress lines (a sequential replay) restart `timeout`, but the whole request is still
        // capped: a script whose every frame runs just under its limit cannot hold the slot for days.
        let started = Instant::now();
        let deadline = started + timeout * MAX_PROGRESS_WAITS;
        let got = match sent {
            Err(_) => Err(RecvTimeoutError::Disconnected),
            Ok(()) => loop {
                let left = deadline.saturating_duration_since(Instant::now()).min(timeout);
                if left.is_zero() {
                    break Err(RecvTimeoutError::Timeout);
                }
                match r.replies.recv_timeout(left) {
                    Ok(text) if text.starts_with(PROGRESS_PREFIX) => continue,
                    got => break got,
                }
            },
        };
        let fail = match got {
            Ok(text) => match serde_json::from_str::<Reply>(&text) {
                Ok(reply) => {
                    return match reply.error {
                        Some(e) => Err(SceneError::Script(e)),
                        None => Ok(reply),
                    };
                }
                Err(e) => format!("helper sent an unreadable reply ({e})"),
            },
            // A stalled helper reports the configured timeout; only the progress cap reports the total.
            Err(RecvTimeoutError::Timeout) => {
                let waited = if Instant::now() >= deadline { started.elapsed() } else { timeout };
                format!("helper did not answer within {} ms and was restarted", waited.as_millis())
            }
            Err(RecvTimeoutError::Disconnected) => {
                let status = r.child.wait().map(|s| s.to_string()).unwrap_or_default();
                format!("helper crashed ({status}) and was restarted")
            }
        };
        self.stop();
        Err(SceneError::Helper(format!("{what}: {fail}")))
    }
}

impl Drop for SceneHelper {
    fn drop(&mut self) {
        self.stop();
        let _ = std::fs::remove_file(&self.frame_path);
    }
}

pub fn check_size(width: u32, height: u32) -> Result<(), SceneError> {
    if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
        return Err(SceneError::Invalid(format!("frame size {width}x{height} is out of range (1..={MAX_SIDE} per side)")));
    }
    Ok(())
}

/// Bytes in a straight-RGBA frame. Sizes are pre-checked against [`MAX_SIDE`], so this fits.
pub fn rgba_len(width: u32, height: u32) -> usize {
    (width as usize).saturating_mul(height as usize).saturating_mul(4)
}

/// Result of [`self_test`]: what was found, and the first problem, if any.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct SelfTest {
    /// Everything below worked: the app can render 3D clips.
    pub ok: bool,
    pub supported: bool,
    pub helper: Option<PathBuf>,
    /// The helper's [`VERSION`], once the handshake passed.
    pub version: Option<String>,
    pub protocol: u32,
    pub vendor: Option<PathBuf>,
    /// A tiny three.js WebGPU scene rendered the expected color.
    pub gpu: bool,
    pub engine_ms: Option<f64>,
    pub error: Option<String>,
}

// Clears to opaque (51, 102, 255) through three.js' WebGPU renderer: exercises V8, the vendored
// three.js and the GPU in one frame.
const SELF_TEST_SCRIPT: &str = "import * as THREE from 'three';
let renderer, scene, camera;
export async function setup(api) {
  renderer = new THREE.WebGPURenderer({ canvas: api.canvas, alpha: true });
  renderer.setPixelRatio(1);
  renderer.setSize(api.width, api.height, false);
  renderer.setClearColor(0x3366ff, 1);
  await renderer.init();
  scene = new THREE.Scene();
  camera = new THREE.PerspectiveCamera();
}
export function render() { renderer.render(scene, camera); }
";

/// Startup self-check: find the helper, start it (version handshake), find `vendor/`, and render
/// one 16x16 frame on the GPU. Takes a second or two (V8 + GPU start); never panics.
pub fn self_test() -> SelfTest {
    let mut t = SelfTest { supported: SUPPORTED, protocol: PROTOCOL, ..SelfTest::default() };
    if let Err(e) = run_self_test(&mut t) {
        t.error = Some(e.to_string());
    }
    t.ok = t.error.is_none() && t.gpu;
    t
}

fn run_self_test(t: &mut SelfTest) -> Result<(), SceneError> {
    let cfg = HelperConfig::locate()?;
    t.helper = Some(cfg.exe.clone());
    let vendor = vendor_dir(&cfg.exe);
    let mut helper = SceneHelper::start(cfg)?;
    t.version = helper.helper_version().map(str::to_string);
    if !vendor.join("three").is_dir() {
        return Err(SceneError::Helper(format!("3D scene libraries not found (no three/ in {})", vendor.display())));
    }
    t.vendor = Some(vendor.clone());
    let dir = std::env::temp_dir().join(format!("appa-scene-selftest-{}", std::process::id()));
    let script = dir.join("selftest.js");
    std::fs::create_dir_all(&dir)
        .and_then(|()| std::fs::write(&script, SELF_TEST_SCRIPT))
        .map_err(|e| SceneError::Helper(format!("could not write the self-test scene: {e}")))?;
    let scene = SceneLoad {
        script,
        assets_dir: dir.clone(),
        vendor_dir: vendor,
        controls_json: "{}".into(),
        fps: 30,
        duration_frames: 1,
        seed: 0,
        width: 16,
        height: 16,
        frame_limit_ms: 5_000,
        setup_limit_ms: 30_000,
        overrides: None,
        videos: Vec::new(),
        page: None,
    };
    let frame = helper.load(scene).and_then(|()| helper.frame(0, 16, 16));
    let _ = std::fs::remove_dir_all(&dir);
    let frame = frame?;
    t.engine_ms = Some(helper.last_engine_ms());
    let px = frame.rgba.get(..4).unwrap_or_default();
    // Allow for color management rounding; a missing GPU fails earlier with a script error.
    let near = |a: u8, b: u8| a.abs_diff(b) <= 8;
    t.gpu = matches!(px, [r, g, b, 255] if near(*r, 51) && near(*g, 102) && near(*b, 255));
    if !t.gpu {
        return Err(SceneError::Script(format!("GPU check rendered {px:?}, expected [51, 102, 255, 255]")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_not_found_message_skips_folders_that_do_not_exist_here() {
        let here = std::env::temp_dir();
        let tried = vec![
            here.join("next-to-engine/appa-scene-helper"),
            here.join("appa-scene-helper"),
            PathBuf::from("/private/tmp/build-root-that-is-not-here/target/script-engine/release/appa-scene-helper"),
        ];
        let m = not_found(&tried);
        assert!(m.contains("next-to-engine") && m.contains(&here.join("appa-scene-helper").display().to_string()), "{m}");
        assert!(!m.contains("build-root-that-is-not-here"), "{m}");
    }

    #[test]
    fn a_copied_binary_also_looks_in_its_build_target_and_the_app_bundle() {
        let t = helper_candidates(Some(Path::new("/x/MacOS")), PathBuf::from("/run"), Some(PathBuf::from("/built")));
        let want = [
            "/x/MacOS",
            "/run/script-engine/release",
            "/run/script-engine/debug",
            "/built/script-engine/release",
            "/built/script-engine/debug",
            "/x/MacOS/../Resources",
            "/x/MacOS/../MacOS",
        ];
        assert_eq!(t, want.iter().map(|d| Path::new(d).join(HELPER_NAME)).collect::<Vec<_>>());
        // the same target at run and build time is looked at once
        assert_eq!(helper_candidates(None, PathBuf::from("/t"), Some(PathBuf::from("/t"))).len(), 2);
    }
}
