//! Live code for LARP mode (LARP-29, product decision, 2026-12-14: "I want to see the code be written and the graphics that are
//! generated with that line of code … see the code line by line and see the graphic be updated by each line of logic,
//! so I can go: oh, it's making a circle. Oh, it's dividing it in half …").
//!
//! LARP-28 ([`crate::code_source`]) types the real function that paints a captured page's canvas; this module records
//! what that code actually does. A trace is one real run of the page in a headless browser at one frame time
//! (`tools/capture/trace.mjs`, an external helper run with Node: never linked into the app), recording every drawing
//! call into that canvas tagged with its source line, plus ~30–60 snapshots of the canvas spread over the calls. LARP
//! mode replays the snapshots in step with the code typing in ([`Schedule`]): as typing reaches a line that drew, the
//! Program advances to the snapshots made by the lines typed so far, in call order (a loop's snapshots play once its
//! body is in), and the last one is the finished picture.
//!
//! - [`Request`]: what to trace (the page, canvas id, frame time, size, the capture's time control, the paint function's
//!   lines). [`Request::for_capture`] builds one from a capture folder. Its [`Request::key`] hashes the tracer version,
//!   every source file's content, the canvas, the time and the sizes.
//! - [`Tracer`]: the cache (a per-user folder outside every project, `<media cache>/Code Traces`, bounded to
//!   [`MAX_CACHE_BYTES`] least-recently-used first) and the background runs (at most [`MAX_RUNNING`] at once, each under
//!   `catch_unwind`, stopped after [`HELPER_TIMEOUT`]; a failure is remembered and never retried in a loop). Nothing
//!   blocks: [`Tracer::ready`] answers from memory / disk at once and queues a run when the trace is missing.
//!   The app calls [`configure`] at startup; until then (tests, other hosts) the global tracer reads only and never runs.
//! - [`Trace`]: a parsed, validated trace (hostile input: sizes, counts and file names checked; snapshots must be files
//!   inside its folder). [`snapshot_path`] resolves a snapshot for the partly built graphic the Program draws
//!   (assembly_engine::graphic_outline `Craft::live`).
//!
//! Display only: traces never reach a project, undo, autosave or export.

use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use serde_json::Value;
use sha2::{Digest, Sha256};

/// trace.json's format, and the tracer's version (part of every key: a new tracer makes new traces).
pub const FORMAT: &str = "appa-code-trace-1";
const TRACER_VERSION: &str = "trace.mjs/2";
/// The cache's size bound, bytes (least recently used traces go first).
pub const MAX_CACHE_BYTES: u64 = 500 << 20;
/// Traces run at once, and how long one may take before it is stopped.
pub const MAX_RUNNING: usize = 2;
pub const HELPER_TIMEOUT: Duration = Duration::from_secs(60);
/// Snapshots asked for per trace, and the most accepted from one.
pub const SNAPSHOTS: usize = 48;
pub const MAX_SNAPS: usize = 64;
/// Largest trace.json read, snapshot file accepted, and source file hashed.
const MAX_TRACE_JSON: u64 = 4 << 20;
const MAX_SNAP_BYTES: u64 = 32 << 20;
const MAX_SOURCE_BYTES: u64 = 2 << 20;
const MAX_SOURCES: usize = 24;
/// Largest capture.json read for a request, traces kept parsed in memory, requests waiting.
const MAX_CAPTURE_BYTES: u64 = 20 << 20;
const MAX_LOADED: usize = 64;
const MAX_QUEUE: usize = 64;
/// Largest canvas side traced.
const MAX_SIDE: u32 = 8192;

// ---- requests ----------------------------------------------------------------------------------------------------

/// The lines of the paint function LARP mode types (its file's name, first and last line, 1-based): calls made from
/// inside them are tagged with their line.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Focus {
    pub file: String,
    pub first: usize,
    pub last: usize,
}

/// What to trace.
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    /// The page, and every file whose content keys the trace (the page and the scripts it loaded).
    pub page: PathBuf,
    pub sources: Vec<PathBuf>,
    pub canvas: String,
    /// Page time, seconds (on the capture's frame grid).
    pub t: f64,
    /// The page's viewport, and the snapshots' size (the canvas raster's own size).
    pub size: (u32, u32),
    pub snap_size: Option<(u32, u32)>,
    /// The capture's time control (`fn:renderAt`, `clock`, ...), its unit, start time and frame rate.
    pub control: String,
    pub unit: String,
    pub start: f64,
    pub fps: f64,
    pub focus: Option<Focus>,
}

/// What a capture folder says about its page (cached by capture.json's identity).
#[derive(Clone, Debug, Default)]
struct CaptureMeta {
    page: Option<PathBuf>,
    sources: Vec<PathBuf>,
    size: (u32, u32),
    fps: f64,
    t0: f64,
    control: String,
    unit: String,
    /// canvas id → its raster's pixel size.
    rasters: HashMap<String, (u32, u32)>,
}

fn file_key(path: &Path) -> Option<u64> {
    let m = std::fs::metadata(path).ok()?;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    "trace".hash(&mut h);
    path.hash(&mut h);
    m.len().hash(&mut h);
    m.modified().ok().hash(&mut h);
    Some(h.finish())
}

