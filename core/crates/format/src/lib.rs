//! `.assembly` project files.
//!
//! A project file is UTF-8 JSON with an explicit schema version:
//!
//! ```json
//! { "format": "assembly.project", "schema_version": 21, "generator": "Assembly Pro Engine 0.3.0", "project": { … } }
//! ```
//!
//! - **Versioning.** [`SCHEMA_VERSION`] is the version this build writes. Older files are upgraded on
//!   load by a chain of single-step migrations ([`MIGRATIONS`]: v1→v2, v2→v3, …) operating on the
//!   JSON document, so every historical shape only needs one small function. Newer files are refused
//!   with [`FormatError::TooNew`] instead of being half-read (and later overwritten with data loss).
//! - **Checked saves.** [`encode`] (compact JSON on every save path) reads its own output back and
//!   refuses with [`FormatError::Unsaveable`], naming the field, when it would not open again (a
//!   NaN or infinite number outside a `Vec2` coordinate is written as `null` by JSON).
//! - **Atomic saves.** [`atomic_write`] writes a temp file in the destination directory, fsyncs it,
//!   renames it over the target and fsyncs the directory: a crash or power cut during a save leaves
//!   either the old file or the new one, never a torn mix.
//! - **Auto-save naming/rotation** lives in [`autosave`] (`<name>-YYYY-MM-DD_HH-MM-SS.assembly` in an
//!   `Auto-Save` folder next to the project, oldest pruned beyond the version limit).
//!
//! Schema history:
//! - **v1** (M0–M11): the bare serialized `Project` object with a `"version": 1` field.
//! - **v2** (M11.1): the envelope above; `Project.version` dropped (the envelope carries it).
//! - **v3** (M10.2): graphic clips (`ItemKind::Graphic`, text/shape layers). The shape of older
//!   data is unchanged (no-op step); the bump makes builds without graphics refuse such files
//!   cleanly instead of failing to parse them.
//! - **v4** (M7.4): Sound cleanup (clip audio types and settings, `EffectInstance::essential`).
//!   No-op step; older builds would otherwise drop these fields silently when saving.
//! - **v5** (M8.8): colour management (sequence working space, Interpret Footage colour space,
//!   project LUT library). No-op step, for the same reason.
//! - **v6** (M11.7/M11.9): media identity fingerprints and ingest settings. No-op step.
//! - **v7** (M5.5): effect masks (keyframable Bézier mask paths on effect instances). No-op step.
//! - **v8** (M12): multi-camera source sequences, multi-camera clips and merged clips. No-op step;
//!   older builds would drop the camera data when saving.
//! - **v9** (M10.5): transcripts of media items (`Project::transcripts`). No-op step.
//! - **v10** (M3.10): clip time interpolation, Hold Filters, Field Options, audio source channels,
//!   the Modify ▸ Audio Channels map, subclip Restrict Trims. No-op step.
//! - **v11** (M3.11): search bins, Flash Cue markers, Project Settings safe areas, capture format
//!   and scratch disks. No-op step.
//! - **v12** (M10.7): graphics templates, rolls / crawls, responsive design (pins, intro / outro),
//!   per-character text styles (`TrackItem::graphic`, `EffectInstance::layer`) and source graphics
//!   (`Project::source_graphics`). No-op step; older builds would drop these fields when saving.
//! - **v13** (Assembly Pro): embedded motion graphics (`Project::podcast_graphics`, the motion engine
//!   projects stored as JSON text). No-op step.
//! - **v14** (Assembly Pro): imported episode records (`Project::podcast_episodes`). No-op step.
//! - **v15** (Assembly Pro): cut reviews and derived-sequence provenance. No-op step.
//! - **v16** (Assembly Pro): source synchronization and edit provenance. No-op step.
//! - **v17** (Assembly Pro): last active timeline (`Project::last_active_sequence`). No-op step;
//!   older builds would drop the selection when saving.
//! - **v18** (Assembly Pro): generated styled media on native caption tracks. Older builds
//!   would drop the original visuals when saving; existing captions default to text.
//! - **v19** (Assembly Pro, 3D Step 2): 3D scene clips (`ItemKind::Scene3d`). No-op step; the
//!   bump makes older builds refuse such files cleanly instead of failing to parse them.
//! - **v20** (Assembly Pro, 3D editor): 3D scenes v2 (`Scene3d::version` 2, structured scenes,
//!   removed in V1: kept as data, played as a placeholder, `docs/scene3d.md`). Every scene's
//!   `version` 1 becomes 2; nothing else changes.
//! - **v21** (Assembly Pro, compositions): 3D Scene layers, layers attached to 3D parts and comp
//!   textures inside motion graphics (`docs/compose-3d.md`; the embedded the motion engine project
//!   schema 2). No-op step; older builds would drop the attach links when saving a graphic.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable))]

