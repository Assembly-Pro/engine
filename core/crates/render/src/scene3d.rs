//! 3D scene clips (`ItemKind::Scene3d`) in the Program preview and in export.
//!
//! [`frame`] asks the scene helper (`assembly-scene`, a separate process running Three.js) for
//! scene frame N at the scene's own size, with that frame's control values and the scene's
//! overrides applied. The compositor then treats it like a decoded footage frame (straight-alpha
//! sRGB), so tracks above / below, opacity, Motion and effects work as for any clip.
//!
//! Lifecycle: one helper per scene item, started lazily on the first frame and reused. A helper
//! that crashes fast (e.g. killed) is restarted and the frame retried once; a hung one is not
//! retried, so one request waits for at most one client timeout. After a helper failure the clip
//! shows that error without restarting the helper for [`BACKOFF`] (doubling), and after
//! [`MAX_CRASHES`] failures (good frames clear them only [`CLEAR_AFTER`] past the backoff) it stops trying ("3D helper keeps crashing") until Reload
//! ([`reset`]) or a scene change. Helpers stop when their item leaves the project ([`retain`]),
//! the project is replaced ([`stop_all`]) or they sit unused for [`HELPER_IDLE`]; otherwise they
//! exit with the app (they stop on stdin EOF).
//!
//! Failure: a frame that cannot be drawn becomes a placeholder reading
//! "3D clip failed at 0:12" plus the script's message, and [`export_warnings`] lists such clips
//! (and clips whose script or helper is missing) before an export. A scene from the removed
//! editable 3D editor is not a failure: it shows a calm grey card ([`REMOVED_3D_CARD`]).

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, Once};
use std::time::{Duration, Instant};

use assembly_frame::VideoFrame;
use assembly_geom::Vec2;
use assembly_project::scene3d::SCENE3D_MAX_SIDE;
use assembly_project::{ItemId, ItemKind, Project, Scene3d, SceneSource};
use assembly_scene::{Frame, HelperConfig, Overrides, Pass, SceneError, SceneHelper, SceneLoad, vendor_dir};
use assembly_time::{FrameRate, Tick};
use serde_json::Value as Json;

use crate::graphics::premul_linear;
use crate::image::Image;

/// Frame cache budget (straight RGBA8 bytes). ponytail: cleared wholesale when full; an LRU only
/// matters once several 4K scenes play at once.
const CACHE_BYTES: usize = 256 << 20;
/// In-helper watchdogs (the client's own timeouts, 10 s / 60 s, sit above these).
const FRAME_LIMIT_MS: u64 = 5_000;
const SETUP_LIMIT_MS: u64 = 30_000;
/// Helper failures in a row after which a clip stops restarting its helper.
const MAX_CRASHES: u32 = 3;
/// Wait before restarting a helper that failed; doubles with each failure in a row.
const BACKOFF: Duration = Duration::from_secs(1);
/// A failure quicker than this was a crash, not a hang, and is retried within the request.
const FAST_FAIL: Duration = Duration::from_secs(2);
/// A success clears a clip's helper failures only this long after its backoff ended, so a script
/// that kills the helper now and then (every other frame) still trips the breaker.
const CLEAR_AFTER: Duration = Duration::from_secs(60);
/// Long side of a failure card at most (a card at the largest scene size took ~1.25 GiB).
const PLACEHOLDER_MAX_SIDE: u32 = 1920;
/// Helpers unused this long are stopped (the next frame starts one again).
pub const HELPER_IDLE: Duration = Duration::from_secs(300);

#[derive(Default)]
struct Slot {
    helper: Option<SceneHelper>,
    /// [`load_key`] of the scene the helper has loaded.
    loaded: Option<u64>,
    overrides: Overrides,
    /// [`track_key`] of the controls track the helper has.
    track: Option<u64>,
    last_used: Option<Instant>,
}

/// Helper failures of one item: ([`load_key`] they happened with, failures in a row, no restart
/// before, last error).
type Breaker = (u64, u32, Instant, String);

