//! Effect plug-ins for the editing engine: install, list, remove, and use them on clips.
//!
//! A plug-in is a sandboxed WebAssembly module (plug-in API v1, the motion engine's
//! `docs/plugins.md`): no imports (so no files, network or clock), a fuel budget per frame (a
//! runaway loop stops instead of hanging) and at most 1 GiB of memory. The motion engine's
//! `assembly-motion-plugin` crate runs it; this module makes it reachable from the editing half:
//!
//! * **Install folder:** `<data dir>/Plug-ins/` (macOS `~/Library/Application Support/Assembly Pro
//!   Engine/Plug-ins`; `ASSEMBLY_DATA_DIR` or `--data-dir` move it). Every `.wasm` there loads
//!   when the command line or the app starts ([`load_installed`]).
//! * **Commands:** `plugins.list`, `plugins.install {path}`, `plugins.remove {plugin}` (the
//!   command line's `assembly plugins …` runs them).
//! * **Use:** a loaded plug-in is a clip video effect (`effects.apply {"effect": <id or name>}`,
//!   params via `effects.setParam`, keyframes, saved by id) and a motion graphics effect
//!   (`effect.apply` inside `podcast.graphic.command`). A project that uses a plug-in which is
//!   not installed keeps the effect and renders it as no change; `plugins.list` names it under
//!   `missing`.
//!
//! A process can't unload a plug-in: removing or updating one takes effect the next time the
//! engine starts (every command line run is a fresh start).

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};

use serde_json::{Value, json};

use crate::commands::{CommandSpec, always, bad, str_p};
use crate::{Result, Session};

/// The install folder's name inside the data directory.
pub const FOLDER: &str = "Plug-ins";

/// `<data dir>/Plug-ins`.
pub fn folder_in(data_dir: &Path) -> PathBuf {
    data_dir.join(FOLDER)
}

/// The session's install folder (its data dir, else the per-user default).
pub fn folder(s: &Session) -> Option<PathBuf> {
    s.data_dir.clone().or_else(crate::autosave::default_data_dir).map(|d| folder_in(&d))
}

/// What happened to each file at start-up (and later installs), for `plugins.list`.
fn load_log() -> &'static Mutex<Vec<Value>> {
    static L: OnceLock<Mutex<Vec<Value>>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(Vec::new()))
}

fn log_entry(v: Value) {
    let mut l = load_log().lock().unwrap_or_else(PoisonError::into_inner);
    let file = v["file"].clone();
    l.retain(|e| e["file"] != file);
    l.push(v);
}