pub mod atomic;
pub mod autosave;

use assembly_project::Project;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use atomic::atomic_write;

/// The `format` tag written in every envelope.
pub const FORMAT_ID: &str = "assembly.project";
/// The tag files carried before the rename; read as [`FORMAT_ID`] forever.
pub const OLD_FORMAT_ID: &str = "filmcraft.project"; // rename-keep

/// Project file extensions: the one written now first, then the one written before the rename (opened forever).
pub const PROJECT_EXTENSIONS: [&str; 2] = ["assembly", "fcproj"]; // rename-keep

/// True for a project file extension (`assembly`, or the old `assembly`), ignoring case.
pub fn is_project_extension(ext: &str) -> bool {
    PROJECT_EXTENSIONS.iter().any(|e| ext.eq_ignore_ascii_case(e))
}

/// True when `path` names a project file by its extension (new or old).
pub fn is_project_path(path: &str) -> bool {
    std::path::Path::new(path).extension().and_then(|e| e.to_str()).is_some_and(is_project_extension)
}

/// `path` without its project extension (new or old), if it has one.
pub fn strip_project_extension(path: &str) -> Option<&str> {
    PROJECT_EXTENSIONS.iter().find_map(|e| path.strip_suffix(e).and_then(|p| p.strip_suffix('.')))
}

/// A migration upgrades a whole document from schema `n` to `n + 1`.
pub type Migration = fn(Value) -> Result<Value, String>;

/// `MIGRATIONS[i]` upgrades schema `i + 1` to `i + 2`. Append one function per schema bump; never
/// edit a shipped one.
pub const MIGRATIONS: &[Migration] = &[
    v1_to_v2, v2_to_v3, v3_to_v4, v4_to_v5, v5_to_v6, v6_to_v7, v7_to_v8, v8_to_v9, v9_to_v10, v10_to_v11, v11_to_v12, v12_to_v13, v13_to_v14, v14_to_v15,
    v15_to_v16, v16_to_v17, v17_to_v18, v18_to_v19, v19_to_v20, v20_to_v21,
];

/// The schema version this build writes (and the newest it reads).
pub const SCHEMA_VERSION: u32 = MIGRATIONS.len() as u32 + 1;

/// Oldest schema this build can still upgrade.
pub const OLDEST_SCHEMA: u32 = 1;

#[derive(Debug, thiserror::Error)]
pub enum FormatError {
    #[error("not an Assembly Pro project: {0}")]
    NotAProject(String),
    #[error(
        "this project was saved by a newer version of Assembly Pro (project schema v{found}); this build reads up to v{supported}. Update Assembly Pro to open it."
    )]
    TooNew { found: u32, supported: u32 },
    #[error("project schema v{found} is too old for this build (oldest supported: v{oldest})")]
    TooOld { found: u32, oldest: u32 },
    #[error("upgrading project from schema v{from} to v{}: {msg}", from + 1)]
    Migration { from: u32, msg: String },
    #[error("project file is damaged: {0}")]
    Corrupt(String),
    #[error("the project can't be saved: {0}")]
    Unsaveable(String),
}

