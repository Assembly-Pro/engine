//! `still.save` (Save still): one frame of the bound sequence, at a time in seconds or at spoken words, written as a
//! PNG through `file.exportFrame`. The file must go inside the project folder or an approved folder (the approved
//! import folders, `media_import::approved_roots`), and an existing file is replaced only with `overwrite`.
//! Deterministic, no AI; nothing renders but the one frame.
use super::moment_ref::{self, Edge, MomentRef, Tolerances};
use crate::{Session, commands::bad};
use assembly_project::ItemId;
use assembly_time::{Tick, TimeRange};
use serde_json::{Value, json};
use std::path::{Component, Path, PathBuf};

const STEP: &str = "still.save";

/// Where the still goes: an absolute `.png` path (no `..`) whose folder resolves inside an approved folder; an
/// existing entry only when `overwrite` is on and it is a plain file (never a link).
fn target(s: &Session, path: &str, overwrite: bool) -> Result<PathBuf, String> {
    let p = Path::new(path);
    if path.len() > 4096 || !p.is_absolute() || p.components().any(|c| c == Component::ParentDir) {
        return Err(format!("{path}: use an absolute file path"));
    }
    if !p.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")) {
        return Err(format!("{path}: the still is saved as a PNG file (.png)"));
    }
    let (Some(dir), Some(file)) = (p.parent(), p.file_name()) else { return Err(format!("{path}: use an absolute file path")) };
    let dir = std::fs::canonicalize(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    if !crate::media_import::approved_roots(s).iter().any(|root| dir.starts_with(root)) {
        return Err(format!("{path} is outside the project folder and the approved folders (Settings > Project & Media)"));
    }
    let real = dir.join(file);
    if let Ok(meta) = std::fs::symlink_metadata(&real) {
        if !overwrite {
            return Err(format!("{path} already exists; turn on Replace an existing file"));
        }
        if !meta.is_file() {
            return Err(format!("{path} exists and is not a plain file"));
        }
    }
    Ok(real)
}

/// The reviewed proposal: the frame time and the checked path.
pub fn plan(s: &Session, binding: &Value, settings: &Value) -> Result<Value, String> {
    let id = s.state.active_sequence.filter(|id| Some(id.0) == binding["sequence"].as_u64()).ok_or("Open the bound sequence")?;
    let q = s.active_sequence().ok_or("Open a sequence")?;
    let rate = q.settings.frame_rate;
    let at_ref = settings.get("at").filter(|v| !v.is_null());
    let (at, resolution) = match (settings["at_seconds"].as_f64(), at_ref) {
        (Some(_), Some(_)) => return Err("Set the time in seconds or by words, not both".into()),
        (Some(n), None) if n.is_finite() && n >= 0.0 => (rate.snap(Tick::from_seconds_f64(n)), Value::Null),
        (None, Some(r)) => {
            let r: MomentRef = serde_json::from_value(r.clone()).map_err(|e| format!("At: not a moment reference: {e}"))?;
            let words = assembly_edit::transcript::sequence_words(q, &s.project.transcripts);
            if words.is_empty() {
                return Err("Finding the frame by words needs a transcript of this sequence; import a transcript first, or use seconds".into());
            }
            let done = moment_ref::resolve(&words, TimeRange::new(Tick::ZERO, q.duration()), &r, Edge::Start, rate, Tolerances::default())
                .map_err(|report| format!("At: \"{}\" {}", r.quote, report["error"].as_str().unwrap_or("not found")))?;
            (done.at, done.report)
        }
        _ => return Err("Set the time in seconds or by words".into()),
    };
    if at >= q.duration() {
        return Err(format!("{:.3} s is past the end of the sequence ({:.3} s)", at.seconds(), q.duration().seconds()));
    }
    let path = settings["path"].as_str().map(str::trim).filter(|p| !p.is_empty()).ok_or("Choose where to save the still")?;
    let overwrite = settings["overwrite"] == true;
    let real = target(s, path, overwrite)?;
    let name = s.project.item(id).map_or("Sequence", |i| i.name.as_str());
    Ok(json!({
        "kind":"still-save","binding":binding,"time":at.0,"path":real,"overwrite":overwrite,"resolution":resolution,
        "summary":format!("Save the frame at {:.2} s of \"{name}\" as {}", at.seconds(), real.display()),
        "before":"No still","after":real.display().to_string(),
    }))
}

/// Apply: check the path again (a file may have appeared since review), move the playhead and export the frame.
pub fn apply(c: &mut Session, proposal: &Value) -> crate::Result<Value> {
    if proposal["kind"] != "still-save" {
        return Err(bad(STEP, "expected a still-save proposal"));
    }
    let seq = proposal["binding"]["sequence"].as_u64().map(ItemId).ok_or_else(|| bad(STEP, "the proposal names no sequence"))?;
    if c.state.active_sequence != Some(seq) {
        return Err(bad(STEP, "open the bound sequence"));
    }
    let time = proposal["time"].as_i64().filter(|t| *t >= 0).map(Tick).ok_or_else(|| bad(STEP, "the proposal has no frame time"))?;
    let path = proposal["path"].as_str().ok_or_else(|| bad(STEP, "the proposal has no path"))?;
    let real = target(c, path, proposal["overwrite"] == true).map_err(|e| bad(STEP, e))?;
    let path = real.to_string_lossy().into_owned();
    c.execute("playhead.set", json!({"time":time.0}))?;
    let out = c.execute("file.exportFrame", json!({"path":path,"format":"png"}))?;
    let bytes = std::fs::metadata(&real).map(|m| m.len()).map_err(|e| bad(STEP, format!("{path}: {e}")))?;
    let sha256 = super::graph_content::hash_file(&real, &std::sync::atomic::AtomicBool::new(false)).map_err(|e| bad(STEP, e))?;
    Ok(json!({"operation":"still-save","sequence":seq.0,"path":path,"time":time.0,"width":out["width"],"height":out["height"],"bytes":bytes,"sha256":sha256}))
}