/// The effect error for a name that matches nothing, with the plug-in fix when it looks like one.
pub fn unknown_effect(name: &str) -> String {
    if assembly_project::effect::looks_like_plugin_id(name) {
        format!(
            "unknown effect `{name}`: it looks like a plug-in id, and no plug-in with that id is installed. Install it with `assembly plugins install <file.wasm>` (or exec plugins.install path=<file.wasm>); `assembly plugins` lists what is installed"
        )
    } else {
        format!("unknown effect `{name}` (exec effects.list lists every effect; `assembly plugins` lists installed plug-ins)")
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod runtime {
    pub use assembly_motion_effects::plugin::PluginManifest;
    use assembly_motion_effects::plugin::{PluginFrame, PluginParamKind, PluginParams};
    use assembly_project::effect::{PluginEffectSpec, PluginParamSpec};

    /// Runs a plug-in for a clip effect (installed with [`assembly_project::effect::set_plugin_renderer`]).
    fn render(id: &str, px: &mut [[f32; 4]], w: u32, h: u32, flat: &[f64], time: f64, scale: f64) -> std::result::Result<(), String> {
        let p = assembly_motion_effects::plugin::plugin(id).ok_or_else(|| format!("plug-in `{id}` is not loaded"))?;
        let m = p.manifest();
        if flat.len() != m.flat_len() || px.len() != (w as usize).saturating_mul(h as usize) {
            return Err(format!("plug-in `{id}`: parameter or frame size mismatch"));
        }
        let mut frame = PluginFrame { width: w, height: h, pixels: px, scale };
        let r = p.render(&mut frame, &PluginParams { manifest: m, flat }, time);
        if let Err(e) = &r {
            log::warn!("plug-in `{id}`: {e}");
        }
        r
    }

    fn clip_spec(m: &PluginManifest) -> PluginEffectSpec {
        let params = m
            .params
            .iter()
            .map(|p| {
                let k = match &p.kind {
                    PluginParamKind::Slider { default, min, max, slider_min, slider_max, decimals } => PluginParamSpec::Slider {
                        default: *default,
                        min: *min,
                        max: *max,
                        slider_min: slider_min.unwrap_or(*min),
                        slider_max: slider_max.unwrap_or(*max),
                        decimals: *decimals,
                    },
                    PluginParamKind::Angle { default } => PluginParamSpec::Angle { default: *default },
                    PluginParamKind::Checkbox { default } => PluginParamSpec::Checkbox { default: *default },
                    PluginParamKind::Popup { options, default } => PluginParamSpec::Popup { options: options.clone(), default: *default },
                    PluginParamKind::Point { default } => PluginParamSpec::Point { default: *default },
                    PluginParamKind::Color { default } => PluginParamSpec::Color { default: *default },
                };
                (p.id.clone(), p.name.clone(), k)
            })
            .collect();
        PluginEffectSpec { id: m.id.clone(), name: m.name.clone(), category: m.category.clone(), params }
    }

    /// Check a module and return its manifest, without registering anything.
    pub fn inspect(bytes: &[u8]) -> std::result::Result<PluginManifest, String> {
        let m = assembly_motion_plugin::inspect_wasm(bytes).map_err(|e| {
            // neither binary nor text: the module reader took it for WebAssembly text, and its parser error says nothing useful
            if bytes.starts_with(b"\0asm") || bytes.trim_ascii_start().starts_with(b"(") {
                e
            } else {
                "not a WebAssembly module: the file is empty or damaged (a .wasm file starts with `\\0asm`)".to_string()
            }
        })?;
        // `..`: a file name, not an id
        if m.id.chars().all(|c| c == '.') {
            return Err(format!("bad plug-in id `{}` (reverse-domain, e.g. `com.example.glow`)", m.id));
        }
        Ok(m)
    }

    /// Load a module: a motion graphics effect and a clip effect with the same id.
    pub fn register(bytes: &[u8], source: &str) -> std::result::Result<PluginManifest, String> {
        inspect(bytes)?;
        assembly_project::effect::set_plugin_renderer(render);
        let spec = assembly_motion_plugin::load_wasm(bytes, source)?;
        let m = assembly_motion_effects::plugin::plugin(spec.id).map(|p| p.manifest().clone()).ok_or("the plug-in did not register")?;
        assembly_project::effect::register_plugin_effect(&clip_spec(&m))?;
        Ok(m)
    }

    /// The loaded plug-in with this id.
    pub fn loaded(id: &str) -> Option<(PluginManifest, String)> {
        assembly_motion_effects::plugin::plugin(id).map(|p| (p.manifest().clone(), p.source()))
    }
}

#[cfg(target_arch = "wasm32")]
mod runtime {
    pub use assembly_motion_effects::plugin::PluginManifest;
    const NONE: &str = "effect plug-ins are not available in the web build";
    pub fn inspect(_: &[u8]) -> std::result::Result<PluginManifest, String> {
        Err(NONE.into())
    }
    pub fn register(_: &[u8], _: &str) -> std::result::Result<PluginManifest, String> {
        Err(NONE.into())
    }
    pub fn loaded(_: &str) -> Option<(PluginManifest, String)> {
        None
    }
}

/// The `.wasm` files in `dir`, sorted.
fn wasm_files(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|r| r.flatten().map(|e| e.path()).filter(|p| p.is_file() && p.extension().is_some_and(|x| x.eq_ignore_ascii_case("wasm"))).collect())
        .unwrap_or_default();
    v.sort();
    v
}

/// The most bytes one plug-in file may have.
const MAX_FILE: u64 = 64 << 20;

fn read(path: &Path) -> std::result::Result<Vec<u8>, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("{} is not a file", path.display()));
    }
    if meta.len() > MAX_FILE {
        return Err(format!("{} is {} MB; a plug-in may be at most 64 MB", path.display(), meta.len() >> 20));
    }
    std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))
}

/// Load every `.wasm` in `dir` (once per process and folder; later calls return the first
/// result). Failures are kept for `plugins.list`, never fatal.
pub fn load_installed(dir: &Path) -> Value {
    static DONE: OnceLock<Mutex<Vec<PathBuf>>> = OnceLock::new();
    let done = DONE.get_or_init(|| Mutex::new(Vec::new()));
    {
        let mut d = done.lock().unwrap_or_else(PoisonError::into_inner);
        if d.iter().any(|p| p == dir) {
            return json!({"folder": dir, "skipped": "already loaded"});
        }
        d.push(dir.to_path_buf());
    }
    let (mut loaded, mut errors) = (vec![], vec![]);
    for f in wasm_files(dir) {
        let src = f.to_string_lossy().to_string();
        match read(&f).and_then(|b| runtime::register(&b, &src)) {
            Ok(m) => {
                log_entry(json!({"file": src, "id": m.id}));
                loaded.push(json!(m.id));
            }
            Err(e) => {
                log_entry(json!({"file": src, "error": e}));
                errors.push(json!({"file": src, "error": e}));
            }
        }
    }
    json!({"folder": dir, "loaded": loaded, "errors": errors})
}