/// A project read from disk.
#[derive(Debug)]
pub struct Loaded {
    pub project: Project,
    /// Schema version found in the file (before migration).
    pub schema_version: u32,
    /// The `generator` string of the writer, if recorded.
    pub generator: Option<String>,
}

impl Loaded {
    /// True when the file was written in an older schema and upgraded on load.
    pub fn migrated(&self) -> bool {
        self.schema_version < SCHEMA_VERSION
    }
}

/// Writer identification stored in the envelope.
pub fn generator() -> String {
    format!("Assembly Pro Engine {}", env!("CARGO_PKG_VERSION"))
}

#[derive(Serialize)]
struct EnvelopeOut<'a> {
    format: &'static str,
    schema_version: u32,
    generator: String,
    project: &'a Project,
}

#[derive(Deserialize)]
struct EnvelopeIn {
    #[serde(default)]
    generator: Option<String>,
    project: Project,
}

/// Just enough of a document to know which schema it is.
#[derive(Deserialize)]
struct Probe {
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    schema_version: Option<u32>,
    /// Bare (pre-envelope) project: its `version` field.
    #[serde(default)]
    version: Option<u32>,
    #[serde(default)]
    items: Option<serde::de::IgnoredAny>,
    #[serde(default)]
    root: Option<serde::de::IgnoredAny>,
}

/// Serialize a project in the current schema. Every save path writes compact output;
/// `pretty` = indented, for tests and inspection.
///
/// The output is read back before it is returned, so a save never writes a file that would then
/// refuse to open. JSON has no NaN or infinity: such a number is written as `null`, which only
/// `Vec2` coordinates read back (as "auto"). Anywhere else it fails with
/// [`FormatError::Unsaveable`], naming the field, and the caller keeps the file on disk as it was.
pub fn encode(project: &Project, pretty: bool) -> Result<Vec<u8>, FormatError> {
    let env = EnvelopeOut { format: FORMAT_ID, schema_version: SCHEMA_VERSION, generator: generator(), project };
    let to_bytes = |pretty: bool| if pretty { serde_json::to_vec_pretty(&env) } else { serde_json::to_vec(&env) };
    let bytes = to_bytes(pretty).map_err(|e| FormatError::Unsaveable(e.to_string()))?;
    if serde_json::from_slice::<EnvelopeIn>(&bytes).is_ok() {
        return Ok(bytes);
    }
    // Rare path: re-serialize indented so the failing line names the field.
    let text = to_bytes(true).map_err(|e| FormatError::Unsaveable(e.to_string()))?;
    let (field, reason) = match serde_json::from_slice::<EnvelopeIn>(&text) {
        Err(e) => {
            let reason = e.to_string();
            let reason = reason.split(" at line ").next().unwrap_or_default().to_string();
            (field_at(&String::from_utf8_lossy(&text), e.line()), reason)
        }
        Ok(_) => (String::new(), "it does not read back".into()),
    };
    Err(FormatError::Unsaveable(format!(
        "`{field}` holds a value a project file can't store ({reason}; most likely a number that is not finite). The file on disk was not changed."
    )))
}

/// The object keys enclosing line `line` (1-based) of indented JSON, joined with dots, for
/// example `project.settings.title_safe` (array positions are not shown).
fn field_at(text: &str, line: usize) -> String {
    let mut path = Vec::new();
    let mut depth = usize::MAX;
    for l in text.lines().take(line).collect::<Vec<_>>().into_iter().rev() {
        let body = l.trim_start();
        let indent = l.len() - body.len();
        if indent < depth {
            depth = indent;
            if let Some((key, _)) = body.strip_prefix('"').and_then(|r| r.split_once("\": ")) {
                path.push(key);
            }
        }
    }
    path.reverse();
    path.join(".")
}