fn read_json(path: &Path, max: u64) -> Option<Value> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > max {
        return None;
    }
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// A PNG's size from its header (None: not a PNG, or a hostile size).
fn png_size(path: &Path) -> Option<(u32, u32)> {
    let mut head = [0u8; 24];
    std::fs::File::open(path).ok()?.read_exact(&mut head).ok()?;
    if head.get(..8)? != b"\x89PNG\r\n\x1a\n" || head.get(12..16)? != b"IHDR" {
        return None;
    }
    let be = |r: std::ops::Range<usize>| -> Option<u32> { Some(u32::from_be_bytes(head.get(r)?.try_into().ok()?)) };
    let (w, h) = (be(16..20)?, be(20..24)?);
    (w > 0 && h > 0 && w <= MAX_SIDE && h <= MAX_SIDE).then_some((w, h))
}

fn positive(v: &Value) -> Option<f64> {
    v.as_f64().filter(|x| x.is_finite() && *x > 0.0)
}

fn capture_meta(dir: &Path, item_source: Option<&str>) -> Option<Arc<CaptureMeta>> {
    type Metas = Mutex<HashMap<u64, Arc<CaptureMeta>>>;
    static C: OnceLock<Metas> = OnceLock::new();
    let cache = C.get_or_init(|| Mutex::new(HashMap::new()));
    let cap_path = dir.join("capture.json");
    let key = file_key(&cap_path)? ^ file_key(&dir.join("source.json")).unwrap_or(0) ^ file_key(&dir.join("loaded.json")).unwrap_or(0).rotate_left(7) ^ {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        item_source.hash(&mut h);
        h.finish()
    };
    if let Some(m) = cache.lock().unwrap_or_else(PoisonError::into_inner).get(&key) {
        return Some(m.clone());
    }
    let cap = read_json(&cap_path, MAX_CAPTURE_BYTES)?;
    let src = read_json(&dir.join("source.json"), 1 << 20).unwrap_or(Value::Null);
    let pick = |v: &Value| v["path"].as_str().or(v.as_str()).map(str::to_owned);
    let page = pick(&src).or_else(|| pick(&cap["source"])).or_else(|| item_source.map(str::to_owned)).filter(|p| !p.is_empty()).map(PathBuf::from);
    let mut sources: Vec<PathBuf> = page.iter().cloned().collect();
    let base = page.as_deref().and_then(Path::parent).map(Path::to_path_buf).unwrap_or_default();
    let loaded = read_json(&dir.join("loaded.json"), 1 << 20).unwrap_or(Value::Null);
    for p in loaded.as_array().into_iter().flatten().filter_map(Value::as_str).take(MAX_SOURCES) {
        let p = Path::new(p);
        let p = if p.is_absolute() { p.to_path_buf() } else { base.join(p) };
        if !sources.contains(&p) {
            sources.push(p);
        }
    }
    let dim = |v: &Value, d: u32| v.as_f64().filter(|x| x.is_finite() && *x >= 1.0 && *x <= f64::from(MAX_SIDE)).map_or(d, |x| x.round() as u32);
    let mut rasters = HashMap::new();
    for (k, r) in cap["rasters"].as_object().into_iter().flatten().take(256) {
        let Some(id) = crate::code_source::canvas_id(k) else { continue };
        let from_file = r["file"].as_str().and_then(|f| png_size(Path::new(f)));
        let from_box = r["box"].as_array().and_then(|b| Some((dim(b.get(2)?, 0), dim(b.get(3)?, 0)))).filter(|(w, h)| *w > 0 && *h > 0);
        if let Some(s) = from_file.or(from_box) {
            rasters.insert(id.to_string(), s);
        }
    }
    let meta = Arc::new(CaptureMeta {
        page,
        sources,
        size: (dim(&cap["W"], 1920), dim(&cap["H"], 1080)),
        fps: positive(&cap["fps"]).filter(|f| *f <= 240.0).unwrap_or(30.0),
        t0: cap["t0"].as_f64().filter(|x| x.is_finite() && x.abs() < 1e7).unwrap_or(0.0),
        control: cap["control"].as_str().filter(|c| c.len() <= 200).unwrap_or("auto").to_string(),
        unit: cap["unit"].as_str().filter(|u| matches!(*u, "s" | "frame" | "ms")).unwrap_or("s").to_string(),
        rasters,
    });
    let mut c = cache.lock().unwrap_or_else(PoisonError::into_inner);
    if c.len() >= 64 {
        c.clear();
    }
    c.insert(key, meta.clone());
    Some(meta)
}

