//! 3D scene clip commands (`scene3d.*`, `docs/scene3d.md`). A 3D clip is sealed Three.js code:
//! preview only, changed by asking Chat (`scene3d.setCode`, `scene3d.setControl`). The editable 3D
//! editor (object overrides, outline, Edit 3D Scene) is V2; code on the
//! `archive/editable-3d-20261114` tag.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use assembly_project::{ItemId, ItemKind, Label, Project, Scene3d, SceneSource};
use assembly_time::{FrameRate, Tick};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, always, bad, bool_p, clip_p, fps_p, item_p, str_p};
use crate::{EngineError, Result, Session};

/// Default clip length for a new scene, in seconds (like the generators).
const DEFAULT_SECONDS: f64 = 5.0;

/// The `.js` scene at `path`: the file itself, or the single top-level `.js` in a folder. Returns
/// (absolute script path, its folder: the default assets folder, as in `clip-check`).
fn script_at(cmd: &str, path: &str) -> Result<(PathBuf, PathBuf)> {
    let p = std::fs::canonicalize(path).map_err(|e| bad(cmd, format!("{path}: {e}")))?;
    let script = if p.is_dir() {
        let rd = std::fs::read_dir(&p).map_err(|e| bad(cmd, format!("{path}: {e}")))?;
        let mut js: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|f| f.is_file() && f.extension().is_some_and(|x| x == "js")).collect();
        js.sort();
        match js.as_slice() {
            [one] => one.clone(),
            [] => return Err(bad(cmd, format!("{path} holds no .js scene"))),
            many => {
                let names: Vec<String> = many.iter().filter_map(|f| f.file_name()).map(|n| n.to_string_lossy().into_owned()).collect();
                return Err(bad(cmd, format!("{path} holds several scripts ({}); pick the scene's .js file", names.join(", "))));
            }
        }
    } else if p.extension().is_some_and(|x| x == "js" || x == "mjs") {
        p
    } else {
        return Err(bad(cmd, format!("{path} is not a .js scene script")));
    };
    let dir = script.parent().map(Path::to_path_buf).unwrap_or_default();
    Ok((script, dir))
}

fn u32_p(p: &Value, k: &str, cmd: &str) -> Result<Option<u32>> {
    match p.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_u64().and_then(|n| u32::try_from(n).ok()).map(Some).ok_or_else(|| bad(cmd, format!("`{k}` must be a whole number"))),
    }
}

/// Folders Chat may point a scene at (`scene3d.add`, `scene3d.check`): the approved import folders
/// and the example assets that ship with the helper (`scene3d.guide`'s turntable).
pub(crate) fn chat_roots(s: &Session) -> Vec<PathBuf> {
    let bundled = assembly_scene::helper_exe().ok().map(|exe| assembly_scene::vendor_dir(&exe).join("assets"));
    let mut roots = crate::media_import::approved_roots(s);
    roots.extend(bundled.and_then(|d| std::fs::canonicalize(d).ok()).filter(|d| d.is_dir()));
    roots
}

/// Chat-reachable reads of a project scene (`scene3d.check`) send what the script
/// produced back to Chat, so the scene's assets folder and script file must be inside [`chat_roots`]
/// (a project file is hostile input; [`Scene3d::check`]'s denylist alone allows e.g. ~/Documents).
pub(crate) fn chat_may_read(s: &Session, sc: &Scene3d, cmd: &str) -> Result<()> {
    let roots = chat_roots(s);
    let script = match &sc.source {
        SceneSource::File { path } => Some(path.as_str()),
        SceneSource::Embedded { .. } | SceneSource::Structured(_) => None,
    };
    for path in std::iter::once(sc.assets_dir.as_str()).filter(|a| !a.is_empty()).chain(script) {
        crate::media_import::resolve_any(path, &roots).map_err(|e| bad(cmd, format!("this 3D scene's script can't be opened: {e}")))?;
    }
    Ok(())
}

/// `scene3d.add` and `scene3d.import`: a new `ItemKind::Scene3d` project item, sized and timed
/// like the active sequence unless the params say otherwise, optionally placed at the playhead.
fn add(s: &mut Session, p: &Value) -> Result<Value> {
    new_scene(s, p, "scene3d.add")
}

/// The scene `scene3d.import` makes from a model file: `clips/model.js` with the file as its `model`.
const MODEL_JS: &str = include_str!("../../script-engine/clips/model.js");
/// Model files `scene3d.import` takes (lowercase extensions).
const MODEL_EXTS: &[&str] = &["glb", "gltf", "obj"];

/// A model file (`.glb`/`.gltf`/`.obj`) as import params: the model scene's code with the file's name
/// as its `model`, the file's folder as the assets folder, the file's name as the clip's.
fn model_scene(path: &str) -> Result<Option<Value>> {
    let ext = Path::new(path).extension().map(|x| x.to_string_lossy().to_ascii_lowercase());
    if !ext.is_some_and(|x| MODEL_EXTS.contains(&x.as_str())) {
        return Ok(None);
    }
    let file = std::fs::canonicalize(path).map_err(|e| bad("scene3d.import", format!("{path}: {e}")))?;
    if !file.is_file() {
        return Err(bad("scene3d.import", format!("{path} is not a file")));
    }
    let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let dir = file.parent().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
    // A JSON string is a JS string literal: quotes and backslashes in the name stay inside it.
    let code = MODEL_JS.replace("'MODEL_FILE'", &Value::String(name).to_string());
    let stem = file.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "3D Model".into());
    Ok(Some(json!({"code": code, "assets": dir, "name": stem})))
}

fn import(s: &mut Session, p: &Value) -> Result<Value> {
    let path = str_p(p, "path").ok_or_else(|| bad("scene3d.import", "need `path`"))?;
    let mut q = model_scene(path)?.unwrap_or_else(|| json!({"script": path}));
    for k in ["assets", "name", "width", "height", "fps", "frames", "duration", "seed", "place"] {
        if let Some(v) = p.get(k) {
            q[k] = v.clone();
        }
    }
    let mut r = new_scene(s, &q, "scene3d.import")?;
    if Path::new(path).extension().is_some_and(|x| x.eq_ignore_ascii_case("obj")) {
        let warnings = obj_warnings(Path::new(path));
        if !warnings.is_empty() {
            r["warnings"] = json!(warnings);
        }
    }
    Ok(r)
}