/// Detect the schema version of a parsed document.
pub fn detect_version(doc: &Value) -> Result<u32, FormatError> {
    let probe: Probe = serde_json::from_value(doc.clone()).map_err(|e| FormatError::NotAProject(e.to_string()))?;
    probe_version(&probe)
}

fn probe_version(p: &Probe) -> Result<u32, FormatError> {
    if let Some(v) = p.schema_version {
        if let Some(f) = &p.format
            && f != FORMAT_ID
            && f != OLD_FORMAT_ID
        {
            return Err(FormatError::NotAProject(format!("format is `{f}`, expected `{FORMAT_ID}`")));
        }
        return Ok(v);
    }
    // Before the envelope (v1) a file was the bare Project object with `version`.
    // Its `version` was 1, or 2 on builds that briefly bumped it when caption tracks were added
    // (same shape; the new field loads with its default). Anything higher is from the future.
    if p.items.is_some() && p.root.is_some() {
        return Ok(match p.version.unwrap_or(1) {
            0..=2 => 1,
            v => v,
        });
    }
    Err(FormatError::NotAProject("no `schema_version` and not a legacy project".into()))
}

/// Read a project file (any supported schema).
pub fn decode(bytes: &[u8]) -> Result<Loaded, FormatError> {
    let probe: Probe = serde_json::from_slice(bytes)
        .map_err(|e| if e.is_syntax() || e.is_eof() { FormatError::Corrupt(e.to_string()) } else { FormatError::NotAProject(e.to_string()) })?;
    let found = probe_version(&probe)?;
    check_supported(found)?;
    if found == SCHEMA_VERSION {
        // Fast path: deserialize straight into the model.
        let env: EnvelopeIn = serde_json::from_slice(bytes).map_err(|e| FormatError::Corrupt(e.to_string()))?;
        check_sane(&env.project)?;
        return Ok(Loaded { project: env.project, schema_version: found, generator: env.generator });
    }
    let doc: Value = serde_json::from_slice(bytes).map_err(|e| FormatError::Corrupt(e.to_string()))?;
    let doc = migrate_with(MIGRATIONS, doc, found)?;
    let env: EnvelopeIn = serde_json::from_value(doc).map_err(|e| FormatError::Corrupt(format!("after upgrading from schema v{found}: {e}")))?;
    check_sane(&env.project)?;
    Ok(Loaded { project: env.project, schema_version: found, generator: env.generator })
}