impl Request {
    /// A trace of canvas `canvas` of the captured page in `dir` (`item_source`: the item's `capture.source`, when the
    /// folder doesn't name its page) at capture time `at` (seconds from the capture's start, on its frame grid),
    /// tagging the lines of `excerpt`. None when the page can't be found or the canvas wasn't recorded as a raster.
    pub fn for_capture(dir: &Path, item_source: Option<&str>, canvas: &str, at: f64, excerpt: Option<&crate::code_source::Excerpt>) -> Option<Request> {
        if !at.is_finite() || canvas.is_empty() || canvas.len() > 128 || !canvas.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
            return None;
        }
        let m = capture_meta(dir, item_source)?;
        let page = m.page.clone().filter(|p| p.is_file())?;
        let snap = *m.rasters.get(canvas)?;
        let t = m.t0 + at.max(0.0);
        let t = ((t * m.fps).round() / m.fps).max(0.0);
        let focus = excerpt.filter(|e| !e.lines.is_empty() && e.first_line > 0).map(|e| Focus {
            file: e.file.clone(),
            first: e.first_line,
            last: e.first_line.saturating_add(e.lines.len()).saturating_sub(1),
        });
        Some(Request {
            page,
            sources: m.sources.clone(),
            canvas: canvas.to_string(),
            t,
            size: m.size,
            snap_size: Some(snap),
            control: m.control.clone(),
            unit: m.unit.clone(),
            start: m.t0,
            fps: m.fps,
            focus,
        })
    }

    /// The cache key: the tracer's version, every source file's content, the canvas, the time, the sizes and the time
    /// control, as hex. Source files are hashed once per identity (path, size, time).
    pub fn key(&self) -> String {
        let mut h = Sha256::new();
        h.update(TRACER_VERSION.as_bytes());
        let ms = |x: f64| if x.is_finite() { (x * 1000.0).round() as i64 } else { 0 };
        h.update(
            format!(
                "|{}|{}|{:?}|{:?}|{}|{}|{}|{}|{:?}",
                self.canvas,
                ms(self.t),
                self.size,
                self.snap_size,
                self.control,
                self.unit,
                ms(self.start),
                ms(self.fps),
                self.focus
            )
            .as_bytes(),
        );
        for p in self.sources.iter().take(MAX_SOURCES) {
            h.update(b"|");
            h.update(source_hash(p));
        }
        let d = h.finalize();
        d.iter().take(16).map(|b| format!("{b:02x}")).collect()
    }

    /// The helper's arguments, after `<page> <outDir>`.
    fn args(&self, timeout: Duration) -> Vec<String> {
        let mut a = vec![
            "--canvas".into(),
            self.canvas.clone(),
            "--t".into(),
            format!("{}", if self.t.is_finite() { self.t.max(0.0) } else { 0.0 }),
            "--size".into(),
            format!("{}x{}", self.size.0, self.size.1),
            "--control".into(),
            self.control.clone(),
            "--unit".into(),
            self.unit.clone(),
            "--start".into(),
            format!("{}", if self.start.is_finite() { self.start } else { 0.0 }),
            "--fps".into(),
            format!("{}", if self.fps.is_finite() && self.fps > 0.0 { self.fps } else { 30.0 }),
            "--snapshots".into(),
            SNAPSHOTS.to_string(),
            "--timeout".into(),
            timeout.saturating_sub(Duration::from_secs(3)).max(Duration::from_secs(1)).as_millis().to_string(),
            "--watch-stdin".into(),
            "1".into(),
        ];
        if let Some((w, h)) = self.snap_size {
            a.extend(["--snap-size".into(), format!("{w}x{h}")]);
        }
        if let Some(f) = &self.focus {
            a.extend(["--focus".into(), format!("{}:{}:{}", f.file, f.first, f.last)]);
        }
        a
    }
}

/// A source file's content hash, once per identity ("missing" / "too large" are hashed as such).
fn source_hash(path: &Path) -> [u8; 32] {
    type Hashes = Mutex<HashMap<u64, [u8; 32]>>;
    static C: OnceLock<Hashes> = OnceLock::new();
    let cache = C.get_or_init(|| Mutex::new(HashMap::new()));
    let id = file_key(path);
    if let Some(h) = id.and_then(|k| cache.lock().unwrap_or_else(PoisonError::into_inner).get(&k).copied()) {
        return h;
    }
    let bytes = match std::fs::metadata(path) {
        Ok(m) if m.is_file() && m.len() <= MAX_SOURCE_BYTES => std::fs::read(path).unwrap_or_else(|_| b"unreadable".to_vec()),
        Ok(_) => b"too large".to_vec(),
        Err(_) => b"missing".to_vec(),
    };
    let h: [u8; 32] = Sha256::digest(&bytes).into();
    if let Some(k) = id {
        let mut c = cache.lock().unwrap_or_else(PoisonError::into_inner);
        if c.len() >= 512 {
            c.clear();
        }
        c.insert(k, h);
    }
    h
}

// ---- traces ------------------------------------------------------------------------------------------------------

/// One snapshot: the canvas after call `call` (0-based), made from source line `line` of the focus (0 = outside it),
/// by drawing call `op`, the first page frame being `top` (file, line).
#[derive(Clone, Debug, PartialEq)]
pub struct Snap {
    pub path: PathBuf,
    pub call: u64,
    pub line: usize,
    pub op: String,
    pub top: Option<(String, usize)>,
    /// Its call's page stack ([`Trace::stacks`]).
    pub stack: Option<usize>,
}

/// A call stack of the trace: its page frames (file name, line), innermost first, and how many calls had it.
pub type Stack = (Vec<(String, usize)>, u64);

/// A parsed trace: its snapshots in call order, the last one the finished picture.
#[derive(Clone, Debug, PartialEq)]
pub struct Trace {
    /// Its id in the registry ([`snapshot_path`]) and its cache key.
    pub id: u64,
    pub key: String,
    /// Drawing calls into the canvas in all.
    pub calls: u64,
    pub size: (u32, u32),
    pub focus: Option<Focus>,
    /// Snapshots in call order; the last is the canvas after the frame drew.
    pub snaps: Vec<Snap>,
    /// The drawing calls' page stacks, most calls first (at most [`MAX_STACKS`]): which function drew the picture, and
    /// which of its lines drew what ([`crate::code_source::painting_function`], [`Trace::line_in`]).
    pub stacks: Vec<Stack>,
}

