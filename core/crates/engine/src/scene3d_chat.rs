//! Chat and MCP side of 3D scene clips (docs/scene3d.md, chat lane):
//! - `scene3d.guide`: the AI-facing guide (`scene3d_guide.md`, the clip contract condensed, the
//!   engine-first rule) and the bundled templates (turntable, fly-through);
//! - `scene3d.check`: runs a script, or a clip's script, in the scene helper for a few frames and
//!   returns the first failure plus the script, so the AI can patch it;
//! - `scene3d.setCode`: saves a patched script into the scene (one Undo).
//!
//! A 3D clip is sealed code: the user changes it by asking Chat, which rewrites the script. (The
//! editable 3D editor and its validator are V2; code on the `archive/editable-3d-20261114` tag.)
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use assembly_project::{ItemId, ItemKind, Scene3d, SceneControl, SceneSource};
use assembly_scene::{HelperConfig, SceneError, SceneHelper, SceneLoad};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, always, bad, clip_p, item_p, str_p, u64_p};
use crate::{EngineError, Result, Session};

const GUIDE: &str = include_str!("scene3d_guide.md");
/// (name, what it is, script). Step 1's contract examples (original work, see ATTRIBUTION.md).
/// No extruded text or logos in V1 (clips/logo-text.js stays a script-engine contract fixture only).
const TEMPLATES: [(&str, &str, &str); 2] = [
    (
        "turntable",
        "Product turntable: a glTF/GLB model from the assets folder spins in front of a fixed camera. Controls: model, turns, height, light.",
        include_str!("../../script-engine/clips/turntable.js"),
    ),
    (
        "flythrough",
        "Camera fly-through: the camera travels a smooth path through a field of glowing rings. Controls: rings, color, roll, lookAhead.",
        include_str!("../../script-engine/clips/flythrough.js"),
    ),
];
const MAX_CODE: usize = 512 * 1024;
/// Long side of the frames a check renders: big enough to run the real scene, cheap to read back.
const CHECK_SIDE: u32 = 256;

pub(crate) fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: "scene3d.guide",
            label: "3D Scene Guide",
            menu: &[],
            shortcut: None,
            params: r#"{"template":"turntable"|"flythrough"?} -> {guide, templates} or {name, about, code, assets?}; read-only. How to write a 3D clip in Three.js (the user changes it by asking you), and when not to (flat graphics use motion graphics)"#,
            enabled: always,
            run: guide,
            journal: false,
        },
        CommandSpec {
            id: "scene3d.check",
            label: "Check 3D Scene Script",
            menu: &[],
            shortcut: None,
            params: r#"{"code":str? (a script to test),"item":id? | "clip":id? (a 3D scene; with code: test the fix with the clip's settings),"frame":u32? (default: first, middle, last),"frames":u32? (length when testing code alone, 150),"assets":path?} -> {ok, error?, frame?, time?, code? (the clip's script, when checking a code clip without code: read it before scene3d.setCode), controls, warnings}; read-only"#,
            enabled: always,
            run: check,
            journal: false,
        },
        CommandSpec {
            id: "scene3d.setCode",
            label: "Edit 3D Scene Script",
            menu: &[],
            shortcut: None,
            params: r#"{"item":id (a 3D scene) | "clip":id,"code":str (the whole fixed script; check it first with scene3d.check)} -> {item}"#,
            enabled: always,
            run: |s, p| crate::scene3d::with_item(s, p, set_code),
            journal: true,
        },
    ]
}

fn guide(_: &mut Session, p: &Value) -> Result<Value> {
    let Some(name) = str_p(p, "template") else {
        let templates: Vec<Value> = TEMPLATES.iter().map(|(name, about, _)| json!({"name":name,"about":about})).collect();
        return Ok(json!({"guide":GUIDE,"templates":templates}));
    };
    let (code, assets) = example("scene3d.guide", name)?;
    let about = TEMPLATES.iter().find(|t| t.0 == name).map(|t| t.1);
    Ok(json!({"name":name,"about":about,"code":code,"assets":assets}))
}