/// Sizes and rates no real project has (a damaged or hand-edited file): refused when the file is read, instead of a
/// render, check or export that runs away (2^31-pixel pictures, 2^31 Hz audio, a 2^63 fps sequence).
fn check_sane(p: &Project) -> Result<(), FormatError> {
    const MAX_PX: u32 = 65_536;
    // a sequence picture: 16384 x 16384 worth of pixels (8K and every real format fit, a wide panorama too)
    const MAX_AREA: u64 = 16_384 * 16_384;
    let rate_ok = |num: i64, den: i64| num > 0 && den > 0 && num <= 1_000_000_000 && den <= 1_000_000_000 && num / den <= 1000;
    for (id, it) in &p.items {
        let bad = |what: String| FormatError::Corrupt(format!("item {} (\"{}\"): {what}", id.0, it.name));
        match &it.kind {
            assembly_project::ItemKind::Media(m) => {
                if let Some(v) = &m.info.video
                    && (v.width > MAX_PX || v.height > MAX_PX)
                {
                    return Err(bad(format!("picture size {}x{} is out of range (at most {MAX_PX})", v.width, v.height)));
                }
                if let Some(a) = &m.info.audio
                    && a.sample_rate > 768_000
                {
                    return Err(bad(format!("audio sample rate {} is out of range", a.sample_rate)));
                }
            }
            assembly_project::ItemKind::Sequence(q) => {
                let st = &q.settings;
                if st.width > MAX_PX || st.height > MAX_PX || u64::from(st.width) * u64::from(st.height) > MAX_AREA {
                    return Err(bad(format!("sequence size {}x{} is out of range (at most {MAX_PX} a side, {MAX_AREA} pixels)", st.width, st.height)));
                }
                if st.sample_rate > 768_000 {
                    return Err(bad(format!("sequence sample rate {} is out of range", st.sample_rate)));
                }
                if !rate_ok(st.frame_rate.num, st.frame_rate.den) {
                    return Err(bad(format!("sequence frame rate {}/{} is out of range", st.frame_rate.num, st.frame_rate.den)));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn check_supported(found: u32) -> Result<(), FormatError> {
    if found > SCHEMA_VERSION {
        return Err(FormatError::TooNew { found, supported: SCHEMA_VERSION });
    }
    if found < OLDEST_SCHEMA {
        return Err(FormatError::TooOld { found, oldest: OLDEST_SCHEMA });
    }
    Ok(())
}

/// Run `table` from schema `from` up to `table.len() + 1`, stamping `schema_version` after each step.
pub fn migrate_with(table: &[Migration], mut doc: Value, from: u32) -> Result<Value, FormatError> {
    let target = table.len() as u32 + 1;
    if from > target {
        return Err(FormatError::TooNew { found: from, supported: target });
    }
    if from == 0 {
        return Err(FormatError::TooOld { found: 0, oldest: 1 });
    }
    for v in from..target {
        let step = table[(v - 1) as usize];
        doc = step(doc).map_err(|msg| FormatError::Migration { from: v, msg })?;
        match doc.as_object_mut() {
            Some(o) => {
                o.insert("schema_version".into(), Value::from(v + 1));
            }
            None => return Err(FormatError::Migration { from: v, msg: "migration produced a non-object document".into() }),
        }
    }
    Ok(doc)
}

/// v1 → v2: wrap the bare project in the envelope and drop the per-project `version` field.
fn v1_to_v2(doc: Value) -> Result<Value, String> {
    let Value::Object(mut project) = doc else { return Err("expected a JSON object".into()) };
    project.remove("version");
    Ok(serde_json::json!({
        "format": FORMAT_ID,
        "schema_version": 2,
        "generator": "Assembly Pro Engine (schema v1)",
        "project": Value::Object(project),
    }))
}

/// v2 → v3: graphic clips added; existing data needs no change.
fn v2_to_v3(doc: Value) -> Result<Value, String> {
    Ok(doc)
}

/// v3 → v4: Sound cleanup fields added; existing data needs no change.
fn v3_to_v4(doc: Value) -> Result<Value, String> {
    Ok(doc)
}

/// v4 → v5: colour-management fields added; existing data needs no change.
fn v4_to_v5(doc: Value) -> Result<Value, String> {
    Ok(doc)
}

/// v5 → v6: media identity and ingest settings added; existing data needs no change.
fn v5_to_v6(doc: Value) -> Result<Value, String> {
    Ok(doc)
}

/// v6 → v7: effect masks (Bézier mask paths as keyframable parameters); existing data needs no change.
fn v6_to_v7(doc: Value) -> Result<Value, String> {
    Ok(doc)
}

/// v7 → v8: multi-camera source sequences / clips and merged clips added; existing data needs no
/// change.
fn v7_to_v8(doc: Value) -> Result<Value, String> {
    Ok(doc)
}

/// v8 → v9: per-media-item transcripts (`project.transcripts`) added; existing data needs no change.
fn v8_to_v9(doc: Value) -> Result<Value, String> {
    Ok(doc)
}

/// v9 → v10: clip time interpolation, Hold Filters, Field Options and audio source channels; the
/// Modify ▸ Audio Channels map; subclips' Restrict Trims flag. Existing data needs no change.
fn v9_to_v10(doc: Value) -> Result<Value, String> {
    Ok(doc)
}

/// v10 → v11: search bins (`project.search_bins`), Flash Cue markers, Project Settings safe areas,
/// capture format and scratch disks. Existing data needs no change.
fn v10_to_v11(doc: Value) -> Result<Value, String> {
    Ok(doc)
}

/// v11 → v12: graphics templates, rolls / crawls, responsive design and per-character text styles
/// on graphic clips, and source graphics. Existing data needs no change.
fn v11_to_v12(doc: Value) -> Result<Value, String> {
    Ok(doc)
}

/// Assembly Pro v13 embeds the motion engine compositions. Older builds must not drop them.
fn v12_to_v13(doc: Value) -> Result<Value, String> {
    Ok(doc)
}

/// Assembly Pro v14 preserves imported episode decisions and source documents.
fn v13_to_v14(doc: Value) -> Result<Value, String> {
    Ok(doc)
}

/// Assembly Pro v15 stores native cut reviews and derived-sequence provenance.
fn v14_to_v15(doc: Value) -> Result<Value, String> {
    Ok(doc)
}

/// Assembly Pro v16 records source synchronization and native edit provenance.
fn v15_to_v16(doc: Value) -> Result<Value, String> {
    Ok(doc)
}

/// Assembly Pro v17 restores the last active timeline when a project reopens.
fn v16_to_v17(doc: Value) -> Result<Value, String> {
    Ok(doc)
}

/// v17 → v18: caption visual payloads default to empty on existing projects.
fn v17_to_v18(doc: Value) -> Result<Value, String> {
    Ok(doc)
}

/// v18 → v19: 3D scene clips (`ItemKind::Scene3d`). No-op step.
fn v18_to_v19(doc: Value) -> Result<Value, String> {
    Ok(doc)
}

/// v19 → v20: 3D scenes v1 → v2 (structured scenes). Code scenes keep every field.
fn v19_to_v20(mut doc: Value) -> Result<Value, String> {
    if let Some(items) = doc.pointer_mut("/project/items").and_then(Value::as_object_mut) {
        for item in items.values_mut() {
            if let Some(scene) = item.pointer_mut("/kind/Scene3d") {
                assembly_project::migrate_scene3d_v1_to_v2(scene);
            }
        }
    }
    Ok(doc)
}

/// v20 → v21: 3D Scene layers in compositions. No-op step.
fn v20_to_v21(doc: Value) -> Result<Value, String> {
    Ok(doc)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_version_matches_table() {
        assert_eq!(SCHEMA_VERSION, 21);
    }

    /// A sequence picture past 16384 x 16384 worth of pixels is refused with a clear message when the file is read;
    /// 8K and the largest new-sequence size open.
    #[test]
    fn a_runaway_sequence_size_is_refused_on_open() {
        let file = |w: u32, h: u32| {
            let mut p = Project::new("Size");
            p.new_sequence("S", assembly_project::SequenceSettings { width: w, height: h, ..Default::default() }, 1, 1, None);
            encode(&p, false).unwrap()
        };
        for (w, h) in [(7680, 4320), (16_384, 16_384), (65_536, 1080)] {
            assert!(decode(&file(w, h)).is_ok(), "{w}x{h}");
        }
        let err = decode(&file(65_536, 65_536)).unwrap_err().to_string();
        assert!(err.contains("sequence size 65536x65536 is out of range"), "{err}");
    }

    /// A v19 project with a Step 2 code scene opens unchanged: same script, controls, overrides,
    /// size and timing; only the scene's shape version moves to 2.
    #[test]
    fn v19_code_scenes_open_unchanged_as_v2() {
        use assembly_project::{ItemKind, Scene3d, SceneSource};
        let mut p = Project::new("3D");
        let mut sc =
            Scene3d::new(SceneSource::File { path: "/p/scenes/s1-hook.js".into() }, "/p/scenes".into(), 1080, 1920, assembly_time::FrameRate::FPS_30, 281);
        sc.seed = 1;
        sc.controls_schema = serde_json::json!({"blur": {"type": "number", "default": 1, "animatable": true}});
        sc.overrides = serde_json::from_value(serde_json::json!({"overrides":[{"id":"scene/Box","property":"material.color","value":"#ff0000"}]})).unwrap();
        let id = p.add_item("s1", assembly_project::Label::Violet, ItemKind::Scene3d(Box::new(sc.clone())), None);
        let mut v: Value = serde_json::from_slice(&encode(&p, false).unwrap()).unwrap();
        v["schema_version"] = Value::from(19);
        let kind = &mut v["project"]["items"][id.0.to_string()]["kind"]["Scene3d"];
        assert!(kind.is_object(), "{v}");
        kind["version"] = Value::from(1);
        let l = decode(&serde_json::to_vec(&v).unwrap()).unwrap();
        assert!(l.migrated());
        let ItemKind::Scene3d(back) = &l.project.item(id).unwrap().kind else { panic!("not a scene") };
        assert_eq!(back.version, 2);
        assert_eq!(**back, Scene3d { version: 2, ..sc });
        assert!(back.check().is_ok());
    }

    /// A v20 project with a motion graphic opens unchanged as v21 (the embedded composition text
    /// is kept byte for byte).
    #[test]
    fn v20_graphics_open_unchanged_as_v21() {
        use assembly_project::{ItemKind, PodcastGraphic};
        let mut p = Project::new("Graphics");
        let id = p.add_item(
            "Lower Third",
            assembly_project::Label::Violet,
            ItemKind::Graphic { width: 1920, height: 1080, rate: assembly_time::FrameRate::FPS_30 },
            None,
        );
        p.podcast_graphics.insert(id, PodcastGraphic { project: r#"{"schema":1,"items":{}}"#.into(), comp: 1, title: 2, subtitle: 3 });
        let mut v: Value = serde_json::from_slice(&encode(&p, false).unwrap()).unwrap();
        v["schema_version"] = Value::from(20);
        let l = decode(&serde_json::to_vec(&v).unwrap()).unwrap();
        assert!(l.migrated());
        assert_eq!(l.project, p);
    }

    /// A damaged / hand-edited file with sizes or rates no project has is refused as damaged when read.
    #[test]
    fn absurd_sizes_and_rates_are_refused_as_damaged() {
        let mut p = Project::new("Damaged");
        let seq = p.new_sequence("Main", assembly_project::SequenceSettings::default(), 1, 1, None);
        let good: Value = serde_json::from_slice(&encode(&p, false).unwrap()).unwrap();
        assert!(decode(&serde_json::to_vec(&good).unwrap()).is_ok());
        let key = seq.0.to_string();
        for (field, value) in [("width", Value::from(2_147_483_648u64)), ("sample_rate", Value::from(2_147_483_648u64))] {
            let mut v = good.clone();
            let settings = v.pointer_mut(&format!("/project/items/{key}/kind/Sequence/settings")).expect("sequence settings");
            settings[field] = value;
            match decode(&serde_json::to_vec(&v).unwrap()) {
                Err(FormatError::Corrupt(why)) => assert!(why.contains("out of range"), "{why}"),
                other => panic!("{field}: {other:?}"),
            }
        }
        let mut v = good.clone();
        v.pointer_mut(&format!("/project/items/{key}/kind/Sequence/settings/frame_rate/num")).map(|n| *n = Value::from(i64::MAX)).expect("frame rate");
        assert!(matches!(decode(&serde_json::to_vec(&v).unwrap()), Err(FormatError::Corrupt(_))));
    }

    #[test]
    fn roundtrip_current() {
        let p = Project::new("Round Trip");
        for pretty in [true, false] {
            let b = encode(&p, pretty).unwrap();
            let l = decode(&b).unwrap();
            assert_eq!(l.project, p);
            assert_eq!(l.schema_version, SCHEMA_VERSION);
            assert!(!l.migrated());
            assert_eq!(l.generator.as_deref(), Some(generator().as_str()));
        }
    }

    #[test]
    fn envelope_has_explicit_schema_version() {
        let v: Value = serde_json::from_slice(&encode(&Project::new("x"), true).unwrap()).unwrap();
        assert_eq!(v["schema_version"], SCHEMA_VERSION);
        assert_eq!(v["format"], FORMAT_ID);
        assert!(v["project"]["items"].is_object());
        assert!(v["project"].get("version").is_none());
    }

    #[test]
    fn refuses_newer() {
        let mut v: Value = serde_json::from_slice(&encode(&Project::new("x"), false).unwrap()).unwrap();
        v["schema_version"] = Value::from(SCHEMA_VERSION + 1);
        let e = decode(&serde_json::to_vec(&v).unwrap()).unwrap_err();
        assert!(matches!(e, FormatError::TooNew { .. }));
        assert!(e.to_string().contains("newer version of Assembly Pro"), "{e}");
    }

    /// JSON has no NaN or infinity: before this check such a number was written as `null` and the
    /// saved file then refused to open as "damaged". Now the save is refused and names the field.
    #[test]
    fn refuses_to_save_numbers_a_file_cannot_hold() {
        for (bad, field) in [(f64::NAN, "project.settings.title_safe"), (f64::INFINITY, "project.settings.action_safe")] {
            let mut p = Project::new("x");
            if field.ends_with("title_safe") {
                p.settings.title_safe.0 = bad;
            } else {
                p.settings.action_safe.1 = bad;
            }
            for pretty in [true, false] {
                let e = encode(&p, pretty).unwrap_err();
                assert!(matches!(e, FormatError::Unsaveable(_)), "{e}");
                assert!(e.to_string().contains(&format!("`{field}`")), "{e}");
            }
        }
    }

    #[test]
    fn field_at_names_the_enclosing_keys() {
        let text = "{\n  \"a\": {\n    \"b\": 1,\n    \"c\": [\n      {\n        \"d\": null\n      }\n    ]\n  }\n}";
        assert_eq!(field_at(text, 6), "a.c.d");
        assert_eq!(field_at(text, 3), "a.b");
    }

    #[test]
    fn rejects_foreign_and_damaged() {
        assert!(matches!(decode(br#"{"hello": 1}"#), Err(FormatError::NotAProject(_))));
        assert!(matches!(decode(br#"{"format":"other","schema_version":1}"#), Err(FormatError::NotAProject(_))));
        let b = encode(&Project::new("x"), false).unwrap();
        assert!(matches!(decode(&b[..b.len() / 2]), Err(FormatError::Corrupt(_))));
    }

    #[test]
    fn chain_runs_each_step_in_order() {
        fn a(mut d: Value) -> Result<Value, String> {
            d["trail"] = Value::from(format!("{}a", d["trail"].as_str().unwrap_or("")));
            Ok(d)
        }
        fn b(mut d: Value) -> Result<Value, String> {
            d["trail"] = Value::from(format!("{}b", d["trail"].as_str().unwrap_or("")));
            Ok(d)
        }
        fn fail(_: Value) -> Result<Value, String> {
            Err("boom".into())
        }
        let table: &[Migration] = &[a, b, a];
        let out = migrate_with(table, serde_json::json!({}), 1).unwrap();
        assert_eq!(out["trail"], "aba");
        assert_eq!(out["schema_version"], 4);
        let out = migrate_with(table, serde_json::json!({}), 3).unwrap();
        assert_eq!(out["trail"], "a");
        let out = migrate_with(table, serde_json::json!({"x": 1}), 4).unwrap();
        assert_eq!(out, serde_json::json!({"x": 1}));
        assert!(matches!(migrate_with(table, serde_json::json!({}), 5), Err(FormatError::TooNew { found: 5, supported: 4 })));
        let e = migrate_with(&[a, fail], serde_json::json!({}), 1).unwrap_err();
        assert!(matches!(e, FormatError::Migration { from: 2, .. }), "{e}");
    }
}