/// Most call stacks read from a trace, and frames per stack.
pub const MAX_STACKS: usize = 2048;
const MAX_FRAMES: usize = 16;

impl Trace {
    /// Whether it is worth showing: something was drawn, and there is more than one picture to step through.
    pub fn useful(&self) -> bool {
        self.calls >= 2 && self.snaps.len() >= 2
    }

    /// Snapshot `k`'s line as an index into the focus's lines (None: made outside the paint function LARP mode types).
    pub fn snap_line(&self, k: usize) -> Option<usize> {
        let f = self.focus.as_ref()?;
        let l = self.snaps.get(k)?.line;
        (l >= f.first && l <= f.last && l > 0).then(|| l - f.first)
    }

    /// Snapshot `k`'s line as an index into `e`'s lines: the innermost frame of its call inside `e` (else the focus's
    /// tag when `e` is the focus). None: made outside `e`.
    pub fn line_in(&self, k: usize, e: &crate::code_source::Excerpt) -> Option<usize> {
        let s = self.snaps.get(k)?;
        let end = e.first_line.saturating_add(e.lines.len());
        let inside = |file: &str, l: usize| file == e.file && l >= e.first_line && l < end;
        if let Some((frames, _)) = s.stack.and_then(|i| self.stacks.get(i)) {
            return frames.iter().find(|(f, l)| inside(f, *l)).map(|(_, l)| l - e.first_line);
        }
        let f = self.focus.as_ref()?;
        (f.file == e.file && f.first == e.first_line).then(|| self.snap_line(k)).flatten().filter(|i| *i < e.lines.len())
    }
}

fn is_snap_name(name: &str) -> bool {
    name.len() == 12 && name.starts_with("snap_") && name.ends_with(".png") && name.get(5..8).is_some_and(|d| d.bytes().all(|b| b.is_ascii_digit()))
}

/// A trace folder's trace.json, validated: format, sizes, at most [`MAX_SNAPS`] snapshots whose files are
/// `snap_NNN.png` inside `dir` (at most 32 MB each), in call order, the finished picture last.
pub fn parse_trace(dir: &Path, key: &str, text: &str) -> std::result::Result<Trace, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("trace.json: {e}"))?;
    if v["format"].as_str() != Some(FORMAT) {
        return Err("trace.json: not an appa-code-trace-1 trace".into());
    }
    let calls = v["calls"].as_u64().ok_or("trace.json: no call count")?;
    let dim = |x: &Value| x.as_u64().filter(|n| *n >= 1 && *n <= u64::from(MAX_SIDE)).map(|n| n as u32);
    let size = (dim(&v["size"][0]).ok_or("trace.json: bad size")?, dim(&v["size"][1]).ok_or("trace.json: bad size")?);
    let focus = v["focus"].as_object().and_then(|f| {
        let first = usize::try_from(f.get("first")?.as_u64()?).ok()?;
        let last = usize::try_from(f.get("last")?.as_u64()?).ok()?;
        let file = f.get("file")?.as_str()?.chars().take(200).collect::<String>();
        (first >= 1 && last >= first && last - first < 100_000).then_some(Focus { file, first, last })
    });
    let file_of = |name: &str| -> Option<PathBuf> {
        if !is_snap_name(name) {
            return None;
        }
        let p = dir.join(name);
        let m = std::fs::metadata(&p).ok()?;
        (m.is_file() && m.len() > 0 && m.len() <= MAX_SNAP_BYTES).then_some(p)
    };
    let mut snaps: Vec<Snap> = Vec::new();
    for s in v["snaps"].as_array().into_iter().flatten().take(MAX_SNAPS) {
        let Some(path) = s["file"].as_str().and_then(file_of) else { continue };
        let Some(call) = s["call"].as_u64().filter(|c| *c < calls.max(1)) else { continue };
        if snaps.last().is_some_and(|l| l.call > call) {
            continue; // out of order: dropped
        }
        let line = s["line"].as_u64().and_then(|l| usize::try_from(l).ok()).unwrap_or(0);
        let op: String = s["op"].as_str().unwrap_or("").chars().filter(|c| c.is_ascii_alphanumeric()).take(32).collect();
        let top = s["top"].as_object().and_then(|t| {
            let file: String = t.get("file")?.as_str()?.chars().take(120).collect();
            let line = usize::try_from(t.get("line")?.as_u64()?).ok()?;
            Some((file, line))
        });
        let stack = s["stack"].as_u64().and_then(|i| usize::try_from(i).ok());
        snaps.push(Snap { path, call, line, op, top, stack });
    }
    // the finished picture last
    if let Some(path) = v["final"].as_str().and_then(file_of) {
        snaps.push(Snap { path, call: calls.saturating_sub(1), line: 0, op: String::new(), top: None, stack: None });
    }
    let mut stacks: Vec<Stack> = Vec::new();
    for st in v["stacks"].as_array().into_iter().flatten().take(MAX_STACKS) {
        let n = st["n"].as_u64().unwrap_or(0).min(calls);
        let frames: Vec<(String, usize)> = st["f"]
            .as_array()
            .into_iter()
            .flatten()
            .take(MAX_FRAMES)
            .filter_map(|f| {
                let file: String = f.get(0)?.as_str()?.chars().take(200).collect();
                let line = usize::try_from(f.get(1)?.as_u64()?).ok().filter(|l| *l >= 1 && *l <= 10_000_000)?;
                Some((file, line))
            })
            .collect();
        stacks.push((frames, n));
    }
    for s in &mut snaps {
        s.stack = s.stack.filter(|i| *i < stacks.len());
    }
    if snaps.is_empty() {
        return Err("trace.json: no snapshots".into());
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    key.hash(&mut h);
    Ok(Trace { id: h.finish() | 1, key: key.to_string(), calls, size, focus, snaps, stacks })
}