/// What an OBJ's material files will not give it: a missing `.mtl` (its materials stay grey) or a
/// missing texture (that material keeps its flat colour). Found by the rules `clips/model.js` loads
/// them with: the name as written relative to the `.obj` (or, for a texture, the `.mtl`), backslashes
/// read as `/`, else the bare file name in that folder; never outside the model's folder.
fn obj_warnings(obj: &Path) -> Vec<String> {
    let (Ok(obj), mut out) = (std::fs::canonicalize(obj), Vec::new()) else { return Vec::new() };
    let Some(root) = obj.parent() else { return out };
    let Ok(bytes) = std::fs::read(&obj) else { return out };
    let text = String::from_utf8_lossy(&bytes);
    for lib in text.lines().filter_map(|l| l.trim_start().strip_prefix("mtllib ")).map(str::trim) {
        // `mtllib a.mtl b.mtl` names two files, `mtllib my file.mtl` one with a space: the whole name first.
        let names: Vec<&str> =
            if lib.contains(char::is_whitespace) && find_in(root, root, lib).is_none() { lib.split_whitespace().collect() } else { vec![lib] };
        for name in names {
            let Some(mtl) = find_in(root, root, name) else {
                out.push(format!("material file {name:?} not found next to the model: its materials stay grey"));
                continue;
            };
            let src = String::from_utf8_lossy(&std::fs::read(&mtl).unwrap_or_default()).into_owned();
            let dir = mtl.parent().unwrap_or(root);
            for line in src.lines().map(str::trim) {
                let (key, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
                if !["map_kd", "map_ke", "map_d", "map_bump", "bump", "norm", "map_kn"].contains(&key.to_ascii_lowercase().as_str()) {
                    continue;
                }
                let file = texture_file(rest);
                if !file.is_empty() && find_in(dir, root, file).is_none() {
                    out.push(format!("texture {file:?} (in {name}) not found: that material keeps its flat colour"));
                }
            }
        }
    }
    out.dedup();
    out
}

/// `name` (from an OBJ or .mtl) as a file in `dir`: as written, else its bare file name; inside `root` only.
fn find_in(dir: &Path, root: &Path, name: &str) -> Option<PathBuf> {
    let clean = name.replace('\\', "/");
    let base = clean.rsplit('/').next().unwrap_or(&clean);
    let absolute = clean.starts_with('/') || clean.as_bytes().get(1) == Some(&b':');
    let tries = if absolute { vec![dir.join(base)] } else { vec![dir.join(&clean), dir.join(base)] };
    tries.into_iter().filter_map(|p| std::fs::canonicalize(p).ok()).find(|p| p.is_file() && p.starts_with(root))
}

/// The file name of a .mtl texture statement after its options (`-bm 0.5 -s 2 2 my file.png` -> `my file.png`):
/// `-mm` takes 2 values, `-o`/`-s`/`-t` 1 to 3 numbers, any other option 1 (as `clips/model.js` reads it).
fn texture_file(mut rest: &str) -> &str {
    while let Some(opt) = rest.strip_prefix('-').filter(|r| r.starts_with(|c: char| c.is_ascii_alphabetic())) {
        let (name, mut r) = word(opt);
        if r.is_empty() {
            break;
        }
        for i in 0..3 {
            let (v, next) = word(r);
            let extra = ["o", "s", "t"].contains(&name) && v.parse::<f64>().is_ok();
            if v.is_empty() || (i >= if name == "mm" { 2 } else { 1 } && !extra) {
                break;
            }
            r = next;
        }
        rest = r;
    }
    rest.trim()
}

/// The first word of `s` and what follows it (trimmed).
fn word(s: &str) -> (&str, &str) {
    s.split_once(char::is_whitespace).map_or((s, ""), |(w, r)| (w, r.trim_start()))
}

fn new_scene(s: &mut Session, p: &Value, cmd: &str) -> Result<Value> {
    // scene3d.add is Chat-allowed, so its files must be inside the approved import folders;
    // scene3d.import is File > Import (a path the user picked).
    let roots = (cmd == "scene3d.add").then(|| chat_roots(s));
    let approved = |path: &Path| match &roots {
        Some(r) => crate::media_import::resolve_any(&path.to_string_lossy(), r).map(drop).map_err(|e| bad(cmd, e)),
        None => Ok(()),
    };
    let (source, folder, default_name) = match (str_p(p, "code"), str_p(p, "script"), str_p(p, "example")) {
        (Some(code), None, None) => (SceneSource::Embedded { code: code.to_string() }, None, "3D Scene".to_string()),
        (None, Some(path), None) => {
            approved(Path::new(path))?;
            let (script, dir) = script_at(cmd, path)?;
            approved(&script)?;
            let name = script.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "3D Scene".into());
            (SceneSource::File { path: script.to_string_lossy().into_owned() }, Some(dir), name)
        }
        // The bundled code templates (crates/script-engine/clips, same as scene3d.guide's).
        (None, None, ex) => {
            let ex = ex.unwrap_or("flythrough");
            let (code, assets) = crate::scene3d_chat::example(cmd, ex)?;
            (SceneSource::Embedded { code: code.to_string() }, assets.map(PathBuf::from), ex.to_string())
        }
        _ => return Err(bad(cmd, "give only one of `code`, `script` or `example`")),
    };
    let assets = match str_p(p, "assets") {
        Some(a) => {
            approved(Path::new(a))?;
            let d = std::fs::canonicalize(a).map_err(|e| bad(cmd, format!("assets {a}: {e}")))?;
            if !d.is_dir() {
                return Err(bad(cmd, format!("assets {a} is not a folder")));
            }
            d.to_string_lossy().into_owned()
        }
        // ponytail: assets are referenced in place, like footage; copying them next to the
        // project belongs to Project Manager / Collect Files once scenes are in it.
        None => folder.map(|d| d.to_string_lossy().into_owned()).unwrap_or_default(),
    };
    let st = s.active_sequence().map(|q| q.settings.clone()).unwrap_or_default();
    let rate: FrameRate = fps_p(p, cmd)?.unwrap_or(st.frame_rate);
    let width = u32_p(p, "width", cmd)?.unwrap_or(st.width);
    let height = u32_p(p, "height", cmd)?.unwrap_or(st.height);
    // Length: `frames`, else `duration` in seconds (what Chat reaches for, like the graphics makers).
    let seconds = match p.get("duration") {
        None | Some(Value::Null) => DEFAULT_SECONDS,
        Some(v) => {
            v.as_f64().filter(|d| d.is_finite() && *d > 0.0 && *d <= 3600.0).ok_or_else(|| bad(cmd, "`duration` is seconds, more than 0 and at most 3600"))?
        }
    };
    let frames = match u32_p(p, "frames", cmd)? {
        Some(f) => f,
        None => u32::try_from(rate.sane().frame_at(Tick::from_seconds_f64(seconds))).unwrap_or(1).max(1),
    };
    let mut scene = Scene3d::new(source, assets, width, height, rate, frames);
    scene.seed = u32_p(p, "seed", cmd)?.unwrap_or(0);
    scene.check().map_err(|e| bad(cmd, e))?;
    let name = str_p(p, "name").map(str::trim).filter(|n| !n.is_empty()).unwrap_or(&default_name).to_string();
    let place = bool_p(p, "place").unwrap_or(false);
    load_schema_in_background(scene.clone());
    let make = move |s: &mut Session| -> Result<Value> {
        let id = s.edit(&format!("New {name}"), |pr, st| {
            let id = pr.add_item(&name, Label::Iris, ItemKind::Scene3d(Box::new(scene)), None);
            st.project_selection = vec![id];
            Ok(id)
        })?;
        if !place {
            return Ok(json!({"item": id.0}));
        }
        let r = s.execute("timeline.place", json!({"item": id.0}))?;
        Ok(json!({"item": id.0, "clip": r["clips"].get(0).cloned().unwrap_or(Value::Null)}))
    };
    if place { crate::podcast_sources::atomic(s, "New 3D Scene", make) } else { make(s) }
}

/// Chat targets 3D scenes by their clip: for the commands that act on a scene item, `clip` (a clip
/// on the active sequence) stands for its item when `item` is missing.
pub(crate) fn with_item(s: &mut Session, p: &Value, run: fn(&mut Session, &Value) -> Result<Value>) -> Result<Value> {
    if p.get("item").is_none()
        && let Some(item) = clip_p(p, "clip").and_then(|c| s.active_sequence()?.find_item(c).map(|(_, it)| it.item))
    {
        let mut q = p.clone();
        q["item"] = json!(item.0);
        return run(s, &q);
    }
    run(s, p)
}

/// The scene item a command acts on: `item`, else the selected timeline clip's scene, else the
/// selected Project panel item.
fn scene_item(s: &Session, p: &Value, cmd: &str) -> Result<(ItemId, Scene3d)> {
    let id = item_p(p, "item")
        .or_else(|| s.state.selection.iter().find_map(|c| s.active_sequence()?.find_item(*c).map(|(_, it)| it.item)))
        .or_else(|| s.state.project_selection.first().copied())
        .ok_or_else(|| bad(cmd, "need `item` (or select a 3D scene clip)"))?;
    match s.project.item(id).map(|i| &i.kind) {
        Some(ItemKind::Scene3d(sc)) => Ok((id, (**sc).clone())),
        Some(_) => Err(bad(cmd, format!("item {} is not a 3D scene", id.0))),
        None => Err(bad(cmd, format!("no item {}", id.0))),
    }
}