/// A bundled template's script, with its assets folder (the turntable's Avocado.glb ships in the
/// helper's vendor/assets). Used by `scene3d.guide`, `scene3d.add` and `compose3d.addSceneLayer`.
pub(crate) fn example(cmd: &str, name: &str) -> Result<(&'static str, Option<String>)> {
    let (name, _, code) =
        TEMPLATES.iter().find(|t| t.0 == name).ok_or_else(|| bad(cmd, format!("no example scene `{name}` (examples: turntable, flythrough)")))?;
    let assets = assembly_scene::vendor_dir(&assembly_scene::helper_exe().unwrap_or_default()).join("assets");
    // Canonical: scene3d.check refuses `..` (the dev build's vendor path has one).
    let assets = std::fs::canonicalize(assets).ok().filter(|d| *name == "turntable" && d.is_dir()).map(|d| d.display().to_string());
    Ok((code, assets))
}

fn scene_of(s: &Session, p: &Value, cmd: &str) -> Result<Option<(ItemId, Scene3d)>> {
    let item = match (item_p(p, "item"), clip_p(p, "clip")) {
        (Some(i), _) => i,
        (None, Some(c)) => {
            s.active_sequence().and_then(|q| q.find_item(c)).map(|(_, it)| it.item).ok_or_else(|| bad(cmd, "no such clip on the active sequence"))?
        }
        (None, None) => return Ok(None),
    };
    match s.project.item(item).map(|it| &it.kind) {
        Some(ItemKind::Scene3d(sc)) => Ok(Some((item, (**sc).clone()))),
        Some(_) => Err(bad(cmd, "that item is not a 3D scene")),
        None => Err(bad(cmd, "no such item")),
    }
}

pub(crate) fn code_p<'a>(p: &'a Value, cmd: &str) -> Result<Option<&'a str>> {
    match str_p(p, "code") {
        Some(c) if c.trim().is_empty() || c.len() > MAX_CODE => Err(bad(cmd, "code must be a non-empty script up to 512 KiB")),
        c => Ok(c),
    }
}

fn script_text(sc: &Scene3d) -> Result<String> {
    match &sc.source {
        SceneSource::Embedded { code } => Ok(code.clone()),
        SceneSource::Structured(_) => Err(EngineError::Other(assembly_project::REMOVED_EDITABLE_3D.into())),
        SceneSource::File { path } => {
            // a device or FIFO never reaches the read (it could hang or never end); the cap holds even if the file grows
            if !std::path::Path::new(path).is_file() {
                return Err(EngineError::Other(format!("the scene script {path} is not a file")));
            }
            let mut text = String::new();
            std::fs::File::open(path)
                .and_then(|f| std::io::Read::read_to_string(&mut std::io::Read::take(f, MAX_CODE as u64 + 1), &mut text))
                .map_err(|e| EngineError::Other(format!("could not read the scene script {path}: {e}")))?;
            if text.len() > MAX_CODE {
                return Err(EngineError::Other(format!("{path} is larger than 512 KiB")));
            }
            Ok(text)
        }
    }
}

/// Control values a new script can still take. A name that does not occur in the code cannot be one of
/// its controls, and the helper rejects unknown controls.
/// ponytail: a substring test, not a parse; a name that occurs but is no longer declared still fails the
/// check with "unknown control", which tells the AI what to fix.
pub(crate) fn kept_controls(controls: &std::collections::BTreeMap<String, SceneControl>, code: &str) -> std::collections::BTreeMap<String, SceneControl> {
    controls.iter().filter(|(name, _)| code.contains(name.as_str())).map(|(n, c)| (n.clone(), c.clone())).collect()
}

/// A fresh folder for one check, removed when dropped.
struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn time_label(frame: u32, fps: u32) -> String {
    let secs = frame / fps.max(1);
    format!("{}:{:02}", secs / 60, secs % 60)
}

