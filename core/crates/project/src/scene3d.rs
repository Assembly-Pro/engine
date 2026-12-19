//! 3D scene clips (`ItemKind::Scene3d`): a Three.js script rendered by the scene helper
//! (`assembly-scene`). The project item is the scene "media"; track items reference it like any
//! other clip, and its keyframes are in scene frames (media time), so trims never move them.
//!
//! Time: scene keyframes are scene frame indices (`u32`, exact at [`Scene3d::rate`]); scene frame
//! `n` is media time `rate.tick_of(n)`. The override keys come from Step 1's wire format and use
//! the same unit, so controls and overrides share one clock.
//!
//! Versioning: [`Scene3d::version`] is this struct's own shape version (bump it and migrate in
//! `assembly-format` when the shape changes incompatibly); added fields use `serde(default)`.
//! - v1 (Step 2): code scenes (`File` / `Embedded` script).
//! - v2 (3D editor, project schema v20): added [`SceneSource::Structured`], editable scene data.
//!   v1 scenes migrate unchanged except for the version number. The editable 3D editor was taken
//!   out for V1 (it is V2; code on the `archive/editable-3d-20261114` tag): structured scenes in
//!   old projects are kept as opaque data and play as a placeholder (see [`REMOVED_EDITABLE_3D`]).

use std::collections::BTreeMap;

use assembly_scene::{Ease, Overrides};
use assembly_time::{FrameRate, Tick};
use serde::{Deserialize, Serialize};

/// Current [`Scene3d::version`].
pub const SCENE3D_VERSION: u32 = 2;

/// Largest scene side in pixels (mirrors the helper's limit).
pub const SCENE3D_MAX_SIDE: u32 = assembly_scene::helper::MAX_SIDE;
/// Longest 3D clip in scene frames (Chat's `scene3d_chat` cap too): a hostile length used to
/// reach the dope sheet's ruler (millions of ticks) and abort the app.
pub const SCENE3D_MAX_FRAMES: u32 = 100_000;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Scene3d {
    pub version: u32,
    pub source: SceneSource,
    /// The only folder the script may load assets from (absolute path; empty = none).
    pub assets_dir: String,
    /// Render width in pixels (the scene's own frame; the clip is scaled into the sequence like
    /// footage), 1..=[`SCENE3D_MAX_SIDE`]. A reader clamps a value outside that range into it
    /// instead of refusing the file, so nothing downstream sizes a frame from a hostile value.
    #[serde(deserialize_with = "side")]
    #[cfg_attr(feature = "schema", schemars(range(min = 1, max = SCENE3D_MAX_SIDE)))]
    pub width: u32,
    /// Render height in pixels; same range and read-time clamp as `width`.
    #[serde(deserialize_with = "side")]
    #[cfg_attr(feature = "schema", schemars(range(min = 1, max = SCENE3D_MAX_SIDE)))]
    pub height: u32,
    pub rate: FrameRate,
    /// Clip length in scene frames (the contract's `ctx.durationFrames`), 1..=[`SCENE3D_MAX_FRAMES`].
    /// A reader clamps a value outside that range into it, like the size.
    #[serde(deserialize_with = "frames")]
    #[cfg_attr(feature = "schema", schemars(range(min = 1, max = SCENE3D_MAX_FRAMES)))]
    pub duration_frames: u32,
    /// Seed for the script's `Math.random`.
    pub seed: u32,
    /// The script's declared controls as last reported by the helper (name -> spec, see
    /// `CLIP-CONTRACT.md`), so the inspector works without a running helper. Null = unknown.
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub controls_schema: serde_json::Value,
    /// Control values set by the user (name -> value); unset controls use the script default.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub controls: BTreeMap<String, SceneControl>,
    /// Scene property overrides from the 3D editing mode (keyed by outline object id).
    #[serde(default, skip_serializing_if = "overrides_empty")]
    pub overrides: Overrides,
}

/// Where the script comes from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum SceneSource {
    /// A `.js` module on disk (absolute path).
    File { path: String },
    /// Script text kept in the project (e.g. written by Chat); written to a cache file to load.
    Embedded { code: String },
    /// Editable scene data from the removed 3D editor (v2, JSON `{"structured": {...}}`), kept
    /// untouched so old projects open and save without losing it. It never renders: [`Scene3d::check`]
    /// refuses it with [`REMOVED_EDITABLE_3D`], so preview and export show the failure placeholder.
    Structured(Box<serde_json::Value>),
}