/// The script as a file the helper can load: the source file, or embedded code written alone into
/// a content-addressed temp folder (`assembly_scene::embedded_script`).
fn script_file(sc: &Scene3d) -> Result<PathBuf> {
    match &sc.source {
        SceneSource::File { path } => Ok(PathBuf::from(path)),
        SceneSource::Embedded { code } => assembly_scene::embedded_script(code).map_err(EngineError::Other),
        // Never reached: `check` refuses scenes from the removed 3D editor.
        SceneSource::Structured(_) => Err(EngineError::Other(assembly_project::REMOVED_EDITABLE_3D.into())),
    }
}

/// `scene3d.reload`: load the script in the helper (it may have changed on disk), store its
/// declared controls and drop set values the new declarations reject. Blocks while the helper
/// starts and runs `setup` (seconds) unless `wait: false` (the app), which runs it as a job and
/// stores the controls when it finishes; errors carry the helper's one-line message.
fn reload(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "scene3d.reload";
    let (id, sc) = scene_item(s, p, cmd)?;
    // A damaged scene from a project file (e.g. assets folder `/`) never reaches the helper.
    sc.check().map_err(|e| bad(cmd, e))?;
    // Reload re-arms a clip whose helper kept crashing.
    assembly_render::scene3d::reset(id);
    if bool_p(p, "wait") == Some(false) {
        let key = sc.schema_key();
        return background(s, "Loading 3D scene", move || {
            let schema = probe_schema(&sc).map_err(|e| format!("3D scene controls are not available: {e}"))?;
            Ok(Box::new(move |s: &mut Session| {
                // setCode or undo while it ran: the schema is the old script's
                if scene_of(&s.project, id).is_some_and(|now| now.schema_key() != key) {
                    return;
                }
                if let Err(e) = store_schema(s, id, schema) {
                    s.error_toast(cmd, e.to_string());
                }
            }))
        });
    }
    let schema = probe_schema(&sc)?;
    store_schema(s, id, schema)
}

/// Load `sc` in a fresh helper and return its declared controls (also filed in
/// `assembly_scene::status` for [`crate::scene3d_controls::poll`]). Blocks for seconds.
fn probe_schema(sc: &Scene3d) -> Result<Value> {
    // Every caller (add, setCode, reload): a damaged scene (e.g. assets `/`) never reaches the helper.
    sc.check().map_err(EngineError::Other)?;
    let cfg = assembly_scene::HelperConfig::locate().map_err(|e| EngineError::Other(e.to_string()))?;
    let vendor_dir = assembly_scene::vendor_dir(&cfg.exe);
    let load = assembly_scene::SceneLoad {
        script: script_file(sc)?,
        assets_dir: PathBuf::from(&sc.assets_dir),
        vendor_dir,
        // defaults only: stale control values must not make the probe fail
        controls_json: "{}".into(),
        // ponytail: the helper takes whole fps (Step 1); 29.97 rounds to 30
        fps: u32::try_from(sc.rate.sane().as_f64().round() as i64).unwrap_or(30).max(1),
        duration_frames: sc.duration_frames,
        seed: sc.seed,
        // the schema does not depend on size; a small setup is faster
        width: sc.width.min(256),
        height: sc.height.min(256),
        frame_limit_ms: 5000,
        setup_limit_ms: 30_000,
        overrides: None,
        videos: Vec::new(),
        page: None,
    };
    let mut helper = assembly_scene::SceneHelper::start(cfg).map_err(|e| EngineError::Other(e.to_string()))?;
    let loaded = helper.load(load);
    let schema = helper.controls_schema().map(str::to_string);
    helper.stop();
    loaded.map_err(|e| EngineError::Other(e.to_string()))?;
    let schema: Value = schema.and_then(|j| serde_json::from_str(&j).ok()).filter(Value::is_object).unwrap_or_else(|| json!({}));
    assembly_scene::status::report_schema(sc.schema_key(), &schema.to_string());
    Ok(schema)
}

/// Store a read schema on scene item `id` (one undo step) and drop values it rejects.
fn store_schema(s: &mut Session, id: ItemId, schema: Value) -> Result<Value> {
    let cmd = "scene3d.reload";
    let dropped = s.edit("Reload 3D Scene", |pr, _| {
        let Some(ItemKind::Scene3d(sc)) = pr.item_mut(id).map(|i| &mut i.kind) else { return Err(bad(cmd, "the scene was removed")) };
        sc.controls_schema = schema.clone();
        Ok(sc.prune_controls())
    })?;
    if !dropped.is_empty() {
        s.toast(format!("Reset 3D scene controls the script no longer accepts: {}", dropped.join(", ")));
    }
    Ok(json!({"controls": schema, "reset": dropped}))
}

/// Learn `sc`'s controls without blocking the caller: [`probe_schema`] on a worker thread;
/// [`crate::scene3d_controls::poll`] writes the result into the project. Used by `scene3d.add`
/// and `scene3d.setCode` so Effect Controls fills in without pressing Reload. A failure is
/// silent here: the clip's own render reports it (and reports the schema once it loads).
/// ponytail: a plain thread, not a status-bar job like [`background`]; it has nothing to
/// show or cancel, so it stays silent.
pub(crate) fn load_schema_in_background(sc: Scene3d) {
    if cfg!(target_arch = "wasm32") || assembly_scene::status::schema(sc.schema_key()).is_some() {
        return;
    }
    let _ = std::thread::Builder::new().name("appa-scene3d-schema".into()).spawn(move || {
        let _ = probe_schema(&sc);
    });
}

// ---------------------------------------------------------------- background runs (the app's)

/// What a finished helper run does to the session, on the UI thread.
pub(crate) type Apply = Box<dyn FnOnce(&mut Session) + Send>;