#[derive(Default)]
struct State {
    slots: HashMap<ItemId, Arc<Mutex<Slot>>>,
    /// (item, [`scene_key`] with size and sub-frame, scene frame) -> frame.
    cache: HashMap<(ItemId, u64, u32), Arc<VideoFrame>>,
    /// Same keys -> camera depth ([`layer_depth`]).
    depths: HashMap<(ItemId, u64, u32), Arc<Vec<f32>>>,
    /// Bytes held by `cache` and `depths`.
    cache_bytes: usize,
    /// Last failure per item: ([`scene_key`] it happened with, "failed at 0:12: message").
    failures: HashMap<ItemId, (u64, String)>,
    breakers: HashMap<ItemId, Breaker>,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(Mutex::default);
/// Frames that came back as a helper-failure placeholder (transient: the next try may work).
static TRANSIENT: AtomicU64 = AtomicU64::new(0);
/// Successful frames of items whose previous frame had failed.
static RECOVERED: AtomicU64 = AtomicU64::new(0);

/// Count of helper-failure placeholders handed out so far. A frame cache outside this module
/// (the UI frame server) compares it before / after a render to know its result holds one.
pub fn transient_failures() -> u64 {
    TRANSIENT.load(Ordering::Relaxed)
}

/// Count of recoveries (a scene item rendering again after a failure): when it moves, frames
/// cached with a transient placeholder are stale.
pub fn recoveries() -> u64 {
    RECOVERED.load(Ordering::Relaxed)
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The picture of scene item `item` at media time `t`, at the scene's size: the helper's frame,
/// or the failure placeholder.
pub fn frame(item: ItemId, scene: &Scene3d, t: Tick) -> Arc<VideoFrame> {
    frame_sized(item, scene, t, (scene.width, scene.height), |when, _| format!("3D clip failed at {when}"))
}

/// [`frame`] at `size` (the helper renders any size without reloading the scene); a failure card
/// is titled `title(clip time, scene frame)`.
fn frame_sized(item: ItemId, scene: &Scene3d, t: Tick, size: (u32, u32), title: impl Fn(&str, u32) -> String) -> Arc<VideoFrame> {
    frame_at(item, scene, t, false, size, title)
}

/// Scene frame `n` and the fraction of a frame past it that time `t` is: `exact` keeps the
/// fraction (a motion-blur sub-sample, in 1/1024 steps), otherwise `t` draws the frame it falls in.
fn position(scene: &Scene3d, t: Tick, exact: bool) -> (u32, f64) {
    let rate = scene.rate.sane();
    let last = i64::from(scene.duration_frames.saturating_sub(1));
    let f = rate.frame_at(t);
    let n = f.clamp(0, last) as u32;
    if !exact || f != i64::from(n) {
        return (n, 0.0);
    }
    let (start, next) = (rate.tick_of(f), rate.tick_of(f.saturating_add(1)));
    let len = next.0.saturating_sub(start.0);
    if len <= 0 {
        return (n, 0.0);
    }
    let q = ((t.0.saturating_sub(start.0)) as f64 / len as f64 * 1024.0).round() / 1024.0;
    if q >= 1.0 {
        return ((f + 1).min(last) as u32, 0.0);
    }
    (n, q.max(0.0))
}

/// [`frame_sized`], `exact` as [`position`] takes it.
fn frame_at(item: ItemId, scene: &Scene3d, t: Tick, exact: bool, size: (u32, u32), title: impl Fn(&str, u32) -> String) -> Arc<VideoFrame> {
    let rate = scene.rate.sane();
    // A scene from the removed editable 3D editor is kept but not drawn: one calm card for the
    // whole clip, not the failure card (product decision, 2026-11-28).
    let removed = matches!(scene.source, SceneSource::Structured(_));
    let (n, sub) = if removed { (0, 0.0) } else { position(scene, t, exact) };
    let key = scene_key(scene);
    // Whole frames keep the key they always had (`sub` only joins it between frames).
    let ck = if sub == 0.0 { hash((key, size)) } else { hash((key, size, sub.to_bits())) };
    if let Some(f) = lock(&STATE).cache.get(&(item, ck, n)) {
        return f.clone();
    }
    let drawn = if removed { Err(None) } else { render(item, scene, n, Pass { sub, depth: false }, size).map_err(Some) };
    let (f, keep) = match drawn {
        Err(None) => (Arc::new(removed_card(size.0, size.1)), true),
        Ok(f) => {
            if lock(&STATE).failures.remove(&item).is_some() {
                RECOVERED.fetch_add(1, Ordering::Relaxed);
            }
            assembly_scene::status::report(item.0, Ok(()));
            (Arc::new(VideoFrame::rgba8(f.width, f.height, f.rgba)), true)
        }
        Err(Some(e)) => {
            assembly_scene::status::report(item.0, Err(&e.to_string()));
            let msg = detail(&e.to_string());
            let when = clip_time(n, rate);
            lock(&STATE).failures.insert(item, (key, format!("failed at {when}: {msg}")));
            if matches!(e, SceneError::Helper(_)) {
                TRANSIENT.fetch_add(1, Ordering::Relaxed);
            }
            // A script error repeats for this frame; a helper failure may not (it is retried).
            (Arc::new(placeholder(size.0, size.1, &title(&when, n), &msg, hint(&e))), matches!(e, SceneError::Script(_)))
        }
    };
    if keep {
        let mut st = lock(&STATE);
        let bytes = f.width as usize * f.height as usize * 4;
        if st.cache_bytes + bytes > CACHE_BYTES {
            st.cache.clear();
            st.depths.clear();
            st.cache_bytes = 0;
        }
        st.cache_bytes += bytes;
        st.cache.insert((item, ck, n), f.clone());
    }
    f
}

/// Item keys of 3D Scene layers (motion graphics) carry this bit; project item ids never do.
const LAYER_KEY: u64 = 1 << 63;

/// The helper / cache key of 3D Scene layer `layer` in comp `comp` of a motion graphic.
/// ponytail: graphics allocate comp and layer ids from 1 each, so two graphics can share a key;
/// they then share a helper (reloading when their scenes differ, frames stay correct). Salt it
/// with the graphic's item id if several 3D graphics on screen at once matters.
pub fn layer_key(comp: u64, layer: u64) -> ItemId {
    ItemId(hash((comp, layer)) | LAYER_KEY)
}

/// `size` fitted into the helper's limit (1..=[`SCENE3D_MAX_SIDE`]), keeping its aspect.
pub fn fit_size(size: (u32, u32)) -> (u32, u32) {
    let (w, h) = (size.0.max(1), size.1.max(1));
    let k = (f64::from(SCENE3D_MAX_SIDE) / f64::from(w.max(h))).min(1.0);
    (((f64::from(w) * k).round() as u32).clamp(1, SCENE3D_MAX_SIDE), ((f64::from(h) * k).round() as u32).clamp(1, SCENE3D_MAX_SIDE))
}

/// A 3D Scene layer's picture at layer time `t`, rendered at `size` (draft or full; fitted into
/// the helper's limit) from the layer's scene (loaded at the scene's own size, which the bridge
/// sets to the comp's). Same cache, helper lifecycle and breaker as clips, keyed by
/// [`layer_key`]; a failure is a "3D layer failed at frame N" card (possibly smaller than `size`:
/// the compositor scales it up). Straight-alpha sRGB, transparent where the scene draws nothing.
pub fn layer_frame(key: ItemId, scene: &Scene3d, t: Tick, size: (u32, u32)) -> Arc<VideoFrame> {
    frame_sized(ItemId(key.0 | LAYER_KEY), scene, t, fit_size(size), |_, n| format!("3D layer failed at frame {n}"))
}

/// [`layer_frame`] at layer time `t` exactly when `exact` (a motion-blur sub-sample between two
/// scene frames: the script draws `frame` = n + fraction), else the frame `t` falls in.
pub fn layer_frame_at(key: ItemId, scene: &Scene3d, t: Tick, exact: bool, size: (u32, u32)) -> Arc<VideoFrame> {
    frame_at(ItemId(key.0 | LAYER_KEY), scene, t, exact, fit_size(size), |_, n| format!("3D layer failed at frame {n}"))
}

/// The camera depth of a 3D Scene layer's picture ([`layer_frame_at`] with the same arguments):
/// per pixel, rows top to bottom, the distance in front of the drawing camera along its view axis
/// in scene units, 0 where the scene drew nothing. An error when the helper could not draw it (the
/// caller shows the picture as is). Cached with the pictures.
pub fn layer_depth(key: ItemId, scene: &Scene3d, t: Tick, exact: bool, size: (u32, u32)) -> Result<Arc<Vec<f32>>, SceneError> {
    let item = ItemId(key.0 | LAYER_KEY);
    let size = fit_size(size);
    let (n, sub) = position(scene, t, exact);
    let ck = hash((scene_key(scene), size, sub.to_bits(), "depth"));
    if let Some(d) = lock(&STATE).depths.get(&(item, ck, n)) {
        return Ok(d.clone());
    }
    let f = render(item, scene, n, Pass { sub, depth: true }, size)?;
    let d = Arc::new(f.depth());
    let mut st = lock(&STATE);
    let bytes = d.len() * 4;
    if st.cache_bytes + bytes > CACHE_BYTES {
        st.cache.clear();
        st.depths.clear();
        st.cache_bytes = 0;
    }
    st.cache_bytes += bytes;
    st.depths.insert((item, ck, n), d.clone());
    Ok(d)
}

/// Process id of the helper serving `item`, if one is running (diagnostics and tests).
/// A code layer's picture (`compose3d::code_layer`): [`layer_frame`] with its failure card titled
/// "Code layer failed at 0:12" (layer time).
pub fn code_layer_frame(key: ItemId, scene: &Scene3d, t: Tick, size: (u32, u32)) -> Arc<VideoFrame> {
    frame_sized(ItemId(key.0 | LAYER_KEY), scene, t, fit_size(size), |when, _| format!("Code layer failed at {when}"))
}

pub fn helper_pid(item: ItemId) -> Option<u32> {
    let slot = lock(&STATE).slots.get(&item)?.clone();
    lock(&slot).helper.as_ref()?.pid()
}

/// Problems with the 3D clips an export of `seq` would render (nested sequences included):
/// invalid scenes, missing scripts, no helper, and clips whose last rendered frame failed.
/// ponytail: does not start helpers to test-render scenes no preview has drawn yet; export
/// still shows the placeholder for those frames.
pub fn export_warnings(project: &Project, seq: ItemId) -> Vec<String> {
    let mut seen = vec![seq];
    let mut out = Vec::new();
    collect_warnings(project, seq, &mut seen, &mut out);
    out
}

fn collect_warnings(project: &Project, seq: ItemId, seen: &mut Vec<ItemId>, out: &mut Vec<String>) {
    let Some(s) = project.sequence(seq) else { return };
    for clip in s.video_tracks.iter().filter(|t| t.enabled).flat_map(|t| &t.items).filter(|c| c.enabled) {
        if seen.contains(&clip.item) {
            continue;
        }
        seen.push(clip.item);
        let Some(pi) = project.item(clip.item) else { continue };
        match &pi.kind {
            ItemKind::Sequence(_) => collect_warnings(project, clip.item, seen, out),
            ItemKind::Scene3d(sc) => {
                if let Some(p) = problem(clip.item, sc) {
                    out.push(format!("3D clip '{}' {p}", pi.name));
                }
            }
            _ => {}
        }
    }
}

fn problem(item: ItemId, sc: &Scene3d) -> Option<String> {
    if let Err(e) = sc.check() {
        return Some(format!("is invalid: {e}"));
    }
    if let SceneSource::File { path } = &sc.source
        && !Path::new(path).is_file()
    {
        return Some(format!("is missing its script {path}"));
    }
    if let Err(e) = assembly_scene::helper_exe() {
        return Some(format!("cannot render: {e}"));
    }
    let key = scene_key(sc);
    lock(&STATE).failures.get(&item).filter(|(k, _)| *k == key).map(|(_, m)| m.clone())
}

/// Re-arm `item` after helper failures (Reload): its next frame starts a helper right away.
pub fn reset(item: ItemId) {
    lock(&STATE).breakers.remove(&item);
}

/// Stop the helpers (and drop the cached frames) of items that are not 3D scenes in `project`.
/// Helpers of 3D Scene layers ([`layer_key`]) are not project items: only idleness stops them.
pub fn retain(project: &Project) {
    drop_slots(|i| i.0 & LAYER_KEY != 0 || matches!(project.item(i).map(|p| &p.kind), Some(ItemKind::Scene3d(_))));
}

/// Stop every helper (the project was closed or replaced).
pub fn stop_all() {
    drop_slots(|_| false);
}

fn drop_slots(keep: impl Fn(ItemId) -> bool) {
    let gone: Vec<_> = {
        let mut st = lock(&STATE);
        let (kept, gone): (HashMap<_, _>, HashMap<_, _>) = std::mem::take(&mut st.slots).into_iter().partition(|(i, _)| keep(*i));
        st.slots = kept;
        st.breakers.retain(|i, _| keep(*i));
        st.failures.retain(|i, _| keep(*i));
        st.cache.retain(|(i, _, _), _| keep(*i));
        st.depths.retain(|(i, _, _), _| keep(*i));
        st.cache_bytes =
            st.cache.values().map(|f| f.width as usize * f.height as usize * 4).sum::<usize>() + st.depths.values().map(|d| d.len() * 4).sum::<usize>();
        gone.into_values().collect()
    };
    // Outside the state lock: a helper stops when its slot's last holder lets go (a preview
    // worker still rendering keeps it until that frame is done).
    drop(gone);
}

/// Stop helpers unused for `max` (skips busy ones).
pub fn stop_idle(max: Duration) {
    let slots: Vec<_> = lock(&STATE).slots.values().cloned().collect();
    for slot in slots {
        if let Ok(mut s) = slot.try_lock()
            && s.last_used.is_some_and(|t| t.elapsed() > max)
        {
            s.helper = None;
            s.loaded = None;
        }
    }
}

fn start_reaper() {
    static REAPER: Once = Once::new();
    REAPER.call_once(|| {
        // ponytail: no thread, no idle stop; helpers still exit with the app.
        let _ = std::thread::Builder::new().name("appa-scene-reaper".into()).spawn(|| {
            loop {
                std::thread::sleep(Duration::from_secs(60));
                stop_idle(HELPER_IDLE);
            }
        });
    });
}

fn render(item: ItemId, scene: &Scene3d, n: u32, pass: Pass, size: (u32, u32)) -> Result<Frame, SceneError> {
    scene.check().map_err(SceneError::Invalid)?;
    let key = load_key(scene);
    let slot = {
        let mut st = lock(&STATE);
        breaker(&mut st, item, key)?;
        st.slots.entry(item).or_default().clone()
    };
    start_reaper();
    let mut slot = lock(&slot);
    // Again: another preview worker may have failed while this one waited for the helper.
    let crashes = breaker(&mut lock(&STATE), item, key)?;
    slot.last_used = Some(Instant::now());
    let controls = scene.controls_json_at(n, false);
    let started = Instant::now();
    let mut r = render_once(&mut slot, scene, n, pass, size, &controls);
    if matches!(r, Err(SceneError::Helper(_))) && crashes == 0 && started.elapsed() < FAST_FAIL {
        // The client stopped the crashed helper; the retry starts a new one and reloads.
        r = render_once(&mut slot, scene, n, pass, size, &controls);
    }
    let mut st = lock(&STATE);
    match &r {
        Err(SceneError::Helper(e)) => {
            let crashes = crashes.saturating_add(1);
            let wait = BACKOFF.saturating_mul(1 << crashes.min(MAX_CRASHES).saturating_sub(1));
            st.breakers.insert(item, (key, crashes, Instant::now() + wait, e.clone()));
        }
        _ => {
            if st.breakers.get(&item).is_some_and(|b| b.2.checked_add(CLEAR_AFTER).is_none_or(|t| Instant::now() > t)) {
                st.breakers.remove(&item);
            }
        }
    }
    r
}

/// `item`'s helper failures in a row, or the error to show instead of starting a helper (in
/// backoff, or tripped). A changed scene gets a fresh start.
fn breaker(st: &mut State, item: ItemId, key: u64) -> Result<u32, SceneError> {
    if st.breakers.get(&item).is_some_and(|b| b.0 != key) {
        st.breakers.remove(&item);
    }
    match st.breakers.get(&item) {
        Some((_, c, _, e)) if *c >= MAX_CRASHES => Err(SceneError::Helper(format!("3D helper keeps crashing: {e}"))),
        Some((_, _, until, e)) if Instant::now() < *until => Err(SceneError::Helper(e.clone())),
        Some(b) => Ok(b.1),
        None => Ok(0),
    }
}

fn render_once(slot: &mut Slot, scene: &Scene3d, n: u32, pass: Pass, size: (u32, u32), controls: &str) -> Result<Frame, SceneError> {
    let key = load_key(scene);
    if slot.helper.is_none() {
        slot.loaded = None;
        slot.helper = Some(SceneHelper::start(HelperConfig::locate()?)?);
    }
    let Some(h) = slot.helper.as_mut() else { return Err(SceneError::Helper("3D scene helper did not start".into())) };
    if slot.loaded != Some(key) {
        let exe = HelperConfig::locate()?.exe;
        slot.loaded = None;
        h.load(SceneLoad {
            script: script_path(scene)?,
            assets_dir: PathBuf::from(&scene.assets_dir),
            vendor_dir: vendor_dir(&exe),
            controls_json: scene.controls_json_at(n, true),
            fps: fps(scene.rate),
            duration_frames: scene.duration_frames,
            seed: scene.seed,
            width: scene.width,
            height: scene.height,
            frame_limit_ms: FRAME_LIMIT_MS,
            setup_limit_ms: SETUP_LIMIT_MS,
            overrides: Some(scene.overrides.clone()),
            // Video-on-card sources are not in the model yet (docs/scene3d.md).
            videos: Vec::new(),
            page: None,
        })?;
        // the engine writes it into the project while the scene's schema is unknown
        if let Some(schema) = h.controls_schema() {
            assembly_scene::status::report_schema(scene.schema_key(), schema);
        }
        slot.loaded = Some(key);
        slot.overrides = scene.overrides.clone();
        slot.track = None;
    } else if slot.overrides != scene.overrides {
        h.set_overrides(scene.overrides.clone())?;
        slot.overrides = scene.overrides.clone();
    }
    let track = track_key(scene);
    if slot.track != Some(track) {
        h.set_controls_track(controls_track(scene))?;
        slot.track = Some(track);
    }
    if pass == Pass::default() {
        return h.frame_with_controls(n, size.0, size.1, controls);
    }
    h.frame_pass(n, pass, size.0, size.1, controls)
}

/// Every frame's control values when any control is keyframed (a script that keeps state from
/// frame to frame replays earlier frames with them), else none.
fn controls_track(s: &Scene3d) -> Vec<String> {
    if s.controls.values().all(|c| c.keys.is_empty()) {
        return Vec::new();
    }
    (0..s.duration_frames).map(|k| s.controls_json_at(k, false)).collect()
}

fn track_key(s: &Scene3d) -> u64 {
    hash(serde_json::to_string(&(&s.controls, &s.controls_schema, s.duration_frames)).unwrap_or_default())
}

/// The helper takes whole frames per second (Step 1 limitation): 29.97 runs as 30.
fn fps(rate: FrameRate) -> u32 {
    rate.sane().as_f64().round().clamp(1.0, 1000.0) as u32
}

fn hash(v: impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    v.hash(&mut h);
    h.finish()
}

/// Everything a reload depends on, including the script file's modification time (an edited
/// script file reloads on the next frame) and file controls (the helper reads those only at load).
fn load_key(s: &Scene3d) -> u64 {
    let mtime = match &s.source {
        SceneSource::File { path } => std::fs::metadata(path).and_then(|m| m.modified()).ok(),
        SceneSource::Embedded { .. } | SceneSource::Structured(_) => None,
    };
    let fields = serde_json::to_string(&(&s.source, &s.assets_dir, s.width, s.height, s.rate, s.duration_frames, s.seed)).unwrap_or_default();
    let files: Vec<Option<Json>> = match s.controls_schema.as_object() {
        Some(schema) => schema.iter().filter(|(_, spec)| spec.get("type").and_then(Json::as_str) == Some("file")).map(|(k, _)| s.control_at(k, 0)).collect(),
        None => Vec::new(),
    };
    hash((fields, mtime, serde_json::to_string(&files).unwrap_or_default()))
}

/// Everything a frame depends on.
fn scene_key(s: &Scene3d) -> u64 {
    hash((load_key(s), serde_json::to_string(&(&s.controls, &s.controls_schema, &s.overrides)).unwrap_or_default()))
}

/// An embedded script is written alone into a temp folder named by its hash (the helper loads files).
fn script_path(s: &Scene3d) -> Result<PathBuf, SceneError> {
    match &s.source {
        SceneSource::File { path } => Ok(PathBuf::from(path)),
        SceneSource::Embedded { code } => assembly_scene::embedded_script(code).map_err(SceneError::Helper),
        // Never reached: `check` refuses scenes from the removed 3D editor.
        SceneSource::Structured(_) => Err(SceneError::Invalid(assembly_project::REMOVED_EDITABLE_3D.into())),
    }
}

/// Scene frame `n` as clip time, "m:ss".
fn clip_time(n: u32, rate: FrameRate) -> String {
    let s = (f64::from(n) / rate.as_f64().max(1e-9)).floor() as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

/// The script's message without the client's "failed at frame N: " prefix (the placeholder
/// says when).
fn detail(msg: &str) -> String {
    let m = match msg.split_once(": ") {
        Some((head, rest)) if head.starts_with("failed at frame") => rest,
        _ => msg,
    };
    let mut m: String = m.chars().take(160).collect();
    if m.len() < msg.len() && msg.chars().count() > 160 {
        m.push('…');
    }
    m
}

/// The failure card's plain-language line: what went wrong and what to do (the user changes code
/// by asking Chat, which reads the exact error from the layer).
fn hint(e: &SceneError) -> &'static str {
    match e {
        SceneError::Helper(_) => "The code engine stopped. It restarts on its own; if this stays, ask Chat to check the code.",
        SceneError::Invalid(_) => "These settings can't be drawn. Ask Chat to fix the layer.",
        SceneError::Script(m) if m.contains("time limit") => "The code took too long to draw this frame. Ask Chat to make it faster.",
        // The helper prefixes load errors ("failed during setup: script rejected: a.js:3:17: XMLHttpRequest: ... is not available");
        // only the lint's lines (script-engine contract.rs RULES/IMPORTS, not a missing render() or bad control
        // defaults) use these words.
        // The sandbox's own refusal while loading (script-engine lib.rs: an import outside the allowed folders).
        SceneError::Script(m)
            if m.contains("blocked by sandbox")
                || m.contains("script rejected") && ["not available", "not allowed", "no storage", "are blocked"].iter().any(|w| m.contains(w)) =>
        {
            "The code uses something that isn't allowed here. Ask Chat to fix it."
        }
        SceneError::Script(m) if m.starts_with("failed during setup") => "The code could not start. Ask Chat to fix it.",
        SceneError::Script(_) => "The code has a bug at this moment. Ask Chat to fix it.",
    }
}

/// `title` ("3D clip failed at 0:12"), the message and the plain `hint`, on a dark red field, at the scene's aspect and at
/// most [`PLACEHOLDER_MAX_SIDE`] on its long side (an invalid scene's size is hostile input; the
/// compositor scales a smaller frame up like a proxy).
fn placeholder(w: u32, h: u32, title: &str, msg: &str, hint: &str) -> VideoFrame {
    let (w, h, mut img) = card(w, h, [0.22, 0.05, 0.07, 1.0]);
    let (wf, hf) = (w as f32, h as f32);
    let cx = f64::from(wf / 2.0);
    crate::offline::text(&mut img, title, "Bold", Vec2::new(cx, f64::from(hf * 0.47)), hf * 0.06, [1.0, 1.0, 1.0, 1.0], wf * 0.9);
    crate::offline::text(&mut img, msg, "Regular", Vec2::new(cx, f64::from(hf * 0.56)), hf * 0.032, [1.0, 0.8, 0.8, 1.0], wf * 0.9);
    crate::offline::text(&mut img, hint, "Regular", Vec2::new(cx, f64::from(hf * 0.66)), hf * 0.036, [1.0, 1.0, 1.0, 1.0], wf * 0.9);
    VideoFrame::rgba8(w, h, img.to_rgba8())
}

/// What a scene from the removed editable 3D editor shows: one neutral line on a dark grey field.
pub const REMOVED_3D_CARD: &str = "3D scene from an older version (kept, not shown)";

/// The card for a kept, not drawn, editable-3D scene (sized like [`placeholder`]).
fn removed_card(w: u32, h: u32) -> VideoFrame {
    let (w, h, mut img) = card(w, h, [0.11, 0.11, 0.12, 1.0]);
    let (wf, hf) = (w as f32, h as f32);
    crate::offline::text(
        &mut img,
        REMOVED_3D_CARD,
        "Regular",
        Vec2::new(f64::from(wf / 2.0), f64::from(hf * 0.5)),
        hf * 0.045,
        [0.78, 0.78, 0.8, 1.0],
        wf * 0.9,
    );
    VideoFrame::rgba8(w, h, img.to_rgba8())
}

/// A `field`-filled card at the scene's aspect, at most [`PLACEHOLDER_MAX_SIDE`] on its long side.
fn card(w: u32, h: u32, field: [f32; 4]) -> (u32, u32, Image) {
    let (w, h) = (w.clamp(1, SCENE3D_MAX_SIDE), h.clamp(1, SCENE3D_MAX_SIDE));
    let fit = f64::from(PLACEHOLDER_MAX_SIDE) / f64::from(w.max(h));
    let (w, h) = if fit < 1.0 { (((f64::from(w) * fit).round() as u32).max(1), ((f64::from(h) * fit).round() as u32).max(1)) } else { (w, h) };
    (w, h, Image::filled(w as usize, h as usize, premul_linear(field)))
}

/// Run `f` on `item`'s helper with `scene` loaded (a frame is drawn first when the helper had to
/// start or reload), e.g. the outline query "Use composition camera" needs. Shares the slot,
/// breaker and idle stop of [`frame`]; a helper the frames loaded with this scene is reused as is.
pub fn with_helper<R>(item: ItemId, scene: &Scene3d, n: u32, f: impl FnOnce(&mut SceneHelper) -> Result<R, SceneError>) -> Result<R, SceneError> {
    scene.check().map_err(SceneError::Invalid)?;
    let key = load_key(scene);
    let slot = lock(&STATE).slots.entry(item).or_default().clone();
    start_reaper();
    let mut slot = lock(&slot);
    slot.last_used = Some(Instant::now());
    if slot.helper.is_none() || slot.loaded != Some(key) {
        breaker(&mut lock(&STATE), item, key)?;
        render_once(&mut slot, scene, n, Pass::default(), fit_size((scene.width, scene.height)), &scene.controls_json_at(n, false))?;
    } else if slot.overrides != scene.overrides {
        // The helper's outline and pick run the scene's render(n) themselves: no frame needed.
        let h = slot.helper.as_mut().ok_or_else(|| SceneError::Helper("3D scene helper did not start".into()))?;
        h.set_overrides(scene.overrides.clone())?;
        slot.overrides = scene.overrides.clone();
    }
    let h = slot.helper.as_mut().ok_or_else(|| SceneError::Helper("3D scene helper did not start".into()))?;
    f(h)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scene from the removed 3D editor shows the calm grey card at every frame, never the red
    /// failure card; it starts no helper and reports no failure.
    #[test]
    fn removed_editable_3d_scenes_show_a_calm_card() {
        let v = serde_json::json!({"version": 2, "source": {"structured": {"version": 1, "scene": {}, "tracks": []}},
            "assets_dir": "", "width": 640, "height": 360, "rate": FrameRate::FPS_30, "duration_frames": 90, "seed": 0});
        let scene: Scene3d = serde_json::from_value(v).unwrap();
        let item = ItemId(0x5eed_3d01);
        for t in [Tick(0), FrameRate::FPS_30.tick_of(45)] {
            let f = frame(item, &scene, t);
            let assembly_frame::PixelData::Rgba8(px) = &f.data else { panic!("rgba8") };
            assert!(px.chunks_exact(4).all(|p| p[3] == 255), "opaque");
            assert!(px.chunks_exact(4).all(|p| p[0].abs_diff(p[1]) < 12 && p[0].abs_diff(p[2]) < 12), "neutral grey, no red field");
            assert!(px.chunks_exact(4).filter(|p| p[0] > 150).count() > 100, "the line is drawn");
        }
        assert!(helper_pid(item).is_none(), "no helper for a removed scene");
        assert!(!lock(&STATE).failures.contains_key(&item), "not a failure");
    }

    #[test]
    fn failure_text_is_short_and_timed() {
        assert_eq!(clip_time(360, FrameRate::FPS_30), "0:12");
        assert_eq!(clip_time(30 * 75, FrameRate::FPS_30), "1:15");
        assert_eq!(detail("failed at frame 3: TypeError: x"), "TypeError: x");
        assert_eq!(detail("failed during setup: boom"), "failed during setup: boom");
        assert!(detail(&"x".repeat(500)).chars().count() <= 161);
        let f = placeholder(640, 360, "3D clip failed at 0:12", "ReferenceError: x is not defined", "Ask Chat to fix it.");
        let assembly_frame::PixelData::Rgba8(px) = &f.data else { panic!("rgba8") };
        assert!(px.chunks_exact(4).all(|p| p[3] == 255), "opaque");
        assert!(px.chunks_exact(4).filter(|p| p[0] > 200 && p[1] > 200).count() > 200, "the text is drawn");
        // The plain hint is drawn below the error (rows 62%..72% of the card).
        let band = |f: &VideoFrame| {
            let assembly_frame::PixelData::Rgba8(q) = &f.data else { panic!("rgba8") };
            q[223 * 640 * 4..259 * 640 * 4].chunks_exact(4).filter(|p| p[0] > 200 && p[1] > 200).count()
        };
        assert!(band(&f) > 100, "the hint line is drawn");
        assert_eq!(band(&placeholder(640, 360, "3D clip failed at 0:12", "ReferenceError: x is not defined", "")), 0);
        let script = |m: &str| hint(&SceneError::Script(m.into()));
        assert!(script("failed at frame 3: script exceeded the 2000 ms time limit and was stopped").contains("too long"));
        // As the helper sends them (load errors arrive prefixed).
        assert!(script("failed during setup: script rejected: a.js:1:1: XMLHttpRequest: network access is not available in clips").contains("isn't allowed"));
        assert!(
            script("failed during setup: script rejected: a.js:2:5: generating code at runtime (eval / new Function) is not allowed").contains("isn't allowed")
        );
        assert!(script("failed during setup: script rejected: a.js:1:1: localStorage: clips have no storage; a frame may depend only on the frame number and the controls").contains("isn't allowed"));
        assert!(script("failed during setup: script rejected: a.js:1:1: imports must be 'three', 'three/...', 'appa/...' or a relative file next to the script ('./x.js'); URLs and absolute paths are blocked").contains("isn't allowed"));
        assert!(
            script("failed during setup: script rejected: no_render.js: missing entry point: export function render(frame, ctx)").contains("could not start")
        );
        assert!(script("failed during setup: script rejected: bad_controls.js: controls.speed: default 9 is above max 5").contains("could not start"));
        assert!(script("failed during setup: Error: boom").contains("could not start"));
        assert!(script("failed during setup: TypeError: import blocked by sandbox: ../../secret.js").contains("isn't allowed"));
        assert!(script("failed at frame 9: TypeError: x").contains("bug"));
        assert!(hint(&SceneError::Helper("crashed".into())).contains("restarts"));
        assert!(hint(&SceneError::Invalid("bad size".into())).contains("settings"));
    }

    /// Finding 1: an invalid scene's unchecked size reached `Image::filled` (overflow / multi-GB
    /// allocation). The failure placeholder is now drawn at a clamped size.
    #[test]
    fn hostile_size_gets_a_clamped_placeholder() {
        let mut sc = Scene3d::new(SceneSource::Embedded { code: String::new() }, String::new(), 64, 64, FrameRate::FPS_30, 3);
        (sc.width, sc.height) = (u32::MAX, 0);
        let f = frame(ItemId(u64::MAX - 11), &sc, Tick::ZERO);
        assert_eq!((f.width, f.height), (PLACEHOLDER_MAX_SIDE, 1));
    }

    /// Round 3 (re-review: 8192 placeholder): a failure card at the largest scene size took about
    /// 1.25 GiB per frame (f32 RGBA plus the RGBA8 copy). It is drawn at most 1920 on its long side,
    /// at the scene's aspect; the compositor scales it like a proxy frame.
    #[test]
    fn failure_cards_are_drawn_at_a_capped_size() {
        let f = placeholder(SCENE3D_MAX_SIDE, SCENE3D_MAX_SIDE / 2, "x", "boom", "");
        assert_eq!((f.width, f.height), (1920, 960));
        let f = placeholder(1280, 720, "x", "boom", "");
        assert_eq!((f.width, f.height), (1280, 720));
    }

    /// Browser-loop fix round: a script that keeps state replays earlier frames with their own
    /// keyframed values, so the helper gets every frame's values once any control is keyframed.
    #[test]
    fn controls_track_only_for_keyframed_controls() {
        use assembly_project::SceneControl;
        let mut sc = Scene3d::new(SceneSource::Embedded { code: String::new() }, String::new(), 64, 64, FrameRate::FPS_30, 3);
        sc.controls_schema = serde_json::json!({"speed": {"type": "number", "default": 1}});
        let key = track_key(&sc);
        sc.controls.insert("speed".into(), SceneControl { value: Json::from(2), keys: vec![], ease: Default::default() });
        assert!(controls_track(&sc).is_empty());
        sc.controls.get_mut("speed").unwrap().keys = vec![(0, Json::from(0)), (2, Json::from(4))];
        assert_eq!(controls_track(&sc), [r#"{"speed":0.0}"#, r#"{"speed":2.0}"#, r#"{"speed":4}"#]);
        assert_ne!(track_key(&sc), key);
    }

    /// The loader lets a script import from its own folder, so an embedded script gets a folder
    /// holding only itself, not the shared temp folder (where it could import any planted `.js`).
    #[test]
    fn embedded_script_is_alone_in_its_folder() {
        std::fs::write(std::env::temp_dir().join("appa-planted-sibling.js"), "export const x = 1;").unwrap();
        let sc = Scene3d::new(SceneSource::Embedded { code: "export function render() {} // render lane".into() }, String::new(), 64, 64, FrameRate::FPS_30, 1);
        let p = script_path(&sc).unwrap();
        let dir = p.parent().unwrap();
        assert_ne!(dir.canonicalize().unwrap(), std::env::temp_dir().canonicalize().unwrap());
        let names: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(names, vec![std::ffi::OsString::from("scene.js")]);
    }
}