/// Why a scene made with the removed 3D editor does not play (placeholder text and open toast).
pub const REMOVED_EDITABLE_3D: &str =
    "this 3D scene was made with the editable 3D editor, which is not in this version; it is kept in the project but shows a placeholder";

/// v1 -> v2 on a raw `Scene3d` JSON object (the project format's v19 -> v20 step): code scenes
/// keep every field; only `version` changes. Anything that is not a v1 scene is left alone.
pub fn migrate_v1_to_v2(scene: &mut serde_json::Value) {
    if let Some(o) = scene.as_object_mut()
        && o.get("version").and_then(serde_json::Value::as_u64) == Some(1)
    {
        o.insert("version".into(), serde_json::Value::from(2));
    }
}

/// One control's value: a constant, or keyframes in scene frames (strictly increasing).
/// Values are JSON as the script sees them (number, `"#rrggbb"`, `[x, y(, z)]`, bool, string).
/// Interpolation follows `CLIP-CONTRACT.md`: number/color/point interpolate with `ease`; toggle,
/// choice and text hold. Before the first key the first value holds, after the last the last.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct SceneControl {
    pub value: serde_json::Value,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<(u32, serde_json::Value)>,
    #[serde(default, skip_serializing_if = "is_linear")]
    pub ease: Ease,
}

fn frames<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    Ok(u32::deserialize(d)?.clamp(1, SCENE3D_MAX_FRAMES))
}

fn side<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    Ok(u32::deserialize(d)?.clamp(1, SCENE3D_MAX_SIDE))
}

fn overrides_empty(o: &Overrides) -> bool {
    o.overrides.is_empty()
}
fn is_linear(e: &Ease) -> bool {
    *e == Ease::Linear
}

/// The scene can read every file under its assets folder (`api.assets.read`, textures, fonts), and a
/// project file is hostile input: the folder must be absolute, with no `..`, and not the disk root,
/// a top-level folder, the home folder (or above it), the home Library, a hidden folder in home or
/// a system folder. Links are followed when the folder exists.
/// ponytail: a denylist; Chat paths must also be inside the approved import folders (engine
/// `scene3d`), which the document model cannot see.
fn check_assets_dir(dir: &str) -> Result<(), String> {
    check_path(dir, "assets folder")
}

/// The denylist of [`check_assets_dir`] for `dir` (a folder or, for a script, a file), named `what`.
fn check_path(dir: &str, what: &str) -> Result<(), String> {
    use std::path::{Component, Path};
    if dir.is_empty() {
        return Ok(());
    }
    let refuse = || Err(format!("3D scene {what} {dir:?} is not allowed: use a folder of its own, such as one next to the project"));
    let raw = Path::new(dir);
    if !raw.is_absolute() || dir.contains('\0') || raw.components().any(|c| c == Component::ParentDir) {
        return refuse();
    }
    // Windows ignores case and canonicalize returns `\\?\C:\...`: compare folded spellings there.
    let fold = |p: &Path| if cfg!(windows) { std::path::PathBuf::from(fold_windows(&p.to_string_lossy())) } else { p.to_path_buf() };
    let home = ["HOME", "USERPROFILE"].iter().find_map(std::env::var_os).map(|h| fold(Path::new(&h))).filter(|h| h.is_absolute());
    let real = std::fs::canonicalize(raw).ok().map(|r| fold(&r));
    for p in std::iter::once(fold(raw)).chain(real) {
        let p = p.as_path();
        let depth = p.components().filter(|c| matches!(c, Component::Normal(_))).count();
        let system = ["/System", "/Library", "/usr", "/bin", "/sbin", "/etc", "/dev", "/proc", "/sys", "/boot", "/root", "/private/etc", "/private/var/root"];
        // ponytail: Windows system folders on drive C only; other drives' system folders pass.
        let windows = [r"c:\windows", r"c:\program files", r"c:\program files (x86)", r"c:\programdata"];
        // The home folder or above, ~/Library (Windows: AppData), or a hidden folder in home (~/.ssh, ~/.aws, ~/.config).
        let in_home = |h: &Path| {
            let first = p.strip_prefix(h).ok().and_then(|r| r.components().next());
            h.starts_with(p)
                || p.starts_with(h.join("Library"))
                || p.starts_with(h.join("appdata"))
                || first.is_some_and(|c| c.as_os_str().to_string_lossy().starts_with('.'))
        };
        // A drive (/Volumes/X) or /private/tmp counts as a top-level folder.
        let top = if p.starts_with("/Volumes") || p.starts_with("/private") { 3 } else { 2 };
        if depth < top || system.iter().chain(&windows).any(|s| p.starts_with(s)) || home.as_deref().is_some_and(in_home) {
            return refuse();
        }
    }
    Ok(())
}

