//! Raw-action guard and the app-wide missing-tools log (framework middle-layer spec, sections 6.1-6.3).
//!
//! Raw assistant batches (`podcast.assistant.preview/apply`) may only make a few tiny changes. Anything
//! bigger goes through a workflow step (or `judgment.edit` when no step fits). Every raw use is logged to
//! `<data dir>/missing-tools.jsonl` so later analysis can work out which tool the AI was imitating.
//! Summarize the log with `crates/engine/tools/missing-tools-summary.py`.
use crate::{Result, Session, commands::bad};
use serde_json::{Map, Value, json};
use std::{collections::BTreeMap, io::Write, path::PathBuf};

const CMD: &str = "podcast.assistant.apply";

/// Most raw actions one assistant batch may carry. Product decision (2026-11-04): undecided, test and tune it.
/// `APPA_RAW_ACTION_LIMIT` overrides it for experiment runs without a rebuild; every log line records the value used.
pub const RAW_ACTION_LIMIT: usize = 5;

/// The "tiny" actions a raw batch may use: rename, label, enable/disable, nudge/slide by frames,
/// track mute/solo/enable, select. Every entry is also on the assistant allow-list (`PROJECT_EDITS`).
pub const TINY_ACTIONS: &[&str] = &[
    "clip.rename",
    "stack.rename",
    "edit.label",
    "edit.label.blue",
    "edit.label.brown",
    "edit.label.caribbean",
    "edit.label.cerulean",
    "edit.label.forest",
    "edit.label.green",
    "edit.label.iris",
    "edit.label.lavender",
    "edit.label.magenta",
    "edit.label.mango",
    "edit.label.purple",
    "edit.label.rose",
    "edit.label.tan",
    "edit.label.teal",
    "edit.label.violet",
    "edit.label.yellow",
    "stack.label",
    "clip.enable",
    "effects.toggleEnabled",
    "timeline.nudgeLeft",
    "timeline.nudgeLeft5",
    "timeline.nudgeRight",
    "timeline.nudgeRight5",
    "timeline.slideLeft",
    "timeline.slideLeft5",
    "timeline.slideRight",
    "timeline.slideRight5",
    "timeline.setTrack",
    "timeline.toggleMuteTargetedAudio",
    "timeline.toggleSoloTargetedAudio",
    "timeline.select",
    "timeline.selectClipAtPlayhead",
    "timeline.selectNextClip",
    "timeline.selectPrevClip",
    "timeline.selectTransition",
    "edit.selectAll",
    "edit.deselectAll",
];
/// What a raw `timeline.setTrack` may change: mute, solo, enable. Track names and levels belong to workflow steps
/// (role-named tracks; levels are clip gain, never the track fader).
const TRACK_SETTINGS: &[&str] = &["track", "muted", "solo", "enabled"];

pub fn raw_action_limit() -> usize {
    std::env::var("APPA_RAW_ACTION_LIMIT").ok().and_then(|v| v.parse().ok()).unwrap_or(RAW_ACTION_LIMIT)
}

/// Refuse a raw batch that is too long or uses anything beyond the tiny list. Engine-side, so neither the
/// in-app assistant nor an external MCP client can skip it.
pub fn check(p: &Value) -> Result<()> {
    let list = p["commands"].as_array().map(Vec::as_slice).unwrap_or_default();
    let limit = raw_action_limit();
    if list.len() > limit {
        return Err(bad(CMD, format!("raw edits are limited to {limit} tiny actions; propose a workflow step instead (Edit with judgment when no step fits)")));
    }
    if let Some(id) = list.iter().map(|c| c["id"].as_str().unwrap_or_default()).find(|id| !TINY_ACTIONS.contains(id)) {
        return Err(bad(
            CMD,
            format!(
                "`{id}` is not a tiny action (rename, label, enable, nudge/slide, track mute/solo/enable, select); propose a workflow step instead (Edit with judgment when no step fits)"
            ),
        ));
    }
    let track_keys = list.iter().filter(|c| c["id"] == "timeline.setTrack").flat_map(|c| c["params"].as_object().into_iter().flat_map(|o| o.keys()));
    if let Some(key) = track_keys.into_iter().find(|k| !TRACK_SETTINGS.contains(&k.as_str())) {
        return Err(bad(CMD, format!("a raw track change may only mute, solo or enable a track, not set `{key}`; propose a workflow step instead")));
    }
    Ok(())
}