/// Read trace folder `dir` (its trace.json, at most 4 MB).
fn load_dir(dir: &Path, key: &str) -> std::result::Result<Trace, String> {
    let p = dir.join("trace.json");
    let m = std::fs::metadata(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    if m.len() > MAX_TRACE_JSON {
        return Err("trace.json is too large".into());
    }
    let text = std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    parse_trace(dir, key, &text)
}

// ---- the tracer --------------------------------------------------------------------------------------------------

/// Where a trace stands.
#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Ready(Arc<Trace>),
    /// Queued or running.
    Pending,
    Failed(String),
    /// Not asked for (and this tracer doesn't run traces).
    Absent,
}

/// The tracer's settings.
#[derive(Clone, Debug)]
pub struct Config {
    /// The cache folder (None: no cache, nothing is read or run).
    pub cache: Option<PathBuf>,
    /// Whether missing traces are run (the app); else only the cache is read.
    pub run: bool,
    pub max_bytes: u64,
    pub timeout: Duration,
    /// The capture tools folder (None: [`crate::graphic_code::tools_dir`]) and the Node to run them with (None:
    /// [`crate::graphic_code::node_exe`]).
    pub tools: Option<PathBuf>,
    pub node: Option<std::ffi::OsString>,
}

impl Default for Config {
    fn default() -> Self {
        Config { cache: None, run: false, max_bytes: MAX_CACHE_BYTES, timeout: HELPER_TIMEOUT, tools: None, node: None }
    }
}

#[derive(Default)]
struct Inner {
    loaded: HashMap<String, Arc<Trace>>,
    by_id: HashMap<u64, Arc<Trace>>,
    failed: HashMap<String, String>,
    running: HashSet<String>,
    queue: VecDeque<(String, Request)>,
}

/// The trace cache and its background runs (see the module docs).
pub struct Tracer {
    config: Mutex<Config>,
    inner: Arc<Mutex<Inner>>,
}

impl Tracer {
    pub fn new(config: Config) -> Tracer {
        Tracer { config: Mutex::new(config), inner: Arc::new(Mutex::new(Inner::default())) }
    }

    pub fn set_config(&self, config: Config) {
        *self.config.lock().unwrap_or_else(PoisonError::into_inner) = config;
    }