fn check(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "scene3d.check";
    let new_code = code_p(p, CMD)?;
    let scene = scene_of(s, p, CMD)?;
    let (code, settings) = match (&scene, new_code) {
        (Some((_, sc)), Some(c)) => (c.to_string(), sc.clone()),
        (Some((_, sc)), None) => {
            // A project file is hostile: validate its script path before reading it (e.g. /dev/zero, a FIFO).
            sc.check().map_err(|e| bad(CMD, e))?;
            crate::scene3d::chat_may_read(s, sc, CMD)?;
            let code = script_text(sc)?;
            (code, sc.clone())
        }
        (None, Some(c)) => {
            let frames = u64_p(p, "frames").map_or(150, |f| f.clamp(1, 100_000) as u32);
            // Chat may call this: the folder the script can read must be an approved import folder.
            let assets = match str_p(p, "assets").filter(|a| !a.is_empty()) {
                Some(a) => {
                    let d = crate::media_import::resolve_any(a, &crate::scene3d::chat_roots(s)).map_err(|e| bad(CMD, e))?;
                    if !d.is_dir() {
                        return Err(bad(CMD, format!("assets {a} is not a folder")));
                    }
                    d.to_string_lossy().into_owned()
                }
                None => String::new(),
            };
            (c.to_string(), Scene3d::new(SceneSource::Embedded { code: String::new() }, assets, 1920, 1080, assembly_time::FrameRate::FPS_30, frames))
        }
        (None, None) => return Err(bad(CMD, "pass code, item or clip")),
    };
    settings.check().map_err(|e| bad(CMD, e))?;
    if scene.is_some() {
        crate::scene3d::chat_may_read(s, &settings, CMD)?;
    }
    let controls = kept_controls(&settings.controls, &code);
    // ponytail: constant control values only; keyframed controls are checked at their base value.
    let controls_json =
        serde_json::to_string(&controls.iter().map(|(n, c)| (n.clone(), c.value.clone())).collect::<serde_json::Map<_, _>>()).unwrap_or_else(|_| "{}".into());
    let fps = settings.rate.as_f64().round().clamp(1.0, 1000.0) as u32;
    let last = settings.duration_frames.saturating_sub(1);
    let mut frames = match u64_p(p, "frame") {
        Some(f) => vec![f.min(u64::from(last)) as u32],
        None => vec![0, last / 2, last],
    };
    frames.dedup();
    let scale = f64::from(CHECK_SIDE) / f64::from(settings.width.max(settings.height));
    let (w, h) = (((f64::from(settings.width) * scale).round() as u32).max(16), ((f64::from(settings.height) * scale).round() as u32).max(16));

    static N: AtomicU64 = AtomicU64::new(0);
    let dir = Scratch(std::env::temp_dir().join(format!("appa-scene-check-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed))));
    let script = dir.0.join("scene.js");
    std::fs::create_dir_all(&dir.0)
        .and_then(|()| std::fs::write(&script, &code))
        .map_err(|e| EngineError::Other(format!("could not write the script to test: {e}")))?;
    let cfg = HelperConfig::locate().map_err(|e| EngineError::Other(format!("3D scenes cannot run in this build: {e}")))?;
    let vendor = assembly_scene::vendor_dir(&cfg.exe);
    let assets = if settings.assets_dir.is_empty() { dir.0.clone() } else { PathBuf::from(&settings.assets_dir) };
    let mut helper = SceneHelper::start(cfg).map_err(|e| EngineError::Other(e.to_string()))?;
    let load = SceneLoad {
        script,
        assets_dir: assets,
        vendor_dir: vendor,
        controls_json,
        fps,
        duration_frames: settings.duration_frames,
        seed: settings.seed,
        width: w,
        height: h,
        frame_limit_ms: 2000,
        setup_limit_ms: 30_000,
        overrides: Some(settings.overrides.clone()),
        videos: Vec::new(),
        page: None,
    };
    let mut failure = None;
    let mut warnings = Vec::new();
    let mut schema = Value::Null;
    match helper.load(load) {
        Err(SceneError::Script(msg)) => failure = Some((msg, None)),
        Err(e) => return Err(EngineError::Other(e.to_string())),
        Ok(()) => {
            schema = helper.controls_schema().and_then(|t| serde_json::from_str(t).ok()).unwrap_or(Value::Null);
            for &n in &frames {
                match helper.frame(n, w, h) {
                    Err(SceneError::Script(msg)) => {
                        failure = Some((msg, Some(n)));
                        break;
                    }
                    Err(e) => return Err(EngineError::Other(e.to_string())),
                    Ok(f) if f.rgba.chunks_exact(4).all(|px| px.get(3) == Some(&0)) => {
                        warnings.push(format!("frame {n} is empty (fully transparent): is the camera looking at the objects, and are they lit?"));
                    }
                    Ok(_) => {}
                }
            }
        }
    }
    helper.stop();
    let mut out = json!({"ok":failure.is_none(),"checked":frames,"controls":schema,"warnings":warnings});
    // The clip's own script when no new code was given, so Chat can edit a working scene too (the
    // caller has its own code otherwise).
    if new_code.is_none() {
        out["code"] = json!(code);
    }
    if let Some((msg, frame)) = failure {
        out["error"] = json!(msg);
        if let Some(n) = frame {
            out["frame"] = json!(n);
            out["time"] = json!(time_label(n, fps));
        }
        out["next"] = json!(match &scene {
            Some((item, _)) => format!("fix the script, test it with scene3d.check {{\"item\":{},\"code\":...}}, then save it with scene3d.setCode", item.0),
            None => "fix the script and run scene3d.check again".into(),
        });
    }
    Ok(out)
}

fn set_code(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "scene3d.setCode";
    let item = item_p(p, "item").ok_or_else(|| bad(CMD, "need `item` (a 3D scene)"))?;
    let code = code_p(p, CMD)?.ok_or_else(|| bad(CMD, "need `code` (the whole script)"))?.to_string();
    let sc = s.edit("Edit 3D Scene Script", move |pr, _| {
        let Some(ItemKind::Scene3d(sc)) = pr.item_mut(item).map(|it| &mut it.kind) else {
            return Err(bad(CMD, "that item is not a 3D scene"));
        };
        if let SceneSource::Structured(_) = sc.source {
            return Err(bad(CMD, assembly_project::REMOVED_EDITABLE_3D));
        }
        sc.controls = kept_controls(&sc.controls, &code);
        // Unknown until the new script loads (background load below, or the clip's render).
        sc.controls_schema = Value::Null;
        sc.source = SceneSource::Embedded { code };
        Ok((**sc).clone())
    })?;
    crate::scene3d::load_schema_in_background(sc);
    Ok(json!({"item":item.0}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_scene(s: &mut Session) -> ItemId {
        let mut sc =
            Scene3d::new(SceneSource::Embedded { code: "export function render() {}".into() }, String::new(), 64, 64, assembly_time::FrameRate::FPS_30, 30);
        sc.controls.insert("speed".into(), SceneControl { value: 2.into(), keys: Vec::new(), ease: Default::default() });
        sc.controls.insert("gone".into(), SceneControl { value: 1.into(), keys: Vec::new(), ease: Default::default() });
        s.edit("add", |pr, _| Ok(pr.add_item("Scene", assembly_project::Label::Violet, ItemKind::Scene3d(Box::new(sc)), None))).unwrap()
    }

    #[test]
    fn guide_lists_code_templates_that_add_as_clips() {
        let mut s = Session::default();
        let g = s.execute("scene3d.guide", json!({})).unwrap();
        let guide = g["guide"].as_str().unwrap();
        assert!(guide.contains("motion graphics") && guide.contains("asking you"), "{guide}");
        assert_eq!(g["templates"].as_array().unwrap().len(), 2);
        for (name, _, code) in TEMPLATES {
            let t = s.execute("scene3d.guide", json!({"template":name})).unwrap();
            assert_eq!(t["code"], code, "{name}");
            let made = s.execute("scene3d.add", json!({"code": t["code"]})).unwrap();
            assert!(made["item"].is_u64(), "{name}");
        }
        assert!(s.execute("scene3d.guide", json!({"template":"nope"})).is_err());
    }

    /// The editable 3D commands and the validator are gone (V2).
    #[test]
    fn editable_3d_commands_are_gone() {
        let ids: Vec<&str> = crate::commands::command_specs().iter().map(|c| c.id).collect();
        for id in
            ["scene3d.validate", "scene3d.obj.add", "scene3d.key.insert", "scene3d.convert", "scene3d.openEditor", "scene3d.setOverride", "scene3d.outline"]
        {
            assert!(!ids.contains(&id), "{id}");
        }
        let specs = crate::commands::command_specs();
        assert!(specs.iter().filter(|c| c.id.starts_with("scene3d.") || c.id.starts_with("compose3d.")).all(|c| !c.params.contains("structured")));
    }

    #[test]
    fn set_code_replaces_the_script_in_one_undo_and_drops_stale_controls() {
        let mut s = Session::default();
        let item = with_scene(&mut s);
        let code = "export const controls = { speed: 1 };\nexport function render() {}";
        s.execute("scene3d.setCode", json!({"item":item.0,"code":code})).unwrap();
        let Some(ItemKind::Scene3d(sc)) = s.project.item(item).map(|i| &i.kind) else { panic!("scene") };
        assert_eq!(sc.source, SceneSource::Embedded { code: code.into() });
        assert_eq!(sc.controls.keys().collect::<Vec<_>>(), ["speed"]);
        s.execute("edit.undo", json!({})).unwrap();
        let Some(ItemKind::Scene3d(sc)) = s.project.item(item).map(|i| &i.kind) else { panic!("scene") };
        assert_eq!(sc.controls.len(), 2);
        assert!(s.execute("scene3d.setCode", json!({"item":item.0,"code":"  "})).is_err());
        assert!(s.execute("scene3d.setCode", json!({"item":999_999,"code":code})).is_err());
        // A scene from the removed 3D editor keeps its data (setCode refuses to overwrite it).
        let old: Scene3d = serde_json::from_value(json!({"version": 2, "source": {"structured": {"version": 1}}, "assets_dir": "", "width": 64, "height": 64,
            "rate": assembly_time::FrameRate::FPS_30, "duration_frames": 30, "seed": 0}))
        .unwrap();
        let st = s.edit("add", |pr, _| Ok(pr.add_item("Old", assembly_project::Label::Violet, ItemKind::Scene3d(Box::new(old)), None))).unwrap();
        let e = s.execute("scene3d.setCode", json!({"item":st.0,"code":code})).unwrap_err().to_string();
        assert!(e.contains("editable 3D editor"), "{e}");
    }

    #[test]
    fn check_rejects_bad_calls_without_running_anything() {
        let mut s = Session::default();
        assert!(s.execute("scene3d.check", json!({})).is_err());
        assert!(s.execute("scene3d.check", json!({"item":999_999})).is_err());
        assert!(s.execute("scene3d.check", json!({"code":"x".repeat(MAX_CODE + 1)})).is_err());
    }

    /// Round 4 (re-review blocker): `check {item}` on a hostile project's File script validates the
    /// path before reading it. A FIFO used to hang the reader forever and /dev/zero to grow memory
    /// until the app aborted.
    #[cfg(unix)]
    #[test]
    fn check_never_reads_a_file_script_before_validating_it() {
        let dir = std::env::temp_dir().join(format!("appa-check-fifo-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fifo = dir.join("scene.js");
        let _ = std::fs::remove_file(&fifo);
        assert!(std::process::Command::new("mkfifo").arg(&fifo).status().unwrap().success());
        let (tx, rx) = std::sync::mpsc::channel();
        let paths = [fifo.to_string_lossy().into_owned(), "/dev/zero".into()];
        std::thread::spawn(move || {
            for path in paths {
                let mut s = Session::default();
                let sc = Scene3d::new(SceneSource::File { path: path.clone() }, String::new(), 64, 64, assembly_time::FrameRate::FPS_30, 30);
                let item = s.edit("add", |pr, _| Ok(pr.add_item("Scene", assembly_project::Label::Violet, ItemKind::Scene3d(Box::new(sc)), None))).unwrap();
                let _ = tx.send((path, s.execute("scene3d.check", json!({"item":item.0})).map_err(|e| e.to_string())));
            }
        });
        for _ in 0..2 {
            let (path, r) = rx.recv_timeout(std::time::Duration::from_secs(10)).expect("scene3d.check hung reading the script");
            assert!(r.is_err(), "{path}: {r:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Review finding 3: a prompt-injected Chat must not point the sandbox at the home folder (or any
    /// folder outside the approved import folders) and read files back through the error text.
    #[test]
    fn check_refuses_assets_outside_the_approved_folders() {
        let mut s = Session::default();
        let home = std::env::var("HOME").unwrap_or_else(|_| "/Users/someone".into());
        let steal = "export async function setup(ctx) { const t = await ctx.api.assets.read('.ssh/id_rsa'); throw new Error(t); }\nexport function render() {}";
        let outside = std::env::temp_dir().join(format!("appa-check-outside-{}", std::process::id()));
        std::fs::create_dir_all(&outside).unwrap();
        for assets in [home.clone(), "/".into(), outside.to_string_lossy().into_owned(), format!("{}/../..", outside.display())] {
            let err = s.execute("scene3d.check", json!({"code":steal,"assets":assets})).unwrap_err().to_string();
            assert!(err.contains("approved import folders") || err.contains("`..` is not allowed"), "{assets}: {err}");
        }
        let _ = std::fs::remove_dir_all(&outside);
    }

    /// Through the real helper: `APPA_SCENE_HELPER=<path> cargo test -p assembly-engine --lib scene3d_chat -- --ignored`.
    #[test]
    #[ignore = "needs the appa-scene-helper binary and a GPU"]
    fn check_reports_a_failed_frame_with_the_script_and_passes_the_fix() {
        let mut s = Session::default();
        let broken = "import * as THREE from 'three';\nlet r, sc, cam;\nexport async function setup(ctx) { r = new THREE.WebGPURenderer({ canvas: ctx.canvas }); await r.init(); sc = new THREE.Scene(); cam = new THREE.PerspectiveCamera(40, ctx.aspect, 0.1, 10); }\nexport function render(frame) { if (frame > 10) null.x = 1; r.render(sc, cam); }";
        let item = s
            .edit("add", |pr, _| {
                let sc = Scene3d::new(SceneSource::Embedded { code: broken.into() }, String::new(), 320, 180, assembly_time::FrameRate::FPS_30, 30);
                Ok(pr.add_item("Scene", assembly_project::Label::Violet, ItemKind::Scene3d(Box::new(sc)), None))
            })
            .unwrap();
        let out = s.execute("scene3d.check", json!({"item":item.0})).unwrap();
        assert_eq!(out["ok"], false, "{out}");
        assert!(out["error"].as_str().unwrap().starts_with("failed at frame 14"), "{out}");
        assert_eq!(out["time"], "0:00");
        assert_eq!(out["code"], broken);
        let fixed = broken.replace("if (frame > 10) null.x = 1; ", "");
        let out = s.execute("scene3d.check", json!({"item":item.0,"code":fixed})).unwrap();
        assert_eq!(out["ok"], true, "{out}");
        assert!(out["warnings"].as_array().unwrap().len() == 3, "an empty scene draws nothing: {out}");
        // a working clip checked without code hands back its script, so Chat can edit it
        s.execute("scene3d.setCode", json!({"item":item.0,"code":fixed})).unwrap();
        let out = s.execute("scene3d.check", json!({"item":item.0})).unwrap();
        assert_eq!((out["ok"].clone(), out["code"].clone()), (json!(true), json!(fixed)), "{out}");
        for (name, _, _) in TEMPLATES {
            let t = s.execute("scene3d.guide", json!({"template":name})).unwrap();
            let assets = t["assets"].as_str().unwrap_or_default().to_string();
            let out = s.execute("scene3d.check", json!({"code":t["code"],"assets":assets})).unwrap();
            assert_eq!(out["ok"], true, "{name}: {out}");
        }
    }
}