fn param_rows(m: &runtime::PluginManifest) -> Value {
    serde_json::to_value(&m.params).unwrap_or(Value::Null)
}

/// A plug-in's own text as shown: no control characters (a name could move the terminal's cursor or colour it),
/// at most `max` characters.
fn shown(text: &str, max: usize) -> String {
    let clean: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    crate::clip_text(&clean, max)
}

/// One plug-in's row: what it is, where it came from, its controls.
fn row(m: &runtime::PluginManifest, file: Option<&str>, loaded: bool) -> Value {
    json!({
        "id": m.id, "name": shown(&m.name, 80), "category": m.category, "version": shown(&m.version, 40), "author": shown(&m.author, 80),
        "description": m.description, "file": file, "loaded": loaded, "params": param_rows(m),
    })
}

/// `plugins.list`
fn list(s: &mut Session, _: &Value) -> Result<Value> {
    let dir = folder(s);
    let mut rows = vec![];
    let mut errors = vec![];
    let mut seen = std::collections::BTreeSet::new();
    if let Some(d) = &dir {
        for f in wasm_files(d) {
            let src = f.to_string_lossy().to_string();
            match read(&f).and_then(|b| runtime::inspect(&b)) {
                Ok(m) => {
                    let loaded = runtime::loaded(&m.id).is_some();
                    seen.insert(m.id.clone());
                    rows.push(row(&m, Some(&src), loaded));
                }
                Err(e) => errors.push(json!({"file": src, "error": e, "fix": "remove the file, or install a fixed build of the plug-in"})),
            }
        }
    }
    // loaded from somewhere else this run (plugins.install of a file outside the folder, effect.plugins.load)
    for d in assembly_project::effect::plugin_effect_defs() {
        if !seen.contains(d.id)
            && let Some((m, src)) = runtime::loaded(d.id)
        {
            rows.push(row(&m, Some(&src), true));
        }
    }
    // load failures at start-up the folder scan above does not show (e.g. a taken id)
    for e in load_log().lock().unwrap_or_else(PoisonError::into_inner).iter() {
        if let Some(err) = e.get("error")
            && !errors.iter().any(|x| x["file"] == e["file"])
        {
            errors.push(json!({"file": e["file"], "error": err}));
        }
    }
    // effects in the open project that name a plug-in which is not loaded
    let mut missing = std::collections::BTreeSet::new();
    for seq in s.project.sequences().filter_map(assembly_project::ProjectItem::as_sequence) {
        for t in seq.video_tracks.iter() {
            for it in &t.items {
                for e in &it.effects {
                    if e.def().is_none() && assembly_project::effect::looks_like_plugin_id(&e.effect) {
                        missing.insert(e.effect.clone());
                    }
                }
            }
        }
    }
    let n = rows.len();
    Ok(json!({
        "folder": dir,
        "api": assembly_motion_effects::plugin::PLUGIN_API_VERSION,
        "plugins": rows,
        "errors": errors,
        "missing": missing,
        "hint": if n == 0 {
            "no plug-ins installed: `assembly plugins install <file.wasm>`; make your own: the skill's make-a-plug-in page"
        } else {
            "use one on a clip: exec effects.apply clips=[<clip>] effect=<id>; its params are the `params` ids (effects.setParam)"
        },
    }))
}