    pub fn config(&self) -> Config {
        self.config.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Where `key`'s trace stands, without asking for it.
    pub fn status(&self, key: &str) -> Status {
        let g = self.lock();
        if let Some(t) = g.loaded.get(key) {
            return Status::Ready(t.clone());
        }
        if let Some(e) = g.failed.get(key) {
            return Status::Failed(e.clone());
        }
        if g.running.contains(key) || g.queue.iter().any(|(k, _)| k == key) {
            return Status::Pending;
        }
        Status::Absent
    }

    /// The trace for `req` if it is ready (memory, else the disk cache); else asks for it (queued, run in the
    /// background when this tracer runs traces) and returns None. Never blocks on a run.
    pub fn ready(&self, req: &Request) -> Option<Arc<Trace>> {
        let key = req.key();
        match self.status(&key) {
            Status::Ready(t) => return Some(t),
            Status::Failed(_) | Status::Pending => return None,
            Status::Absent => {}
        }
        let cfg = self.config();
        let cache = cfg.cache.clone()?;
        let dir = cache.join(&key);
        if dir.join("trace.json").is_file() {
            match load_dir(&dir, &key) {
                Ok(t) => {
                    touch(&dir);
                    return Some(self.remember(t));
                }
                Err(e) => {
                    // a damaged entry: gone, and traced again
                    let _ = std::fs::remove_dir_all(&dir);
                    if !cfg.run {
                        self.lock().failed.insert(key, e);
                        return None;
                    }
                }
            }
        }
        if cfg.run {
            self.enqueue(key, req.clone());
        }
        None
    }

    /// Ask for `req` in the background (pre-warming) unless it is ready, running or failed.
    pub fn request(&self, req: &Request) {
        let _ = self.ready(req);
    }

    fn remember(&self, t: Trace) -> Arc<Trace> {
        let t = Arc::new(t);
        let mut g = self.lock();
        if g.loaded.len() >= MAX_LOADED {
            g.loaded.clear();
        }
        if g.by_id.len() >= MAX_LOADED {
            g.by_id.clear();
        }
        g.loaded.insert(t.key.clone(), t.clone());
        g.by_id.insert(t.id, t.clone());
        t
    }

    /// A loaded trace by its id.
    pub fn by_id(&self, id: u64) -> Option<Arc<Trace>> {
        self.lock().by_id.get(&id).cloned()
    }

    /// Forget the parsed traces (a show is over; their files stay cached on disk and load again on the next show).
    /// The id registry ([`snapshot_path`]: a few paths per trace, at most [`MAX_LOADED`]) stays, so a partial copy still
    /// being made resolves its snapshot; failures are kept, so a page that can't be traced isn't run again and again.
    /// The snapshots' decoded pixels live in the Program's transient graphics, which the show lets go of itself.
    pub fn release(&self) {
        let loaded = std::mem::take(&mut self.lock().loaded);
        drop(loaded);
    }

    /// Traces parsed in memory, running, queued.
    pub fn usage(&self) -> (usize, usize, usize) {
        let g = self.lock();
        (g.loaded.len(), g.running.len(), g.queue.len())
    }

    fn enqueue(&self, key: String, req: Request) {
        {
            let mut g = self.lock();
            if g.running.contains(&key) || g.queue.iter().any(|(k, _)| *k == key) {
                return;
            }
            if g.queue.len() >= MAX_QUEUE {
                g.queue.pop_front();
            }
            g.queue.push_back((key, req));
        }
        self.pump();
    }

    /// Start queued runs while fewer than [`MAX_RUNNING`] run.
    fn pump(&self) {
        let cfg = self.config();
        let Some(cache) = cfg.cache.clone().filter(|_| cfg.run) else { return };
        loop {
            let (key, req) = {
                let mut g = self.lock();
                if g.running.len() >= MAX_RUNNING {
                    return;
                }
                let Some((key, req)) = g.queue.pop_front() else { return };
                g.running.insert(key.clone());
                (key, req)
            };
            let inner = self.inner.clone();
            let (cfg2, cache2, key2) = (cfg.clone(), cache.clone(), key.clone());
            let spawned = std::thread::Builder::new().name("assembly-code-trace".into()).spawn(move || {
                let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&cfg2, &cache2, &key2, &req)))
                    .unwrap_or_else(|_| Err("the code tracer stopped unexpectedly".into()));
                let mut g = inner.lock().unwrap_or_else(PoisonError::into_inner);
                g.running.remove(&key2);
                match out {
                    Ok(t) => {
                        let t = Arc::new(t);
                        if g.loaded.len() >= MAX_LOADED {
                            g.loaded.clear();
                        }
                        if g.by_id.len() >= MAX_LOADED {
                            g.by_id.clear();
                        }
                        g.loaded.insert(key2.clone(), t.clone());
                        g.by_id.insert(t.id, t);
                    }
                    Err(e) => {
                        if g.failed.len() >= 1024 {
                            g.failed.clear();
                        }
                        g.failed.insert(key2.clone(), e);
                    }
                }
                drop(g);
                global_pump_hint(&inner);
            });
            if spawned.is_err() {
                let mut g = self.lock();
                g.running.remove(&key);
                g.failed.insert(key, "could not start a thread for the code tracer".into());
                return;
            }
        }
    }

    /// Wait until nothing runs or is queued (tests, tools), at most `limit`. True when idle.
    pub fn wait_idle(&self, limit: Duration) -> bool {
        let start = Instant::now();
        loop {
            self.pump();
            let (_, running, queued) = self.usage();
            if running == 0 && queued == 0 {
                return true;
            }
            if start.elapsed() > limit {
                return false;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
    }
}

/// After a run ends, the global tracer starts the next queued one (a test's own tracer pumps on its next call).
fn global_pump_hint(inner: &Arc<Mutex<Inner>>) {
    if let Some(g) = GLOBAL.get()
        && Arc::ptr_eq(&g.inner, inner)
    {
        g.pump();
    }
}

/// Mark a trace folder used now (the cache evicts the least recently used first).
fn touch(dir: &Path) {
    if let Ok(f) = std::fs::File::options().write(true).open(dir.join("trace.json")) {
        let _ = f.set_modified(SystemTime::now());
    }
}

/// One run of the helper: into a fresh folder next to the cache entry, validated, then moved into place; the cache is
/// then trimmed to its bound.
fn run(cfg: &Config, cache: &Path, key: &str, req: &Request) -> std::result::Result<Trace, String> {
    std::fs::create_dir_all(cache).map_err(|e| format!("{}: {e}", cache.display()))?;
    let tools = match &cfg.tools {
        Some(t) => t.clone(),
        None => crate::graphic_code::tools_dir()?,
    };
    let script = tools.join("trace.mjs");
    if !script.is_file() {
        return Err(format!("the code tracer is missing ({})", script.display()));
    }
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = cache.join(format!(".tmp-{key}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
    let out = run_helper(cfg, &script, &tmp, req).and_then(|()| load_dir(&tmp, key));
    let t = match out {
        Ok(t) => t,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(e);
        }
    };
    for f in ["helper.out", "helper.err"] {
        let _ = std::fs::remove_file(tmp.join(f));
    }
    // the browser's profile, if the helper couldn't remove it
    let _ = std::fs::remove_dir_all(tmp.join(".browser-profile"));
    let dir = cache.join(key);
    let _ = std::fs::remove_dir_all(&dir);
    if let Err(e) = std::fs::rename(&tmp, &dir) {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(format!("could not keep the trace: {e}"));
    }
    evict(cache, cfg.max_bytes, Some(key));
    // the snapshots now live in their final folder
    load_dir(&dir, key).map(|mut t2| {
        t2.id = t.id;
        t2
    })
}

/// The first `max` bytes of a file, lossy.
fn head(path: &Path, max: u64) -> String {
    let mut s = String::new();
    if let Ok(f) = std::fs::File::open(path) {
        let mut b = Vec::new();
        let _ = f.take(max).read_to_end(&mut b);
        s = String::from_utf8_lossy(&b).into_owned();
    }
    s
}

/// Run trace.mjs for `req` into `out`, stopped after the timeout (its stdin closed first, so it closes its browser;
/// then killed).
fn run_helper(cfg: &Config, script: &Path, out: &Path, req: &Request) -> std::result::Result<(), String> {
    let node = cfg.node.clone().unwrap_or_else(crate::graphic_code::node_exe);
    let (o, e) = (out.join("helper.out"), out.join("helper.err"));
    let files = std::fs::File::create(&o).and_then(|a| std::fs::File::create(&e).map(|b| (a, b)));
    let (fo, fe) = files.map_err(|x| format!("{}: {x}", out.display()))?;
    let mut child = std::process::Command::new(&node)
        .env("PATH", crate::graphic_code::node_path_for(&node))
        .arg(script)
        .arg(&req.page)
        .arg(out)
        .args(req.args(cfg.timeout))
        .stdin(std::process::Stdio::piped())
        .stdout(fo)
        .stderr(fe)
        .spawn()
        .map_err(|x| format!("could not run node ({}): {x}; install Node.js or set APPA_NODE", node.to_string_lossy()))?;
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) if started.elapsed() < cfg.timeout => std::thread::sleep(Duration::from_millis(40)),
            Ok(None) => {
                // closing its stdin asks it to stop (it closes the browser), then it is killed
                drop(child.stdin.take());
                let grace = Instant::now();
                while grace.elapsed() < Duration::from_secs(3) {
                    if let Ok(Some(_)) = child.try_wait() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(40));
                }
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            Err(x) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("the code tracer stopped: {x}"));
            }
        }
    };
    let Some(status) = status else { return Err(format!("the code trace took longer than {} s", cfg.timeout.as_secs())) };
    let said = head(&o, 64 << 10);
    let last: Value = said.lines().rev().find_map(|l| serde_json::from_str(l).ok()).unwrap_or(Value::Null);
    if status.success() && last["ok"] == true {
        return Ok(());
    }
    let why = last["error"].as_str().map(str::to_string).unwrap_or_else(|| {
        let err = head(&e, 8 << 10);
        let tail: String = err.trim().chars().rev().take(300).collect::<Vec<_>>().into_iter().rev().collect();
        if tail.is_empty() { format!("the code tracer failed ({status})") } else { tail }
    });
    Err(why.chars().take(400).collect())
}