/// A Windows path folded for comparison: no `\\?\` verbatim prefix, `\` separators, lower case.
fn fold_windows(p: &str) -> String {
    let p = match p.strip_prefix(r"\\?\UNC\") {
        Some(rest) => format!(r"\\{rest}"),
        None => p.strip_prefix(r"\\?\").unwrap_or(p).to_owned(),
    };
    p.replace('/', "\\").to_lowercase()
}

impl Scene3d {
    /// A scene from a script file with no controls set and no overrides.
    pub fn new(source: SceneSource, assets_dir: String, width: u32, height: u32, rate: FrameRate, duration_frames: u32) -> Self {
        Self {
            version: SCENE3D_VERSION,
            source,
            assets_dir,
            width,
            height,
            rate,
            duration_frames,
            seed: 0,
            controls_schema: serde_json::Value::Null,
            controls: BTreeMap::new(),
            overrides: Overrides::default(),
        }
    }

    /// Clip length as media time.
    pub fn duration(&self) -> Tick {
        self.rate.sane().tick_of(i64::from(self.duration_frames))
    }

    /// Validate a scene read from a project file, a command or Chat (hostile input).
    pub fn check(&self) -> Result<(), String> {
        if self.version == 0 || self.version > SCENE3D_VERSION {
            return Err(format!("3D scene format v{} is not supported (this build reads v1..=v{SCENE3D_VERSION})", self.version));
        }
        if let SceneSource::Structured(_) = &self.source {
            return Err(REMOVED_EDITABLE_3D.into());
        }
        if self.width == 0 || self.height == 0 || self.width > SCENE3D_MAX_SIDE || self.height > SCENE3D_MAX_SIDE {
            return Err(format!("3D scene size {}x{} is out of range (1..={SCENE3D_MAX_SIDE} per side)", self.width, self.height));
        }
        if self.rate.num <= 0 || self.rate.den <= 0 {
            return Err("3D scene frame rate must be positive".into());
        }
        if self.duration_frames == 0 || self.duration_frames > SCENE3D_MAX_FRAMES {
            return Err(format!("3D scene length must be 1..={SCENE3D_MAX_FRAMES} frames"));
        }
        for (name, c) in &self.controls {
            if c.keys.windows(2).any(|w| matches!(w, [a, b] if a.0 >= b.0)) {
                return Err(format!("control {name:?}: key frames must be strictly increasing"));
            }
        }
        check_assets_dir(&self.assets_dir)?;
        if let SceneSource::File { path } = &self.source {
            // Read by Chat's check and loaded (with imports from its folder): a scene script only.
            if !std::path::Path::new(path).extension().is_some_and(|x| x == "js" || x == "mjs") {
                return Err(format!("3D scene script {path:?} is not a .js or .mjs file"));
            }
            check_path(path, "script")?;
            // The script's folder is readable too (sibling modules and the page's own files):
            // a script sitting in the home folder, /tmp or a drive's root would expose all of it.
            let folder = std::path::Path::new(path).parent().and_then(std::path::Path::to_str).unwrap_or_default();
            check_path(folder, "script folder")?;
        }
        self.overrides.validate()
    }

    /// Check `value` for control `name` against [`Scene3d::controls_schema`] (the rules of
    /// `normalizeControls` / `badValue` in `script-engine/js/contract.js`) and return it as stored:
    /// numbers clamp to `min`/`max` like the helper does. With an unknown schema (null, before the
    /// first `scene3d.reload`) only the value's shape is checked; `prune_controls` drops
    /// mismatches once the schema is known.
    pub fn control_value(&self, name: &str, value: &serde_json::Value) -> Result<serde_json::Value, String> {
        use serde_json::Value as J;
        let valid_name = name.len() <= 128
            && name.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !valid_name {
            return Err(format!("{name:?} is not a control name"));
        }
        let finite = |v: &J| v.as_f64().is_some_and(f64::is_finite);
        let is_hex = |v: &J| v.as_str().and_then(|s| s.strip_prefix('#')).is_some_and(|h| h.len() == 6 && h.chars().all(|c| c.is_ascii_hexdigit()));
        let points = |v: &J, n: Option<usize>| v.as_array().is_some_and(|a| n.map_or(a.len() == 2 || a.len() == 3, |n| a.len() == n) && a.iter().all(finite));
        if self.controls_schema.is_null() {
            let ok = finite(value) || value.is_boolean() || value.as_str().is_some_and(|s| s.len() <= 4096) || points(value, None);
            return if ok { Ok(value.clone()) } else { Err(format!("control {name:?}: {value} is not a number, color, text, toggle or point")) };
        }
        let spec = self.controls_schema.get(name).ok_or_else(|| format!("this scene has no control {name:?}"))?;
        let problem = match spec.get("type").and_then(J::as_str) {
            Some("number") if finite(value) => {
                let mut x = value.as_f64().unwrap_or(0.0);
                if let Some(max) = spec.get("max").and_then(J::as_f64) {
                    x = x.min(max);
                }
                if let Some(min) = spec.get("min").and_then(J::as_f64) {
                    x = x.max(min);
                }
                return Ok(serde_json::json!(x));
            }
            Some("number") => "must be a finite number".to_string(),
            Some("color") if is_hex(value) => return Ok(value.clone()),
            Some("color") => "must be a color like \"#ff8800\"".into(),
            Some("text") if value.is_string() => return Ok(value.clone()),
            Some("text") => "must be text".into(),
            Some("toggle") if value.is_boolean() => return Ok(value.clone()),
            Some("toggle") => "must be true or false".into(),
            Some("choice") => {
                let options = spec.get("options").and_then(J::as_array).cloned().unwrap_or_default();
                if options.contains(value) {
                    return Ok(value.clone());
                }
                format!("must be one of {}", J::Array(options))
            }
            Some("point") => {
                let size = spec.get("size").and_then(J::as_u64).and_then(|n| usize::try_from(n).ok());
                if points(value, size) {
                    return Ok(value.clone());
                }
                format!("must be {} numbers", size.unwrap_or(3))
            }
            Some("file") => {
                let accept: Vec<&str> = spec.get("accept").and_then(J::as_array).map(|a| a.iter().filter_map(J::as_str).collect()).unwrap_or_default();
                match value.as_str() {
                    Some(f)
                        if f.is_empty() || accept.is_empty() || f.rsplit_once('.').is_some_and(|(_, e)| accept.contains(&e.to_ascii_lowercase().as_str())) =>
                    {
                        return Ok(value.clone());
                    }
                    Some(_) => format!("must be a {} file", accept.join("/")),
                    None => "must be a project file name".into(),
                }
            }
            other => format!("has an unknown type {other:?}"),
        };
        Err(format!("control {name:?} {problem}"))
    }

    /// Set control `name` to a constant `value` (validated; removes its keyframes).
    pub fn set_control(&mut self, name: &str, value: &serde_json::Value) -> Result<(), String> {
        let value = self.control_value(name, value)?;
        self.controls.insert(name.to_string(), SceneControl { value, keys: Vec::new(), ease: Ease::Linear });
        Ok(())
    }

    /// Add or replace (`Some`) or remove (`None`) the key of control `name` at scene `frame`.
    /// Only animatable controls (number, color, point; see the contract) take keys.
    pub fn key_control(&mut self, name: &str, frame: u32, value: Option<&serde_json::Value>, ease: Option<Ease>) -> Result<(), String> {
        if frame >= self.duration_frames {
            return Err(format!("frame {frame} is past the scene's last frame ({})", self.duration_frames.saturating_sub(1)));
        }
        if self.controls_schema.get(name).and_then(|s| s.get("animatable")).and_then(serde_json::Value::as_bool) == Some(false) {
            return Err(format!("control {name:?} cannot be keyframed"));
        }
        let value = value.map(|v| self.control_value(name, v)).transpose()?;
        let c = match self.controls.get_mut(name) {
            Some(c) => c,
            None => {
                let Some(v) = value.clone() else { return Ok(()) };
                self.controls.entry(name.to_string()).or_insert(SceneControl { value: v, keys: Vec::new(), ease: Ease::Linear })
            }
        };
        let at = c.keys.binary_search_by_key(&frame, |k| k.0);
        match (at, value) {
            (Ok(i), Some(v)) => {
                if let Some(k) = c.keys.get_mut(i) {
                    k.1 = v;
                }
            }
            (Err(i), Some(v)) => c.keys.insert(i, (frame, v)),
            (Ok(i), None) => {
                c.keys.remove(i);
            }
            (Err(_), None) => {}
        }
        if let Some(e) = ease {
            c.ease = e;
        }
        Ok(())
    }

    /// Drop the control values (and keys) the current schema no longer accepts (numbers clamp to
    /// the new range instead), e.g. after the
    /// script was edited. The helper refuses unknown controls, so stale ones would fail every
    /// frame. Returns the dropped names. No-op while the schema is unknown.
    pub fn prune_controls(&mut self) -> Vec<String> {
        if self.controls_schema.is_null() {
            return Vec::new();
        }
        let mut stale = Vec::new();
        let names: Vec<String> = self.controls.keys().cloned().collect();
        for n in names {
            let Some(c) = self.controls.get(&n) else { continue };
            // numbers come back clamped to the new range; anything rejected drops the control
            let value = self.control_value(&n, &c.value);
            let keys: Result<Vec<_>, String> = c.keys.iter().map(|(f, v)| self.control_value(&n, v).map(|v| (*f, v))).collect();
            match (value, keys, self.controls.get_mut(&n)) {
                (Ok(v), Ok(k), Some(c)) => {
                    c.value = v;
                    c.keys = k;
                }
                _ => {
                    self.controls.remove(&n);
                    stale.push(n);
                }
            }
        }
        stale
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_omits_empty_fields() {
        let s = Scene3d::new(SceneSource::File { path: "/p/scenes/clip.js".into() }, "/p/assets".into(), 1920, 1080, FrameRate::FPS_30, 120);
        let json = serde_json::to_string(&s).unwrap();
        assert!(!json.contains("controls") && !json.contains("overrides"), "{json}");
        assert_eq!(serde_json::from_str::<Scene3d>(&json).unwrap(), s);
        assert_eq!(s.duration(), FrameRate::FPS_30.tick_of(120));
        assert!(s.check().is_ok());

        let mut k = s.clone();
        k.controls.insert("speed".into(), SceneControl { value: 1.0.into(), keys: vec![(0, 1.0.into()), (30, 2.0.into())], ease: Ease::EaseInOut });
        k.overrides = Overrides::from_json(r##"{"overrides":[{"id":"a","property":"material.color","value":"#ff0000"}]}"##).unwrap();
        let back: Scene3d = serde_json::from_str(&serde_json::to_string(&k).unwrap()).unwrap();
        assert_eq!(back, k);
    }

    /// A scene from the removed 3D editor (`{"structured": {...}}`) still reads, round-trips
    /// unchanged and is refused by `check` with the placeholder reason.
    #[test]
    fn old_structured_scenes_are_kept_but_refused() {
        let v = serde_json::json!({"version": 2, "source": {"structured": {"version": 1, "scene": {"object": {"type": "Scene", "uuid": "s"}}, "tracks": [{"object": "s"}]}},
            "assets_dir": "", "width": 64, "height": 64, "rate": FrameRate::FPS_30, "duration_frames": 30, "seed": 0});
        let s: Scene3d = serde_json::from_value(v.clone()).unwrap();
        assert!(matches!(s.source, SceneSource::Structured(_)));
        assert_eq!(serde_json::to_value(&s).unwrap(), v);
        assert_eq!(s.check().unwrap_err(), REMOVED_EDITABLE_3D);
        // A Step 2 (v1) code scene still reads and checks.
        let mut v1 =
            serde_json::to_value(Scene3d::new(SceneSource::File { path: "/p/s/clip.js".into() }, String::new(), 64, 64, FrameRate::FPS_30, 1)).unwrap();
        v1["version"] = serde_json::json!(1);
        let v1: Scene3d = serde_json::from_value(v1).unwrap();
        assert!(v1.check().is_ok());
    }

    #[test]
    fn control_values_follow_the_declarations() {
        use serde_json::json;
        let mut s = Scene3d::new(SceneSource::Embedded { code: String::new() }, String::new(), 64, 64, FrameRate::FPS_30, 60);
        // unknown schema: shape only
        assert!(s.set_control("speed", &json!(2.5)).is_ok());
        assert!(s.set_control("speed", &json!({"x": 1})).is_err());
        assert!(s.set_control("bad name", &json!(1)).is_err());
        s.controls_schema = json!({
            "turns": {"type": "number", "default": 1, "min": 0, "max": 10, "animatable": true},
            "rings": {"type": "number", "default": 24, "animatable": false},
            "color": {"type": "color", "default": "#ffffff", "animatable": true},
            "mode": {"type": "choice", "default": "a", "options": ["a", "b"], "animatable": false},
            "at": {"type": "point", "default": [0, 1], "size": 2, "animatable": true},
            "model": {"type": "file", "default": "", "accept": ["glb"], "animatable": false},
        });
        assert_eq!(s.prune_controls(), vec!["speed".to_string()]);
        assert_eq!(s.control_value("turns", &json!(99)).unwrap(), json!(10.0));
        assert!(s.control_value("turns", &json!("x")).is_err());
        assert!(s.control_value("color", &json!("#12345g")).is_err());
        assert!(s.control_value("color", &json!("#A3E5B5")).is_ok());
        assert!(s.control_value("mode", &json!("c")).is_err());
        assert!(s.control_value("at", &json!([1, 2, 3])).is_err());
        assert!(s.control_value("model", &json!("Avocado.GLB")).is_ok());
        assert!(s.control_value("model", &json!("x.png")).is_err());
        assert!(s.control_value("nope", &json!(1)).is_err());

        s.key_control("turns", 30, Some(&json!(2)), Some(Ease::EaseInOut)).unwrap();
        s.key_control("turns", 0, Some(&json!(1)), None).unwrap();
        assert_eq!(s.controls["turns"].keys, vec![(0, json!(1.0)), (30, json!(2.0))]);
        assert_eq!(s.controls["turns"].ease, Ease::EaseInOut);
        s.key_control("turns", 0, None, None).unwrap();
        assert_eq!(s.controls["turns"].keys.len(), 1);
        assert!(s.key_control("rings", 0, Some(&json!(3)), None).is_err());
        assert!(s.key_control("turns", 60, Some(&json!(3)), None).is_err());
        assert!(s.check().is_ok());
    }

    #[test]
    fn check_rejects_hostile_scenes() {
        let ok = Scene3d::new(SceneSource::Embedded { code: "export function render() {}".into() }, String::new(), 64, 64, FrameRate::FPS_24, 1);
        let mut bad = vec![ok.clone(), ok.clone(), ok.clone(), ok.clone(), ok.clone(), ok.clone()];
        bad[5].duration_frames = u32::MAX;
        bad[0].version = 99;
        bad[1].width = 0;
        bad[2].rate = FrameRate { num: 0, den: 1 };
        bad[3].duration_frames = 0;
        bad[4].controls.insert("x".into(), SceneControl { value: 0.into(), keys: vec![(5, 0.into()), (5, 1.into())], ease: Ease::Linear });
        for s in bad {
            assert!(s.check().is_err(), "{s:?}");
        }
    }

    /// A hostile project file's scene size is repaired on read (finding 1: it used to reach
    /// `Image::filled` and overflow / abort).
    #[test]
    fn hostile_size_in_a_file_is_clamped_on_read() {
        use serde_json::json;
        let ok = Scene3d::new(SceneSource::Embedded { code: String::new() }, String::new(), 64, 64, FrameRate::FPS_24, 1);
        let mut v = serde_json::to_value(&ok).unwrap();
        v["width"] = json!(4_000_000_000u32);
        v["height"] = json!(0);
        v["duration_frames"] = json!(u32::MAX);
        let s: Scene3d = serde_json::from_value(v).unwrap();
        assert_eq!((s.width, s.height), (SCENE3D_MAX_SIDE, 1));
        assert_eq!(s.duration_frames, SCENE3D_MAX_FRAMES);
        assert!(s.check().is_ok());
    }

    /// Round 3 (security #3): a script file from a project is hostile input too: it is read (Chat's
    /// check) and loaded, and the loader lets it import from its folder. Only `.js`/`.mjs` files,
    /// never in a system folder or a hidden folder in home.
    #[test]
    fn check_rejects_script_files_that_are_not_scene_scripts() {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/Users/someone".into());
        let scene = |path: &str| Scene3d::new(SceneSource::File { path: path.into() }, String::new(), 64, 64, FrameRate::FPS_30, 1);
        for bad in [
            format!("{home}/.aws/credentials"),
            format!("{home}/.ssh/x.js"),
            "/etc/passwd".into(),
            "/etc/x.js".into(),
            "clip.js".into(),
            "/p/../etc/x.js".into(),
            // Security review: the script's folder is readable, so it follows the assets folder rules.
            format!("{home}/scene.js"),
            "/tmp/x.js".into(),
            "/private/tmp/x.js".into(),
            "/Volumes/Drive/x.js".into(),
            "/p/clip.js".into(),
        ] {
            assert!(scene(&bad).check().is_err(), "{bad}");
        }
        assert!(scene("/p/scenes/clip.js").check().is_ok());
        assert!(scene("/p/scenes/clip.mjs").check().is_ok());
        assert!(scene("/Volumes/Drive/scenes/x.js").check().is_ok());
    }

    #[test]
    fn fold_windows_strips_verbatim_prefix_and_case() {
        assert_eq!(fold_windows(r"\\?\C:\Windows/System32"), r"c:\windows\system32");
        assert_eq!(fold_windows(r"\\?\UNC\Server\Share"), r"\\server\share");
        assert_eq!(fold_windows(r"D:\Work"), r"d:\work");
    }

    /// Windows: drive roots, system folders, the home folder and AppData are refused.
    #[cfg(windows)]
    #[test]
    fn check_rejects_windows_system_and_home_folders() {
        let home = std::env::var("USERPROFILE").unwrap_or_else(|_| r"C:\Users\someone".into());
        for dir in [
            r"C:\".to_string(),
            r"C:\Windows\System32".into(),
            r"C:\Program Files\x".into(),
            r"C:\ProgramData\x".into(),
            home.clone(),
            format!(r"{home}\AppData\Roaming"),
            format!(r"{home}\.ssh"),
            r"c:\windows\system32".into(),
            r"C:\program files\x".into(),
            r"\\?\C:\Windows\System32".into(),
            format!(r"{}\appdata\Roaming", home.to_lowercase()),
        ] {
            assert!(check_assets_dir(&dir).is_err(), "{dir}");
        }
        assert!(check_assets_dir(r"D:\work\scenes").is_ok());
    }

    /// A hostile project must not point the scene's sandbox at the disk, the home folder, a hidden
    /// folder or a system folder (the script could read any file there).
    #[test]
    fn check_rejects_assets_folders_that_expose_the_disk() {
        let with = |dir: &str| Scene3d::new(SceneSource::Embedded { code: "export function render() {}".into() }, dir.into(), 64, 64, FrameRate::FPS_24, 1);
        let home = std::env::var("HOME").unwrap_or_else(|_| "/Users/someone".into());
        for dir in [
            "/".to_string(),
            "relative/assets".into(),
            home.clone(),
            format!("{home}/"),
            format!("{home}/.ssh"),
            format!("{home}/Library/Keychains"),
            format!("{home}/scenes/../.."),
            "/Users".into(),
            "/home".into(),
            "/etc".into(),
            "/private/etc".into(),
            "/System/Library".into(),
            "/usr/lib".into(),
            "/private/tmp".into(),
            "/Volumes/Drive".into(),
        ] {
            assert!(with(&dir).check().is_err(), "{dir}");
        }
        let tmp = std::env::temp_dir().join("appa-assets-ok");
        for dir in [String::new(), format!("{home}/Movies/scene"), tmp.to_string_lossy().into_owned()] {
            assert_eq!(with(&dir).check(), Ok(()), "{dir}");
        }
    }
}