/// A helper run started with `wait: false`: its job thread leaves the outcome here and [`poll`]
/// applies it, like Scene Edit Detection. The app passes `wait: false` so its UI thread never
/// waits on the helper (V8 + GPU start, the script's setup: seconds, up to the load timeout).
pub struct PendingRun {
    job: u64,
    /// The project it was started in ([`Session::assistant_project_epoch`]): a run that finishes
    /// after another project opened is dropped (item ids repeat across projects).
    epoch: u64,
    done: Arc<Mutex<Option<std::result::Result<Apply, String>>>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Runs `work` on a job thread (shown in the status bar as `label`, cancellable) and returns
/// `{"job": id}`; its outcome is applied by [`poll`]. An `Err` becomes an error toast from `cmd`.
pub(crate) fn background(s: &mut Session, label: &str, work: impl FnOnce() -> std::result::Result<Apply, String> + Send + 'static) -> Result<Value> {
    use std::sync::atomic::Ordering;
    let id = s.jobs.iter().map(|j| j.id).max().unwrap_or(0) + 1;
    let job = crate::Job { id, label: label.to_string(), progress: Default::default(), result: Default::default() };
    *lock(&job.progress.status) = format!("{label}…");
    let done: Arc<Mutex<Option<std::result::Result<Apply, String>>>> = Arc::default();
    let (prog, res, out) = (job.progress.clone(), job.result.clone(), done.clone());
    let t0 = web_time::Instant::now();
    let run = move || {
        let r = work();
        *lock(&prog.status) = match &r {
            Ok(_) => "Done".into(),
            Err(e) => e.clone(),
        };
        let report = assembly_export::Report {
            renderer: String::new(),
            decode_ahead: None,
            path: String::new(),
            frames: 0,
            seconds: t0.elapsed().as_secs_f64(),
            bytes: 0,
            render_fps: 0.0,
            extra_files: Vec::new(),
        };
        *lock(&res) = Some(r.as_ref().map(|_| report).map_err(Clone::clone));
        *lock(&out) = Some(r);
        prog.finished.store(true, Ordering::Relaxed);
    };
    let run = crate::export_tools::guard_job(job.progress.clone(), job.result.clone(), run);
    s.jobs.push(job);
    s.scene3d_jobs.push(PendingRun { job: id, epoch: s.assistant_project_epoch, done });
    std::thread::Builder::new().name("assembly-scene3d".into()).spawn(run).map_err(|e| EngineError::Other(e.to_string()))?;
    Ok(json!({"job": id}))
}

/// Apply finished helper runs and drop them (a cancelled one changes nothing). Called once per UI
/// frame from [`Session::poll_persistence`].
pub fn poll(s: &mut Session) {
    use std::sync::atomic::Ordering;
    let mut i = 0;
    while let Some(pending) = s.scene3d_jobs.get(i) {
        let job = s.jobs.iter().find(|j| j.id == pending.job);
        let finished = job.is_none_or(|j| j.progress.finished.load(Ordering::Relaxed));
        let cancelled = job.is_some_and(|j| j.progress.cancel.load(Ordering::Relaxed));
        if !finished {
            i += 1;
            continue;
        }
        let pending = s.scene3d_jobs.remove(i);
        let outcome = lock(&pending.done).take();
        match outcome {
            _ if cancelled || pending.epoch != s.assistant_project_epoch => {}
            Some(Ok(apply)) => apply(s),
            Some(Err(e)) => s.error_toast("scene3d", e),
            None => {} // the job panicked: guard_job put the error on the job
        }
    }
}

// ---------------------------------------------------------------- scene items

/// The 3D scene behind project item `item`.
pub fn scene_of(p: &Project, item: ItemId) -> Option<&Scene3d> {
    match &p.item(item)?.kind {
        ItemKind::Scene3d(s) => Some(s),
        _ => None,
    }
}

pub(crate) fn scene_mut<'a>(p: &'a mut Project, item: ItemId, cmd: &str) -> Result<&'a mut Scene3d> {
    match p.item_mut(item).map(|i| &mut i.kind) {
        Some(ItemKind::Scene3d(s)) => Ok(s),
        _ => Err(bad(cmd, format!("item {} is not a 3D scene", item.0))),
    }
}

/// Stop the 3D helpers of items that are no longer 3D scenes in `project`. Runs after every command.
pub(crate) fn free_helpers(project: &Project) {
    assembly_render::scene3d::retain(project);
}

/// Stop every 3D helper (the project was replaced).
pub(crate) fn stop_helpers() {
    assembly_render::scene3d::stop_all();
}

/// `scene3d.selfTest`. A failed check is a report (ok: false + error), not a command error.
fn self_test(s: &mut Session, p: &Value) -> Result<Value> {
    if bool_p(p, "wait") == Some(false) {
        return background(s, "3D Scene Self-Test", || {
            let t = assembly_scene::self_test();
            Ok(Box::new(move |s: &mut Session| match (&t.error, t.ok) {
                (_, true) => s.toast(format!("3D Scene Self-Test passed (helper {})", t.version.as_deref().unwrap_or("?"))),
                (Some(e), false) => s.error_toast("scene3d.selfTest", format!("3D Scene Self-Test failed: {e}")),
                (None, false) => s.error_toast("scene3d.selfTest", "3D Scene Self-Test failed: the GPU check did not pass"),
            }))
        });
    }
    serde_json::to_value(assembly_scene::self_test()).map_err(|e| EngineError::Other(e.to_string()))
}