/// Bytes in a trace folder (its files, not deeper).
fn dir_bytes(dir: &Path) -> u64 {
    std::fs::read_dir(dir).into_iter().flatten().flatten().take(256).filter_map(|e| e.metadata().ok()).filter(|m| m.is_file()).map(|m| m.len()).sum()
}

/// Trim the cache to `max` bytes, least recently used first (never `keep`); leftovers of runs that died (`.tmp-*`
/// older than an hour) go too. Returns the bytes left.
pub fn evict(cache: &Path, max: u64, keep: Option<&str>) -> u64 {
    let mut entries: Vec<(SystemTime, u64, PathBuf, bool)> = Vec::new();
    for e in std::fs::read_dir(cache).into_iter().flatten().flatten().take(8192) {
        let p = e.path();
        let name = e.file_name().to_string_lossy().into_owned();
        if !p.is_dir() {
            continue;
        }
        if name.starts_with(".tmp-") {
            let old = e.metadata().ok().and_then(|m| m.modified().ok()).and_then(|m| m.elapsed().ok()).is_some_and(|d| d > Duration::from_secs(3600));
            if old {
                let _ = std::fs::remove_dir_all(&p);
            }
            continue;
        }
        if !(name.len() == 32 && name.bytes().all(|b| b.is_ascii_hexdigit())) {
            continue; // not ours
        }
        let used = std::fs::metadata(p.join("trace.json")).and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
        entries.push((used, dir_bytes(&p), p, keep == Some(name.as_str())));
    }
    let mut total: u64 = entries.iter().map(|e| e.1).fold(0, u64::saturating_add);
    entries.sort_by_key(|e| e.0);
    for (_, bytes, p, kept) in entries {
        if total <= max {
            break;
        }
        if kept {
            continue;
        }
        if std::fs::remove_dir_all(&p).is_ok() {
            total = total.saturating_sub(bytes);
        }
    }
    total
}

// ---- the app's tracer --------------------------------------------------------------------------------------------

static GLOBAL: OnceLock<Tracer> = OnceLock::new();

/// The app's tracer (reads nothing and runs nothing until [`configure`]).
pub fn global() -> &'static Tracer {
    GLOBAL.get_or_init(|| Tracer::new(Config::default()))
}

/// Point the app's tracer at its cache folder and let it run traces (the desktop app, at startup).
pub fn configure(cache: PathBuf, run: bool) {
    let mut c = global().config();
    c.cache = Some(cache);
    c.run = run;
    global().set_config(c);
}

/// Snapshot `k` of loaded trace `id` (the partly built graphic the Program draws).
pub fn snapshot_path(id: u64, k: usize) -> Option<PathBuf> {
    global().by_id(id).and_then(|t| t.snaps.get(k).map(|s| s.path.clone()))
}

// ---- in step with the typing -------------------------------------------------------------------------------------

/// Where a live-code layer is at one moment: characters of its code typed, the snapshot showing (None: nothing of its
/// picture yet), the line highlighted as executing (an index into the typed lines) and whether snapshots are playing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LiveAt {
    pub typed: usize,
    pub snap: Option<usize>,
    pub exec: Option<usize>,
    pub playing: bool,
}