/// `plugins.install {path, replace?}`
fn install(s: &mut Session, p: &Value) -> Result<Value> {
    let c = "plugins.install";
    let path = str_p(p, "path").ok_or_else(|| bad(c, "give `path`: the plug-in's .wasm file"))?;
    let src = Path::new(path);
    if !src.extension().is_some_and(|x| x.eq_ignore_ascii_case("wasm")) {
        return Err(bad(
            c,
            format!("{path} is not a .wasm file (a plug-in is a WebAssembly module: build it with `cargo build --release --target wasm32-unknown-unknown`)"),
        ));
    }
    let bytes = read(src).map_err(|e| bad(c, e))?;
    let m = runtime::inspect(&bytes).map_err(|e| bad(c, format!("{path} is not a working plug-in: {e}")))?;
    let dir = folder(s).ok_or_else(|| bad(c, "no data folder (set ASSEMBLY_DATA_DIR or pass --data-dir)"))?;
    std::fs::create_dir_all(&dir).map_err(|e| bad(c, format!("cannot make {}: {e}", dir.display())))?;
    let dest = dir.join(format!("{}.wasm", m.id));
    // another file in the folder already brings this id
    for f in wasm_files(&dir) {
        if f != dest && read(&f).ok().and_then(|b| runtime::inspect(&b).ok()).is_some_and(|o| o.id == m.id) {
            return Err(bad(c, format!("{} already installs `{}`; remove it first (assembly plugins remove {})", f.display(), m.id, m.id)));
        }
    }
    let same = std::fs::read(&dest).is_ok_and(|old| old == bytes);
    let updated = dest.exists() && !same;
    if !same {
        assembly_format::atomic_write(&dest, &bytes).map_err(|e| bad(c, format!("cannot write {}: {e}", dest.display())))?;
    }
    let dest_s = dest.to_string_lossy().to_string();
    let note = match runtime::loaded(&m.id) {
        Some(_) if updated => "updated; this running engine keeps the old version until it restarts (the next command line run uses the new one)",
        Some(_) => "already installed and loaded",
        None => match runtime::register(&bytes, &dest_s) {
            Ok(_) => {
                log_entry(json!({"file": dest_s, "id": m.id}));
                if updated { "updated and loaded" } else { "installed and loaded" }
            }
            Err(e) => return Err(bad(c, format!("copied to {dest_s} but it did not load: {e}"))),
        },
    };
    Ok(json!({
        "installed": row(&m, Some(&dest_s), runtime::loaded(&m.id).is_some()),
        "note": note,
        "use": format!("exec effects.apply clips=[<clip>] effect={}", m.id),
    }))
}

/// `plugins.remove {plugin}`: by id, name or file name.
fn remove(s: &mut Session, p: &Value) -> Result<Value> {
    let c = "plugins.remove";
    let want = str_p(p, "plugin").or_else(|| str_p(p, "id")).ok_or_else(|| bad(c, "give `plugin`: its id or name (assembly plugins lists them)"))?;
    let dir = folder(s).ok_or_else(|| bad(c, "no data folder (set ASSEMBLY_DATA_DIR or pass --data-dir)"))?;
    let w = want.to_ascii_lowercase();
    let mut have = vec![];
    for f in wasm_files(&dir) {
        let m = read(&f).ok().and_then(|b| runtime::inspect(&b).ok());
        let stem = f.file_stem().map(|x| x.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        let hit = stem == w || m.as_ref().is_some_and(|m| m.id.to_ascii_lowercase() == w || m.name.to_ascii_lowercase() == w);
        if hit {
            std::fs::remove_file(&f).map_err(|e| bad(c, format!("cannot remove {}: {e}", f.display())))?;
            let id = m.map(|m| m.id).unwrap_or(stem);
            return Ok(json!({
                "removed": id, "file": f,
                "note": "projects that use it keep the effect; it renders as no change until the plug-in is installed again. A running app keeps it loaded until it restarts.",
            }));
        }
        have.push(m.map(|m| m.id).unwrap_or(stem));
    }
    Err(bad(
        c,
        if have.is_empty() {
            format!("no plug-in `{want}`: nothing is installed in {}", dir.display())
        } else {
            format!("no plug-in `{want}` in {}; installed: {}", dir.display(), have.join(", "))
        },
    ))
}

pub fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: "plugins.list",
            label: "List Effect Plug-ins",
            menu: &[],
            shortcut: None,
            params: r#"{} (installed effect plug-ins: folder, each plug-in's id, name, version, file, loaded, params [{id,name,type,default,min,max}]; errors with a fix; missing = plug-in effects the open project uses that are not installed)"#,
            enabled: always,
            run: list,
            journal: false,
        },
        CommandSpec {
            id: "plugins.install",
            label: "Install Effect Plug-in",
            menu: &[],
            shortcut: None,
            params: r#"{"path":"plugin.wasm" (checks it, copies it into the Plug-ins folder as <id>.wasm and loads it; installing a new build of the same id updates it)}"#,
            enabled: always,
            run: install,
            journal: false,
        },
        CommandSpec {
            id: "plugins.remove",
            label: "Remove Effect Plug-in",
            menu: &[],
            shortcut: None,
            params: r#"{"plugin":"id|name" (deletes it from the Plug-ins folder; projects keep the effect, which renders as no change until it is installed again)}"#,
            enabled: always,
            run: remove,
            journal: false,
        },
    ]
}