pub(crate) fn commands() -> Vec<CommandSpec> {
    vec![
        // clip lane
        CommandSpec {
            id: "scene3d.add",
            label: "3D Scene…",
            menu: &["File", "New"],
            shortcut: None,
            params: r#"{"name":str?,"code":str? (script text, kept in the project),"script":path? (a .js file, or a folder holding one),"example":"turntable"|"flythrough"? (a bundled Three.js template; default when no code/script),"assets":path?,"width":u32?,"height":u32?,"fps":f64?,"frames":u32? | "duration":seconds? (length; default 5 s),"seed":u32?,"place":bool? (also put it on the timeline at the playhead)} -> {"item":id,"clip":id?}"#,
            enabled: always,
            run: add,
            journal: true,
        },
        CommandSpec {
            id: "scene3d.import",
            label: "Import 3D Scene…",
            menu: &["File"],
            shortcut: None,
            params: r#"{"path":path (a .js scene, a folder holding one, or a 3D model file: .glb, .gltf, .obj; a model gets an orbiting camera whose controls orbit, elevation (degrees), distance (1 = fits the frame) and fov you key with scene3d.keyframe after scene3d.reload; an .obj takes its .mtl materials and textures),"assets":path?,"name":str?,"width":u32?,"height":u32?,"fps":f64?,"frames":u32? | "duration":seconds? (length; default 5 s),"seed":u32?,"place":bool?} -> {"item":id,"clip":id?,"warnings":[str]? (an .obj's missing .mtl or textures)}"#,
            enabled: always,
            run: import,
            journal: true,
        },
        CommandSpec {
            id: "scene3d.reload",
            label: "Reload 3D Scene",
            menu: &["Clip"],
            shortcut: None,
            params: r#"{"item":id?,"wait":bool? (default true; false: run as a job, controls stored when it finishes -> {"job":id})} (default: the selected 3D clip's scene) -> {"controls":object}"#,
            enabled: always,
            run: reload,
            journal: true,
        },
        // controls lane
        CommandSpec {
            id: "scene3d.setControl",
            label: "Set 3D Scene Control",
            menu: &[],
            shortcut: None,
            params: r##"{"item":id | "clip":id,"name":str,"value":json (number | "#rrggbb" | [x,y(,z)] | bool | str)}"##,
            enabled: always,
            run: |s, p| with_item(s, p, crate::scene3d_controls::set_control),
            journal: true,
        },
        CommandSpec {
            id: "scene3d.keyframe",
            label: "Set 3D Scene Keyframe",
            menu: &[],
            shortcut: None,
            params: r#"{"item":id | "clip":id,"control":str,"frame":u32,"value":json?,"remove":bool?,"ease":"linear"|"ease_in_out"?}"#,
            enabled: always,
            run: |s, p| with_item(s, p, crate::scene3d_controls::keyframe),
            journal: true,
        },
        // packaging lane
        CommandSpec {
            id: "scene3d.selfTest",
            label: "3D Scene Self-Test",
            menu: &["Help"],
            shortcut: None,
            params: r#"{"wait":bool? (default true; false: run as a job that answers in a toast -> {"job":id})} -> {"ok":bool,"supported":bool,"helper":path?,"version":str?,"protocol":u32,"vendor":path?,"gpu":bool,"engine_ms":f64?,"error":str?}"#,
            enabled: always,
            run: self_test,
            journal: false,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use assembly_project::ClipId;

    /// The Step 1 code scenes (crates/script-engine/clips), for tests of code scenes.
    /// A script-engine contract fixture (not a Chat template in V1), used by the helper tests.
    const LOGO_JS: &str = include_str!("../../script-engine/clips/logo-text.js");
    const FLYTHROUGH_JS: &str = include_str!("../../script-engine/clips/flythrough.js");

    /// V1: the bundled examples are the Step 1 Three.js templates (3D clips are code).
    #[test]
    fn add_example_makes_a_code_scene() {
        let mut s = with_sequence();
        for (ex, js) in [("flythrough", FLYTHROUGH_JS), ("turntable", include_str!("../../script-engine/clips/turntable.js"))] {
            let item = s.execute("scene3d.add", json!({"example": ex})).unwrap()["item"].as_u64().unwrap();
            let sc = scene(&s, item);
            assert_eq!(sc.source, SceneSource::Embedded { code: js.into() }, "{ex}");
            assert_eq!(sc.duration_frames, 150, "{ex}: 5 s at 30 fps");
        }
        let item = s.execute("scene3d.add", json!({})).unwrap()["item"].as_u64().unwrap();
        assert_eq!(scene(&s, item).source, SceneSource::Embedded { code: FLYTHROUGH_JS.into() });
    }

    /// V1 makes no extruded text or logos: the default 3D clip is the fly-through and the
    /// extruded logo-text template is not offered (its script stays a script-engine contract fixture).
    #[test]
    fn no_extruded_logo_template() {
        let mut s = with_sequence();
        let item = s.execute("scene3d.add", json!({})).unwrap()["item"].as_u64().unwrap();
        assert_eq!(s.project.item(ItemId(item)).unwrap().name, "flythrough");
        assert!(s.execute("scene3d.add", json!({"example": "logo-text"})).is_err());
        assert!(s.execute("scene3d.guide", json!({"template": "logo-text"})).is_err());
        let g = s.execute("scene3d.guide", json!({})).unwrap().to_string();
        assert!(!g.contains("logo-text") && !g.contains("block letters"), "{g}");
    }

    fn with_sequence() -> Session {
        let mut s = Session::default();
        s.execute("file.newSequence", json!({"name": "Seq", "fps": 30.0})).unwrap();
        s
    }

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("fc-scene3d-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn scene(s: &Session, item: u64) -> Scene3d {
        match &s.project.item(ItemId(item)).unwrap().kind {
            ItemKind::Scene3d(sc) => (**sc).clone(),
            k => panic!("not a scene: {k:?}"),
        }
    }

    #[test]
    fn add_places_a_scene_clip_that_edits_like_footage() {
        let mut s = with_sequence();
        let r = s.execute("scene3d.add", json!({"place": true, "frames": 90})).unwrap();
        let item = r["item"].as_u64().unwrap();
        let clip = ClipId(r["clip"].as_u64().unwrap());
        let sc = scene(&s, item);
        assert_eq!(sc.source, SceneSource::Embedded { code: FLYTHROUGH_JS.into() }, "the default is the fly-through template");
        assert_eq!((sc.width, sc.height, sc.duration_frames), (1920, 1080, 90));
        assert_eq!(s.project.item(ItemId(item)).unwrap().name, "flythrough");
        let seq = s.active_sequence().unwrap();
        let (track, it) = seq.find_item(clip).unwrap();
        assert_eq!(seq.video_tracks.first().map(|t| t.id), Some(track));
        assert_eq!(it.duration, FrameRate::FPS_30.tick_of(90));
        assert!(seq.audio_tracks.iter().all(|t| t.items.is_empty()), "a scene has no audio");
        // one undo removes both the item and the clip
        let before = (*s.project).clone();
        s.execute("edit.undo", json!({})).unwrap();
        assert!(s.project.item(ItemId(item)).is_none());
        s.execute("edit.redo", json!({})).unwrap();
        assert_eq!(*s.project, before);

        // trim, move, ripple delete, undo
        let f = |n: i64| FrameRate::FPS_30.tick_of(n);
        s.execute("timeline.trim", json!({"clip": clip.0, "edge": "out", "mode": "regular", "deltaFrames": -30})).unwrap();
        assert_eq!(s.active_sequence().unwrap().find_item(clip).unwrap().1.duration, f(60));
        s.execute("timeline.trim", json!({"clip": clip.0, "edge": "out", "mode": "regular", "deltaFrames": 100})).unwrap();
        assert_eq!(s.active_sequence().unwrap().find_item(clip).unwrap().1.duration, f(90), "trims stop at the scene's length");
        s.execute("timeline.move", json!({"moves": [{"clip": clip.0, "track": "V1", "time": f(10).0}]})).unwrap();
        assert_eq!(s.active_sequence().unwrap().find_item(clip).unwrap().1.start, f(10));
        s.execute("timeline.select", json!({"clips": [clip.0]})).unwrap();
        s.execute("edit.rippleDelete", json!({})).unwrap();
        assert!(s.active_sequence().unwrap().find_item(clip).is_none());
        s.execute("edit.undo", json!({})).unwrap();
        assert!(s.active_sequence().unwrap().find_item(clip).is_some());
        s.active_sequence().unwrap().check().unwrap();
    }

    /// Chat targets a 3D clip (`clip`), not its project item: the item commands accept it.
    #[test]
    fn scene_item_commands_take_a_clip() {
        let mut s = with_sequence();
        let r = s.execute("scene3d.add", json!({"code": "export function render() {} // v1", "place": true})).unwrap();
        let (item, clip) = (r["item"].as_u64().unwrap(), r["clip"].as_u64().unwrap());
        let code = "export function render() {}";
        s.execute("scene3d.setCode", json!({"clip": clip, "code": code})).unwrap();
        assert_eq!(scene(&s, item).source, SceneSource::Embedded { code: code.into() });
        assert!(s.execute("scene3d.setCode", json!({"clip": 999_999, "code": code})).is_err());
    }

    /// `scene3d.import` takes the same length/size settings as `scene3d.add` (it used to drop
    /// them, so every imported scene came in at 5 s).
    /// A model file imports as the model scene: its name is the `model` control's default (a JS string,
    /// quotes kept inside it), its folder the assets folder, its stem the clip's name.
    #[test]
    fn import_a_model_file_makes_a_model_scene() {
        let d = temp_dir("import-model");
        let mut s = with_sequence();
        let canon = std::fs::canonicalize(&d).unwrap();
        for file in ["Avocado.glb", "part.GLTF", "it's \"a\" cube.obj"] {
            std::fs::write(d.join(file), "x").unwrap();
            let r = s.execute("scene3d.import", json!({"path": d.join(file).to_string_lossy(), "place": true})).unwrap();
            let item = r["item"].as_u64().unwrap();
            let sc = scene(&s, item);
            let SceneSource::Embedded { code } = &sc.source else { panic!("{file}: not embedded") };
            let lit = Value::String(file.into()).to_string();
            assert!(code.contains(&format!("default: {lit},")) && !code.contains("MODEL_FILE"), "{file}");
            assert_eq!(sc.assets_dir, canon.to_string_lossy(), "{file}");
            assert_eq!(s.project.item(ItemId(item)).unwrap().name, Path::new(file).file_stem().unwrap().to_string_lossy());
            assert!(r["clip"].is_u64(), "{file}: placed");
        }
        let r = s.execute("scene3d.import", json!({"path": d.join("Avocado.glb").to_string_lossy(), "name": "Hero"})).unwrap();
        assert_eq!(s.project.item(ItemId(r["item"].as_u64().unwrap())).unwrap().name, "Hero");
        // a missing model, a folder named like a model, a format it does not read
        std::fs::create_dir_all(d.join("dir.glb")).unwrap();
        std::fs::write(d.join("m.fbx"), "x").unwrap();
        for f in ["missing.glb", "dir.glb", "m.fbx"] {
            assert!(s.execute("scene3d.import", json!({"path": d.join(f).to_string_lossy()})).is_err(), "{f}");
        }
    }

    /// An OBJ's missing .mtl or textures come back as `warnings` (the import still works); texture
    /// names are read after their options, relative to the .mtl, with backslashes, spaces, an
    /// absolute exporter path (bare name next to the .mtl) and `..` that stays in the model's folder.
    #[test]
    fn obj_import_names_missing_material_files_and_textures() {
        assert_eq!(texture_file("-bm 0.5 -s 2 2 my file.png"), "my file.png");
        assert_eq!(texture_file("-o 0.1 -mm 0 1 -clamp on tex.png"), "tex.png");
        assert_eq!(texture_file("plain.png"), "plain.png");
        let d = temp_dir("import-obj-mtl");
        std::fs::create_dir_all(d.join("mats/tex dir")).unwrap();
        std::fs::write(d.join("mats/tex dir/a b.png"), "x").unwrap();
        std::fs::write(d.join("mats/abs.png"), "x").unwrap();
        std::fs::write(d.join("outside.png"), "x").unwrap();
        let mtl = "newmtl m\nKd 1 0 0\nmap_Kd -bm 1 tex dir\\a b.png\nnorm C:\\Users\\x\\abs.png\nmap_d ../outside.png\nmap_Ke gone.png\n";
        std::fs::write(d.join("mats/m.mtl"), mtl).unwrap();
        std::fs::write(d.join("ok.obj"), "mtllib mats/m.mtl\nv 0 0 0\n").unwrap();
        std::fs::write(d.join("lost.obj"), "mtllib nowhere.mtl\nv 0 0 0\n").unwrap();
        std::fs::write(d.join("plain.obj"), "v 0 0 0\n").unwrap();
        let mut s = with_sequence();
        let w = |s: &mut Session, f: &str| s.execute("scene3d.import", json!({"path": d.join(f).to_string_lossy()})).unwrap().get("warnings").cloned();
        let ok = w(&mut s, "ok.obj").expect("warnings").to_string();
        // `../outside.png` from `mats/` is still inside the model's folder
        assert!(ok.contains("gone.png") && !ok.contains("a b.png") && !ok.contains("abs.png") && !ok.contains("outside.png"), "{ok}");
        assert!(w(&mut s, "lost.obj").expect("warnings").to_string().contains("nowhere.mtl"));
        assert_eq!(w(&mut s, "plain.obj"), None);
    }

    #[test]
    fn import_sets_the_length_and_size() {
        let d = temp_dir("import-length");
        let js = d.join("orbit.js");
        std::fs::write(&js, "export function render() {}").unwrap();
        let mut s = with_sequence();
        let r =
            s.execute("scene3d.import", json!({"path": js.to_string_lossy(), "frames": 281, "width": 1080, "height": 1920, "seed": 7, "place": true})).unwrap();
        let sc = scene(&s, r["item"].as_u64().unwrap());
        assert_eq!((sc.duration_frames, sc.width, sc.height, sc.seed), (281, 1080, 1920, 7));
        let clip = ClipId(r["clip"].as_u64().unwrap());
        let rate = s.active_sequence().unwrap().settings.frame_rate;
        assert_eq!(s.active_sequence().unwrap().find_item(clip).unwrap().1.duration, rate.tick_of(281));
        assert!(s.execute("scene3d.import", json!({"path": js.to_string_lossy(), "frames": 0})).is_err());
        // Chat asks for a length in seconds (`duration`), as it does for titles
        let r = s.execute("scene3d.add", json!({"example": "flythrough", "duration": 3})).unwrap();
        assert_eq!(scene(&s, r["item"].as_u64().unwrap()).duration_frames, u32::try_from(rate.frame_at(Tick::from_seconds_f64(3.0))).unwrap());
        for d in [json!(0), json!(-1), json!("3"), json!(1e9)] {
            assert!(s.execute("scene3d.add", json!({"example": "flythrough", "duration": d})).is_err(), "{d}");
        }
    }

    #[test]
    fn import_takes_a_file_or_a_folder_and_round_trips_through_a_project_file() {
        let d = temp_dir("import");
        let js = d.join("orbit.js");
        std::fs::write(&js, FLYTHROUGH_JS).unwrap();
        let mut s = with_sequence();
        let a = s.execute("scene3d.import", json!({"path": js.to_string_lossy()})).unwrap()["item"].as_u64().unwrap();
        let sa = scene(&s, a);
        let canon = std::fs::canonicalize(&d).unwrap();
        assert_eq!(sa.source, SceneSource::File { path: canon.join("orbit.js").to_string_lossy().into_owned() });
        assert_eq!(sa.assets_dir, canon.to_string_lossy());
        assert_eq!(s.project.item(ItemId(a)).unwrap().name, "orbit");
        let b = s.execute("scene3d.import", json!({"path": d.to_string_lossy(), "name": "Folder scene"})).unwrap()["item"].as_u64().unwrap();
        assert_eq!(scene(&s, b).source, sa.source);
        s.execute("timeline.place", json!({"item": b})).unwrap();

        // a folder with two scripts, a non-script, a missing path, two sources: refused
        std::fs::write(d.join("other.js"), "export function render() {}").unwrap();
        std::fs::write(d.join("notes.txt"), "x").unwrap();
        for p in [
            json!({"path": d.to_string_lossy()}),
            json!({"path": d.join("notes.txt").to_string_lossy()}),
            json!({"path": d.join("missing.js").to_string_lossy()}),
        ] {
            assert!(s.execute("scene3d.import", p).is_err());
        }
        for p in [
            json!({"code": "x", "example": "flythrough"}),
            json!({"example": "nope"}),
            json!({"width": 0}),
            json!({"width": 100000}),
            json!({"frames": 0}),
            json!({"fps": 0.0}),
            json!({"seed": -1}),
            json!({"assets": d.join("missing").to_string_lossy()}),
        ] {
            assert!(s.execute("scene3d.add", p.clone()).is_err(), "{p}");
        }

        // save and reopen: the scenes and the clip come back unchanged
        let path = d.join("p.assembly").to_string_lossy().to_string();
        s.execute("file.saveAs", json!({"path": path})).unwrap();
        let mut t = Session::default();
        t.execute("file.open", json!({"path": path})).unwrap();
        assert_eq!(*t.project, *s.project);
        assert_eq!(scene(&t, a), sa);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Review finding 3: `scene3d.add` is Chat-allowed, so its `script` and `assets` paths must be
    /// inside the approved import folders; `scene3d.import` (File > Import, a path the user picked) is not.
    #[test]
    fn add_takes_script_and_assets_only_from_approved_folders() {
        let d = temp_dir("approved");
        let js = d.join("orbit.js");
        std::fs::write(&js, FLYTHROUGH_JS).unwrap();
        let home = std::env::var("HOME").unwrap_or_else(|_| "/Users/someone".into());
        let mut s = with_sequence();
        for p in [
            json!({"script": js.to_string_lossy()}),
            json!({"script": d.to_string_lossy()}),
            json!({"assets": d.to_string_lossy()}),
            json!({"assets": home}),
            json!({"code": "export function render() {}", "assets": "/"}),
        ] {
            let err = s.execute("scene3d.add", p.clone()).unwrap_err().to_string();
            assert!(err.contains("approved import folders"), "{p}: {err}");
        }
        assert!(s.execute("scene3d.import", json!({"path": js.to_string_lossy()})).is_ok());
        s.prefs.media.approved_import_folders = vec![d.to_string_lossy().into_owned()];
        assert!(s.execute("scene3d.add", json!({"script": js.to_string_lossy()})).is_ok());
        assert!(s.execute("scene3d.add", json!({"assets": d.to_string_lossy()})).is_ok());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Embedded code is loaded from a folder holding only that script (the loader lets a script
    /// import from its own folder; the shared temp folder could hold any planted `.js`).
    #[test]
    fn embedded_scripts_are_alone_in_their_folder() {
        std::fs::write(std::env::temp_dir().join("appa-planted-sibling.js"), "export const x = 1;").unwrap();
        let sc = Scene3d::new(SceneSource::Embedded { code: "export function render() {} // engine lane".into() }, String::new(), 64, 64, FrameRate::FPS_30, 1);
        let p = script_file(&sc).unwrap();
        let dir = p.parent().unwrap();
        assert_ne!(dir.canonicalize().unwrap(), std::env::temp_dir().canonicalize().unwrap(), "{}", p.display());
        let names: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(names, vec![std::ffi::OsString::from("scene.js")], "{}", p.display());
    }

    /// Through the real helper: an embedded script cannot import a `.js` planted in the temp folder.
    #[test]
    #[ignore = "needs the appa-scene-helper binary and a GPU"]
    fn embedded_script_cannot_import_a_planted_temp_file() {
        std::fs::write(std::env::temp_dir().join("appa-planted-sibling.js"), "export const x = 1;").unwrap();
        let mut s = with_sequence();
        for spec in ["./appa-planted-sibling.js", "../appa-planted-sibling.js"] {
            let code = format!("import {{ x }} from '{spec}';\nexport function render() {{ return x; }}");
            let item = s.execute("scene3d.add", json!({"code": code, "width": 64, "height": 64})).unwrap()["item"].as_u64().unwrap();
            let err = s.execute("scene3d.reload", json!({"item": item})).unwrap_err().to_string();
            assert!(err.contains("import blocked by sandbox"), "{spec}: {err}");
        }
    }

    #[test]
    fn reload_needs_a_scene() {
        let mut s = with_sequence();
        let m = s.execute("file.newColorMatte", json!({"seconds": 1, "color": "#000000"})).unwrap()["item"].as_u64().unwrap();
        let err = s.execute("scene3d.reload", json!({"item": m})).unwrap_err().to_string();
        assert!(err.contains("not a 3D scene"), "{err}");
        assert!(s.execute("scene3d.reload", json!({"item": 999_999})).is_err());
    }

    /// Through the real helper: `cargo test -p assembly-engine scene3d -- --ignored`.
    #[test]
    #[ignore = "needs the appa-scene-helper binary and a GPU"]
    fn reload_reads_the_declared_controls_and_drops_stale_values() {
        let mut s = with_sequence();
        let item = s.execute("scene3d.add", json!({"code": LOGO_JS, "width": 64, "height": 64})).unwrap()["item"].as_u64().unwrap();
        if let Some(ItemKind::Scene3d(sc)) = std::sync::Arc::make_mut(&mut s.project).item_mut(ItemId(item)).map(|i| &mut i.kind) {
            sc.set_control("gone", &json!(1)).unwrap();
            sc.set_control("turns", &json!(3)).unwrap();
        }
        let r = s.execute("scene3d.reload", json!({"item": item})).unwrap();
        assert_eq!(r["controls"]["text"]["default"], "APPA");
        assert_eq!(r["reset"], json!(["gone"]));
        let sc = scene(&s, item);
        assert_eq!(sc.controls.keys().collect::<Vec<_>>(), vec!["turns"]);
    }

    /// Finding 5: File > New > 3D Scene and Chat's setCode fill Effect Controls without Reload.
    #[test]
    #[ignore = "needs the appa-scene-helper binary and a GPU"]
    fn add_and_set_code_load_the_controls_in_the_background() {
        let wait = |s: &mut Session, item: u64| {
            let t0 = std::time::Instant::now();
            while scene(s, item).controls_schema.is_null() && t0.elapsed() < std::time::Duration::from_secs(60) {
                std::thread::sleep(std::time::Duration::from_millis(50));
                s.poll_persistence();
            }
            scene(s, item).controls_schema
        };
        let mut s = with_sequence();
        let item = s.execute("scene3d.add", json!({"code": LOGO_JS, "width": 64, "height": 64, "seed": 7})).unwrap()["item"].as_u64().unwrap();
        assert_eq!(wait(&mut s, item)["text"]["default"], "APPA");
        let code = format!("export const controls = {{ size: {{ type: 'number', default: 2 }} }};\nexport function render() {{}} // {}", std::process::id());
        s.execute("scene3d.setCode", json!({"item": item, "code": code})).unwrap();
        assert_eq!(wait(&mut s, item)["size"]["default"], 2);
    }

    fn scene_session(code: &str) -> (Session, u64, u64) {
        let mut s = Session::default();
        s.execute("file.newSequence", json!({"name": "S", "fps": 30.0, "width": 64, "height": 64})).unwrap();
        let scene = Scene3d::new(SceneSource::Embedded { code: code.into() }, String::new(), 64, 64, assembly_time::FrameRate::FPS_30, 60);
        let item = std::sync::Arc::make_mut(&mut s.project).add_item("Scene", assembly_project::Label::Violet, ItemKind::Scene3d(Box::new(scene)), None);
        let clip = s.execute("timeline.place", json!({"item": item.0, "track": "V1", "time": 0})).unwrap()["clips"][0].as_u64().unwrap();
        (s, item.0, clip)
    }

    /// Review finding 3: a project file whose scene points its assets at `/` is refused before the
    /// helper runs.
    #[test]
    fn damaged_project_scenes_never_reach_the_helper() {
        let (mut s, item, _) = scene_session("export function render() {}");
        if let Some(ItemKind::Scene3d(sc)) = std::sync::Arc::make_mut(&mut s.project).items.get_mut(&ItemId(item)).map(|i| &mut i.kind) {
            sc.assets_dir = "/".into();
        }
        let err = s.execute("scene3d.reload", json!({"item": item})).unwrap_err().to_string();
        assert!(err.contains("is not allowed"), "{err}");
    }

    /// Round 3 (re-review: setCode probe): the background schema probe of `scene3d.setCode` /
    /// `scene3d.add` checks the scene first, so a damaged scene (assets `/`) never reaches the helper.
    #[test]
    fn the_schema_probe_never_loads_a_damaged_scene() {
        let mut sc = Scene3d::new(SceneSource::Embedded { code: "export function render() {} // probe".into() }, "/".into(), 64, 64, FrameRate::FPS_30, 1);
        let err = probe_schema(&sc).unwrap_err().to_string();
        assert!(err.contains("is not allowed"), "{err}");
        sc.assets_dir = String::new();
        sc.width = 0;
        assert!(probe_schema(&sc).unwrap_err().to_string().contains("out of range"));
    }

    /// Round 3 (security #1): Chat's reads of a project scene (`scene3d.check` with an item, with or
    /// without new code) only run when the scene's assets folder and script
    /// file are inside the approved import folders: a hostile project's folder never reaches Chat.
    #[test]
    fn chat_reads_of_a_project_scene_stay_in_the_approved_folders() {
        let d = std::fs::canonicalize(temp_dir("chat-roots")).unwrap();
        let js = d.join("scene.js");
        std::fs::write(&js, "export function render() {}").unwrap();
        let (mut s, item, _) = scene_session("export function render() {}");
        let set = |s: &mut Session, f: &dyn Fn(&mut Scene3d)| {
            if let Some(ItemKind::Scene3d(sc)) = Arc::make_mut(&mut s.project).items.get_mut(&ItemId(item)).map(|i| &mut i.kind) {
                f(sc);
            }
        };
        set(&mut s, &|sc| sc.assets_dir = d.to_string_lossy().into_owned());
        let reads = [("scene3d.check", json!({"item": item})), ("scene3d.check", json!({"item": item, "code": "export function render() {}"}))];
        for (cmd, p) in &reads {
            let err = s.execute(cmd, p.clone()).unwrap_err().to_string();
            assert!(err.contains("approved import folders"), "{cmd} {p}: {err}");
        }
        set(&mut s, &|sc| {
            sc.assets_dir = String::new();
            sc.source = SceneSource::File { path: js.to_string_lossy().into_owned() };
        });
        let err = s.execute("scene3d.check", json!({"item": item})).unwrap_err().to_string();
        assert!(err.contains("approved import folders"), "{err}");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Round 3 (re-review N2): a `wait: false` reload started in one project is dropped when another
    /// project opens; it never writes its controls (or an error) into the new project's scene with
    /// the same item id.
    #[test]
    fn a_background_reload_never_lands_on_the_next_project() {
        let code = "export const controls = { speed: 1 };\nexport function render() {}";
        let (mut s, item, _) = scene_session(code);
        assert!(s.execute("scene3d.reload", json!({"item": item, "wait": false})).unwrap()["job"].is_u64());
        s.execute("file.newProject", json!({"force": true})).unwrap();
        s.execute("file.newSequence", json!({"name": "S", "fps": 30.0, "width": 64, "height": 64})).unwrap();
        // different code: schemas learned by content (scene3d_controls::poll) do not apply to it
        let next = Scene3d::new(SceneSource::Embedded { code: format!("{code} // project B") }, String::new(), 64, 64, FrameRate::FPS_30, 60);
        let b = Arc::make_mut(&mut s.project).add_item("Scene", assembly_project::Label::Violet, ItemKind::Scene3d(Box::new(next)), None);
        assert_eq!(b.0, item, "the new project reuses the item id");
        s.drain_events();
        let t0 = std::time::Instant::now();
        while s.jobs.iter().any(|j| !j.progress.finished.load(std::sync::atomic::Ordering::Relaxed)) {
            assert!(t0.elapsed() < std::time::Duration::from_secs(90), "the reload never finished");
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        s.poll_persistence();
        assert!(s.scene3d_jobs.is_empty());
        assert!(scene(&s, item).controls_schema.is_null(), "{}", scene(&s, item).controls_schema);
        let toasts: Vec<String> =
            s.drain_events().into_iter().filter_map(|e| if let crate::Event::Toast { message, .. } = e { Some(message) } else { None }).collect();
        assert!(!toasts.iter().any(|m| m.contains("3D scene")), "{toasts:?}");
    }

    /// Round 3 (re-review: Chat preview card): a 3D scene change has no preview card, so the card
    /// never runs the change (a reload, a probe) or renders the changed clip on the UI thread.
    /// Round 4 (re-review B1): it answers Ok without frames, so Chat's previewFirst 3D actions get
    /// the plain confirm card ("Preview not available") instead of an error they cannot get past.
    #[test]
    fn scene_changes_have_no_preview_card() {
        let (s, item, _) = scene_session("export function render() {}");
        let p = json!({"item": item, "name": "speed", "value": 2});
        let r = crate::podcast_assistant::preview_command(&s, "scene3d.setControl", p, assembly_time::Tick::ZERO, 64, 64).unwrap();
        assert!(r["error"].as_str().is_some_and(|e| e.contains("no preview")), "{r}");
        assert!(r.get("before").is_none() && r.get("result").is_none(), "{r}");
    }

    /// Round 4 (re-review responsiveness #2): a background reload that finishes after the script
    /// changed (setCode, undo) does not write the old script's controls onto the new one.
    #[test]
    #[ignore = "needs the appa-scene-helper binary and a GPU"]
    fn a_background_reload_never_overwrites_a_newer_script() {
        use std::time::{Duration, Instant};
        // a few seconds of setup, so setCode lands while the reload runs
        let old = "export const controls = { speed: 1 };\nexport function setup() { let x = 0; for (let i = 0; i < 3e9; i++) x += i; globalThis.x = x; }\nexport function render() {}";
        let (mut s, item, _) = scene_session(old);
        assert!(s.execute("scene3d.reload", json!({"item": item, "wait": false})).unwrap()["job"].is_u64());
        s.execute("scene3d.setCode", json!({"item": item, "code": "export const controls = { color: '#ff0000' };\nexport function render() {}"})).unwrap();
        let t0 = Instant::now();
        while !s.scene3d_jobs.is_empty() {
            assert!(t0.elapsed() < Duration::from_secs(90), "the reload never finished");
            std::thread::sleep(Duration::from_millis(50));
            s.poll_persistence();
        }
        assert!(scene(&s, item).controls_schema.get("speed").is_none(), "{}", scene(&s, item).controls_schema);
    }

    /// V1 removed the 3D editing mode: object overrides, the outline and Edit 3D Scene are gone,
    /// and a keyframe needs a control.
    #[test]
    fn object_editing_commands_are_gone() {
        let (mut s, item, clip) = scene_session("export function render() {}");
        for (id, p) in [
            ("scene3d.setOverride", json!({"item": item, "object": "a", "property": "visible", "value": true})),
            ("scene3d.outline", json!({"item": item})),
            ("scene3d.openEditor", json!({"clip": clip})),
            ("scene3d.keyframe", json!({"item": item, "object": "a", "property": "visible", "frame": 3, "value": true})),
        ] {
            assert!(s.execute(id, p.clone()).is_err(), "{id} {p}");
        }
        assert!(scene_of(&s.project, ItemId(item)).unwrap().overrides.overrides.is_empty());
    }

    /// Regression (review finding 2): the app never waits on the helper. With `wait: false` the
    /// command returns at once (a script whose setup spins 3 s), and the controls land when
    /// `poll_persistence` (once per UI frame) sees the job finish.
    #[test]
    #[ignore = "needs the appa-scene-helper binary and a GPU"]
    fn reload_without_wait_returns_at_once_and_lands_on_poll() {
        use std::time::{Duration, Instant};
        // the helper's clock is frozen (deterministic), so spin on a count: a few seconds of setup
        let code = "export const controls = { speed: 1 };\nexport function setup() { let x = 0; for (let i = 0; i < 3e9; i++) x += i; globalThis.x = x; }\nexport function render() {}";
        let (mut s, item, _) = scene_session(code);
        let t0 = Instant::now();
        let r = s.execute("scene3d.reload", json!({"item": item, "wait": false})).unwrap();
        assert!(t0.elapsed() < Duration::from_millis(500), "blocked for {:?}", t0.elapsed());
        assert!(r["job"].is_u64(), "{r}");
        assert!(scene(&s, item).controls_schema.is_null());
        while scene(&s, item).controls_schema.is_null() {
            assert!(t0.elapsed() < Duration::from_secs(60), "the reload never landed");
            std::thread::sleep(Duration::from_millis(50));
            s.poll_persistence();
        }
        assert!(t0.elapsed() >= Duration::from_secs(1), "setup did spin: {:?}", t0.elapsed());
        assert!(scene(&s, item).controls_schema.get("speed").is_some(), "{}", scene(&s, item).controls_schema);
        assert!(s.scene3d_jobs.is_empty());
    }

    /// Regression (review finding 2): Help > 3D Scene Self-Test runs as a job and answers in a toast.
    #[test]
    fn self_test_without_wait_is_a_job_that_answers_in_a_toast() {
        let mut s = Session::default();
        let r = s.execute("scene3d.selfTest", json!({"wait": false})).unwrap();
        assert!(r["job"].is_u64(), "{r}");
        let t0 = std::time::Instant::now();
        while !s.scene3d_jobs.is_empty() {
            assert!(t0.elapsed() < std::time::Duration::from_secs(60), "the self-test never finished");
            std::thread::sleep(std::time::Duration::from_millis(50));
            s.poll_persistence();
        }
        let toasts: Vec<String> =
            s.drain_events().into_iter().filter_map(|e| if let crate::Event::Toast { message, .. } = e { Some(message) } else { None }).collect();
        assert!(toasts.iter().any(|m| m.starts_with("3D Scene Self-Test")), "{toasts:?}");
    }

    #[test]
    fn self_test_reports_instead_of_failing() {
        // Whatever this machine has (helper or not, GPU or not), the answer is a report.
        let r = Session::default().execute("scene3d.selfTest", serde_json::json!({})).unwrap();
        assert_eq!(r["protocol"], assembly_scene::PROTOCOL);
        assert_eq!(r["ok"].as_bool(), Some(r["error"].is_null()), "{r}");
    }
}