/// Workflow review gate (product decision, 2026-11-04 answer 1): no direct edit while a run waits for review.
// ponytail: whole-timeline block. Freeze/unfreeze regions (two jobs on separate parts at once) is parked; this is its seam.
pub fn direct_edit_blocked(s: &Session) -> Result<()> {
    if crate::workflow::graph_runtime::awaiting_review(s) {
        return Err(bad(CMD, "Finish or cancel the review first"));
    }
    Ok(())
}

/// `missing-tools.jsonl` in the per-user data folder; none when the session has no data folder (tests, CLI).
pub fn log_path(s: &Session) -> Option<PathBuf> {
    Some(s.prefs_path.as_ref()?.parent()?.join("missing-tools.jsonl"))
}

fn text(v: &Value, max: usize) -> Value {
    v.as_str().map_or(Value::Null, |t| json!(t.chars().take(max).collect::<String>()))
}

/// Append one line. Product learning only: a failed write never blocks the edit.
pub fn append(s: &Session, kind: &str, fields: Value) {
    let Some(path) = log_path(s) else { return };
    let mut line = Map::new();
    line.insert("at_unix".into(), json!(crate::autosave::unix_now()));
    line.insert("kind".into(), json!(kind));
    line.insert("project".into(), json!(s.path.as_deref().and_then(|p| std::path::Path::new(p).file_stem()).map(|n| n.to_string_lossy())));
    if let Value::Object(fields) = fields {
        line.extend(fields);
    }
    let Ok(mut bytes) = serde_json::to_vec(&line) else { return };
    bytes.push(b'\n');
    let _ = std::fs::create_dir_all(path.parent().unwrap_or(&path));
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = file.write_all(&bytes);
    }
}

/// One line per applied raw batch: what was asked and the actions taken.
pub fn record_raw(s: &Session, p: &Value) {
    let list = p["commands"].as_array().map(Vec::as_slice).unwrap_or_default();
    let mut counts = BTreeMap::<&str, u64>::new();
    for c in list {
        *counts.entry(c["id"].as_str().unwrap_or_default()).or_default() += 1;
    }
    let commands: Vec<_> = list.iter().map(|c| json!({"id":c["id"],"params":c["params"]})).collect();
    append(s, "raw-actions", json!({"request":text(&p["request"], 4000),"actions":counts,"commands":commands,"limit":raw_action_limit()}));
}

/// A request no tool covered (logged by plan requests), optionally with the AI's proposal for a new
/// step type (`BEGIN_STEP_PROPOSAL`). Stored as data in the log only; nothing runs from it.
pub fn missing_tool(s: &mut Session, p: &Value) -> Result<Value> {
    const ID: &str = "missingTool";
    let request = p["request"].as_str().filter(|r| !r.trim().is_empty()).ok_or_else(|| bad(ID, "request text is required"))?;
    let proposal = p.get("proposedStepType").filter(|v| !v.is_null()).cloned();
    if proposal.as_ref().is_some_and(|v| !v.is_object() || v.to_string().len() > 16 * 1024) {
        return Err(bad(ID, "proposedStepType must be an object up to 16 KiB"));
    }
    let kind = if proposal.is_some() { "step-proposal" } else { "uncovered-request" };
    append(s, kind, json!({"request":text(&json!(request), 4000),"instruction":text(&p["instruction"], 4000),"proposed_step_type":proposal}));
    Ok(json!({"logged":log_path(s).is_some(),"kind":kind}))
}