#[derive(Clone, Debug, PartialEq)]
enum Seg {
    /// Line `line` typing: characters `from..to` of the whole text.
    Type { from: usize, to: usize, w: f64 },
    /// Snapshots `from..=to` playing in order.
    Play { from: usize, to: usize, w: f64 },
}

/// A live-code layer's moments over its move (0 → 1): its lines typed one by one and, whenever the lines typed so far
/// made more of the picture, those snapshots played in call order. A snapshot needs the line it came from typed; one
/// made outside the typed lines needs whatever the next tagged one needs (or everything, at the end); since calls run
/// in order, the snapshots shown are always a prefix: a loop's snapshots wait until its whole body is in, then play
/// pass by pass. Typing takes ~55 % of the move, the drawing ~45 % (all of it when nothing is typed).
#[derive(Clone, Debug, PartialEq)]
pub struct Schedule {
    segs: Vec<Seg>,
    total: f64,
    snaps: Vec<Option<usize>>,
    chars: usize,
}

/// Share of a live-code move spent typing (the rest plays snapshots).
const TYPE_SHARE: f64 = 0.55;

impl Schedule {
    /// `snap_lines[k]`: the line index snapshot k came from (None: outside the typed lines); `line_chars[i]`: the
    /// characters of typed line i (with its line break). No lines = a snapshot flip.
    pub fn new(snap_lines: &[Option<usize>], line_chars: &[usize]) -> Schedule {
        let n_lines = line_chars.len();
        let n = snap_lines.len().min(MAX_SNAPS * 2);
        let snap_lines = snap_lines.get(..n).unwrap_or_default();
        // what each snapshot needs typed (n_lines = all of it), then as a running max (shown in order)
        let mut need = vec![n_lines; n];
        let mut next = n_lines;
        for k in (0..n).rev() {
            let own = snap_lines.get(k).copied().flatten().filter(|l| *l < n_lines);
            next = own.unwrap_or(next);
            if let Some(x) = need.get_mut(k) {
                *x = next;
            }
        }
        let mut run = 0usize;
        for x in need.iter_mut() {
            run = run.max(*x);
            *x = run;
        }
        let chars: usize = line_chars.iter().fold(0usize, |a, c| a.saturating_add(*c));
        let (tw, pw) = match (chars > 0, n > 0) {
            (true, true) => (TYPE_SHARE / chars as f64, (1.0 - TYPE_SHARE) / n as f64),
            (true, false) => (1.0 / chars as f64, 0.0),
            (false, _) => (0.0, 1.0 / n.max(1) as f64),
        };
        let mut segs = Vec::new();
        let mut shown = 0usize; // snapshots played so far
        let mut at = 0usize;
        let play_upto = |segs: &mut Vec<Seg>, shown: &mut usize, typed_lines: usize| {
            let upto = need.iter().take_while(|x| **x <= typed_lines).count();
            if upto > *shown {
                segs.push(Seg::Play { from: *shown, to: upto - 1, w: pw * (upto - *shown) as f64 });
                *shown = upto;
            }
        };
        for (i, c) in line_chars.iter().enumerate() {
            segs.push(Seg::Type { from: at, to: at.saturating_add(*c), w: tw * *c as f64 });
            at = at.saturating_add(*c);
            // line i is in: the snapshots needing lines 0..=i play
            play_upto(&mut segs, &mut shown, i);
        }
        play_upto(&mut segs, &mut shown, n_lines);
        let total = segs.iter().map(|s| match s {
            Seg::Type { w, .. } | Seg::Play { w, .. } => *w,
        });
        let total = total.sum::<f64>();
        Schedule { segs, total, snaps: snap_lines.to_vec(), chars }
    }

    /// The moment at `p` (0 → 1 over the move).
    pub fn at(&self, p: f64) -> LiveAt {
        let p = if p.is_finite() { p.clamp(0.0, 1.0) } else { 1.0 };
        let done = LiveAt { typed: self.chars, snap: self.snaps.len().checked_sub(1), exec: None, playing: false };
        if self.total <= 0.0 || p >= 1.0 {
            return done;
        }
        let target = p * self.total;
        let (mut acc, mut typed, mut shown) = (0.0, 0usize, None);
        for s in &self.segs {
            let w = match s {
                Seg::Type { w, .. } | Seg::Play { w, .. } => *w,
            };
            let end = acc + w;
            if target < end && w > 0.0 {
                let local = ((target - acc) / w).clamp(0.0, 1.0);
                return match s {
                    Seg::Type { from, to, .. } => {
                        let n = to.saturating_sub(*from) as f64;
                        LiveAt { typed: from.saturating_add((n * local).floor() as usize), snap: shown, exec: None, playing: false }
                    }
                    Seg::Play { from, to, .. } => {
                        let count = to.saturating_sub(*from).saturating_add(1);
                        let k = from.saturating_add(((count as f64 * local).floor() as usize).min(count - 1));
                        LiveAt { typed, snap: Some(k), exec: self.snaps.get(k).copied().flatten(), playing: true }
                    }
                };
            }
            acc = end;
            match s {
                Seg::Type { to, .. } => typed = *to,
                Seg::Play { to, .. } => shown = Some(*to),
            }
        }
        done
    }

    /// Snapshots it plays.
    pub fn snaps(&self) -> usize {
        self.snaps.len()
    }
}

#[cfg(test)]
#[path = "code_trace_tests.rs"]
mod tests;
