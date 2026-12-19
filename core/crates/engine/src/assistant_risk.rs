//! The in-app assistant's risk class for every registry command, as data, and the checks a `run_command` call
//! passes before the approval gate (ui-egui `assistant_guard.rs`) sees it. Design:
//! apps/editor/docs/assistant-harness-design-20261107.md, "Framework tools and the planner".
//!
//! The classes come from ONE generated table (`assistant_kinds.rs`, written by apps/editor/scripts/generate-action-tree.mjs
//! from the action catalog; the rules live in that script). Class = the catalog kind under today's name:
//! - read (look): a vetted native read; runs through `podcast.assistant.query`, never changes anything.
//! - small (change): an audited single edit that undoes in one step.
//! - view (show): a playhead move. Changes nothing in the project, so it runs at once: no gate, no turn, no Undo.
//! - big: an audited edit of one kind that sweeps a whole sequence, track or project, or makes something new (a
//!   graphic, captions). Done directly as one action; it asks unless the approval level is "Just do it". Only jobs of
//!   several kinds of steps go to the planner (product decision, 2026-11-08).
//! - outward: writes files, exports, starts jobs or removes the user's own content. Always asks.
//! - blocked (never): never through run_command, each with the route to use instead (settings, history, workflows,
//!   the assistant's own endpoints). The transcript is never deleted or replaced (product decision, 2026-11-08).
//! - ask: everything else, including ids the table does not hold. Unknown always asks.
use super::capabilities::route;
use super::kinds;
use crate::{Result, Session, commands::bad};
use serde_json::{Value, json};

const CMD: &str = "run_command";
const SAVE: &str = "file.save";
pub const CLASSES: [&str; 7] = ["read", "view", "small", "big", "outward", "blocked", "ask"];

/// Jobs that may run AI or long analysis (cost and time): always ask, and the gate's card says it uses AI.
pub fn uses_ai(id: &str) -> bool {
    // (the rough cut is local: it picks takes from the transcripts already in the project)
    (id.starts_with("footage.") && id != "footage.roughCut") || id.contains("transcribe")
}

/// The class of one command id: its row in the generated kind table. Ids not in the table come out "ask".
pub fn command_risk(id: &str) -> &'static str {
    // a deprecated alias has the class of the command it runs
    match kinds::kind(crate::deprecated::alias(id).unwrap_or(id)) {
        Some("look") => "read",
        Some("show") => "view",
        Some("change") => "small",
        Some("big") => "big",
        Some("outward") => "outward",
        Some("never") => "blocked",
        _ => "ask",
    }
}

/// Why a blocked command does not run through run_command, and what to use instead.
fn blocked_reason(id: &str) -> String {
    if id.starts_with("transcript.") {
        return format!("`{id}` does not run through run_command. The assistant never deletes or replaces the transcript; the user does that by hand.");
    }
    let category = route(id)["category"].as_str().unwrap_or("").to_owned();
    let instead = match category.as_str() {
        "settings-library" => "Settings and saved presets change through search_settings and set_setting, or the Settings window",
        "history" => "Undo and versions belong to the user: the chat offers Undo after each change, and checkpoints are saved from the chat or the File menu",
        "workflow" => "Workflows run only after the user presses Run: use propose_plan",
        "files-project-lifecycle" | "media-cache-lifecycle" => "Opening, saving, closing or replacing the project is the user's own step from the File menu",
        _ => "The assistant's own endpoints are not commands for it to run; use the tools you have",
    };
    format!("`{id}` does not run through run_command. {instead}.")
}

/// Chat's `edit.apply` (several edits as one change): every line passes the checks its own run_command
/// would, and the change asks as its strictest line, at least as a big change. Saving and writing files stay
/// the user's steps.
fn apply_risk(params: &Value) -> Result<&'static str> {
    if params.get("save").is_some_and(|v| v != false) {
        return Err(bad(CMD, "Chat does not save the project: the user saves it; leave out `save`"));
    }
    if params.get("out").is_some() {
        return Err(bad(CMD, "Chat writes no files: leave out `out` (the report comes back in the reply)"));
    }
    const ORDER: [&str; 6] = ["read", "view", "small", "big", "ask", "outward"];
    let rank = |r: &str| ORDER.iter().position(|o| *o == r).unwrap_or(ORDER.len());
    let mut worst = "big";
    for (n, l) in params["lines"].as_array().into_iter().flatten().enumerate().map(|(i, l)| (i + 1, l)) {
        let (id, p) = crate::edit_apply::line(l).ok_or_else(|| bad(CMD, format!("edit.apply line {n}: expected [\"command.id\", {{params}}]")))?;
        let spec = crate::commands::find(id)
            .ok_or_else(|| bad(CMD, format!("edit.apply line {n}: there is no command `{id}`; find the right id with search_commands")))?;
        let r = command_risk(spec.id);
        if spec.id == SAVE {
            return Err(bad(
                CMD,
                format!(
                    "edit.apply line {n}: saving is not part of a change; leave it out (the user saves from the File menu, or Chat runs `{SAVE}` on its own)"
                ),
            ));
        }
        if r == "blocked" || spec.id == crate::edit_apply::APPLY {
            return Err(bad(CMD, format!("edit.apply line {n}: {}", blocked_reason(spec.id))));
        }
        if r != "read" {
            crate::assistant_parameters::validate_proposal(spec.id, &p)
                .map_err(|e| bad(CMD, format!("edit.apply line {n}: {e}; `{}` takes {}", spec.id, spec.params)))?;
            crate::assistant_capabilities_edit::validate(spec.id, &p)
                .map_err(|e| bad(CMD, format!("edit.apply line {n}: {e}; `{}` takes {}", spec.id, spec.params)))?;
        }
        if rank(r) > rank(worst) {
            worst = r;
        }
    }
    Ok(worst)
}

/// A run_command call that passed every check: the command, its label and class, and its parameters.
pub struct Checked {
    pub id: &'static str,
    pub label: &'static str,
    pub risk: &'static str,
    pub params: Value,
}

/// Every check before the approval gate. Errors say how to fix the call: an unknown id points at
/// search_commands, bad parameters name the command's own parameter description.
pub fn check(s: &Session, id: &str, params: &Value) -> Result<Checked> {
    let spec = crate::commands::find(id).ok_or_else(|| bad(CMD, format!("there is no command `{id}`; find the right id with search_commands")))?;
    let mut risk = command_risk(spec.id);
    // Stage workflows: Chat reads (find, status) and changes one rule (set, reset); running, exporting, importing
    // and stills stay with the Workflows tab's buttons.
    if spec.id == "workflow.stages" {
        use crate::workflow::stages;
        let op = params["op"].as_str().unwrap_or("");
        risk = if stages::CHAT_READ_OPS.contains(&op) {
            "read"
        } else if stages::CHAT_CHANGE_OPS.contains(&op) {
            "small"
        } else {
            return Err(bad(CMD, stages::CHAT_REFUSED));
        };
        let keys = stages::chat_keys(op);
        if params.as_object().is_none_or(|o| o.keys().any(|k| !keys.contains(&k.as_str()))) {
            return Err(bad(CMD, format!("workflow.stages {op} takes only {}", keys.join(", "))));
        }
    }
    if risk == "blocked" {
        return Err(bad(CMD, blocked_reason(spec.id)));
    }
    // Chat saves the open project in place; a `path` would be Save As, which stays the user's step.
    if spec.id == SAVE && params.get("path").is_some_and(|p| !p.is_null()) {
        return Err(bad(CMD, "Chat saves the project in place only: leave out `path` (Save As and Save a Copy are the user's steps)"));
    }
    let params = if params.is_null() { json!({}) } else { params.clone() };
    let hint = || format!("`{}` takes {}", spec.id, spec.params);
    if !params.is_object() {
        return Err(bad(CMD, format!("params must be an object; {}", hint())));
    }
    if params.to_string().len() > 64 * 1024 {
        return Err(bad(CMD, "params are limited to 64 KiB"));
    }
    let risk = if spec.id == crate::edit_apply::APPLY { apply_risk(&params)? } else { risk };
    if risk != "read" {
        if s.mixrec.active() || s.mcrec.active() {
            return Err(bad(CMD, "stop live mixer or multicamera recording before the chat changes anything"));
        }
        crate::assistant_parameters::validate_proposal(spec.id, &params).map_err(|e| bad(CMD, format!("{e}; {}", hint())))?;
        crate::assistant_capabilities_edit::validate(spec.id, &params).map_err(|e| bad(CMD, format!("{e}; {}", hint())))?;
        if spec.id == "podcast.graphic.importScene" && params.get("item").is_some() && params.get("expectedRevision").and_then(Value::as_u64).is_none() {
            return Err(bad(CMD, "regenerating a graphic needs expectedRevision from inspect_graphic"));
        }
        crate::assistant_guard::direct_edit_blocked(s)?;
    }
    if !s.is_enabled(spec.id) && !enabled_with_named(s, spec, &params) {
        let why = (spec.enabled)(s).err().unwrap_or_else(|| "it is turned off in this app".into());
        return Err(bad(CMD, format!("`{}` ({}) is not available right now: {why}", spec.id, spec.label)));
    }
    Ok(Checked { id: spec.id, label: spec.label, risk, params })
}

/// Whether a command that wants a selection is available once the clips or captions its params name are selected,
/// as `Session::execute` selects them before it runs (`clip.enable {clips}` with nothing selected). Probed on a copy.
fn enabled_with_named(s: &Session, spec: &crate::commands::CommandSpec, params: &Value) -> bool {
    let ids = |many: &str, one: &str| -> Vec<u64> {
        match (params.get(many), params.get(one)) {
            (Some(Value::Array(a)), _) => a.iter().filter_map(Value::as_u64).take(10_000).collect(),
            (_, Some(c)) => c.as_u64().into_iter().collect(),
            _ => Vec::new(),
        }
    };
    let (clips, captions) = (ids("clips", "clip"), ids("captions", "caption"));
    if clips.is_empty() && captions.is_empty() {
        return false;
    }
    let mut probe = crate::podcast_assistant::snapshot_session(s);
    if !clips.is_empty() {
        probe.state.selection = clips.into_iter().map(assembly_project::ClipId).collect();
    }
    if !captions.is_empty() {
        probe.state.caption_selection = captions.into_iter().map(assembly_project::ClipId).collect();
    }
    (spec.enabled)(&probe).is_ok()
}

/// Runs a read: through the vetted read endpoint, which also bounds the result.
pub fn read(s: &mut Session, checked: &Checked) -> Result<Value> {
    // A stage workflow read (find/status, checked above) runs the workflow's runner and answers its JSON.
    if checked.id == "workflow.stages" {
        let result = s.execute(checked.id, checked.params.clone())?;
        if result.to_string().len() > 1024 * 1024 {
            return Err(bad(CMD, "the stage workflow status exceeds 1 MiB"));
        }
        return Ok(result);
    }
    s.execute("podcast.assistant.query", json!({"id":checked.id,"params":checked.params})).map(|mut v| v["result"].take())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_command_has_a_class_and_the_lists_are_consistent() {
        for c in crate::commands::command_specs() {
            assert!(CLASSES.contains(&command_risk(c.id)), "{}", c.id);
        }
        let class = |id| command_risk(id);
        assert_eq!(
            [class("assistant.transcript"), class("clip.rename"), class("effects.setParam"), class("podcast.graphic.command")],
            ["read", "small", "small", "small"]
        );
        assert_eq!([class("transcript.removeFillers"), class("sequence.settings")], ["big", "big"]);
        assert_eq!([class("playhead.set"), class("playhead.nextEdit")], ["view", "view"]);
        assert_eq!([class("export.quick"), class("captions.delete"), class("file.exportEdl"), class("footage.deepAnalysis")], ["outward"; 4]);
        assert_eq!([class("source.overwrite"), class("trim.rippleNext"), class("effects.remove")], ["outward"; 3]);
        assert_eq!([class("prefs.set"), class("edit.undo"), class("podcast.assistant.apply"), class("workflow.authored")], ["blocked"; 4]);
        assert_eq!([class("file.open"), class("file.revert"), class("file.saveAs"), class("file.saveCopy"), class("demo.light")], ["blocked"; 5]);
        assert_eq!(class("file.save"), "small");
        assert_eq!([class("markers.goNext"), class("markers.goPrev"), class("markers.goToIn"), class("markers.goToOut")], ["view"; 4]);
        assert_eq!([class("markers.goToSplitVideoIn"), class("markers.goToSplitAudioOut")], ["view"; 2]);
        assert_eq!([class("edit.rippleDelete"), class("edit.clear"), class("sequence.lift")], ["outward"; 3]);
        assert_eq!([class("edit.copy"), class("no.such.command")], ["ask", "ask"]);
    }

    /// The generated table is sorted (the lookup is a binary search) and holds every registered command and setting,
    /// so a command added without regenerating fails here instead of quietly asking.
    #[test]
    fn the_kind_table_is_sorted_and_complete() {
        assert!(kinds::KINDS.windows(2).all(|w| w[0].0 < w[1].0), "assistant_kinds.rs is not sorted; regenerate it");
        let missing: Vec<&str> = crate::commands::command_specs().iter().map(|c| c.id).filter(|id| kinds::kind(id).is_none()).collect();
        assert!(missing.is_empty(), "commands with no kind (run node scripts/generate-action-tree.mjs in apps/editor): {missing:?}");
        let settings: Vec<&str> = crate::settings::fields().into_iter().map(|f| f.1.key).filter(|k| kinds::kind(&format!("setting:{k}")).is_none()).collect();
        assert!(settings.is_empty(), "settings with no kind: {settings:?}");
    }

    #[test]
    fn the_transcript_is_never_deleted_or_replaced_but_captions_ask() {
        assert_eq!(command_risk("transcript.delete"), "blocked");
        assert_eq!(command_risk("transcript.import"), "blocked");
        let alias = crate::deprecated::ALIASES[0].0; // transcript.set runs transcript.import
        assert_eq!(command_risk(alias), "blocked");
        assert_eq!(command_risk("captions.delete"), "outward");
        assert!(blocked_reason("transcript.delete").contains("never deletes or replaces the transcript"));
    }

    #[test]
    fn check_explains_how_to_fix_a_call() {
        let mut s = Session::default();
        s.open_test_fixture().expect("fixture");
        let err = |id: &str, p: Value| check(&s, id, &p).err().map(|e| e.to_string()).unwrap_or_default();
        assert!(err("timeline.razr", json!({})).contains("search_commands"));
        assert!(err("prefs.set", json!({})).contains("set_setting"));
        assert!(err("workflow.authored", json!({})).contains("propose_plan"));
        assert!(err("clip.rename", json!([1])).contains("takes"));
        assert!(err("timeline.setTrack", json!({"track":"V1","volumeDb":"loud"})).contains("timeline.setTrack"));
        assert!(err("sequence.extract", json!({})).contains("not available right now"), "disabled commands say why");
        assert!(err("file.save", json!({"path":"/tmp/elsewhere.assembly"})).contains("in place only"), "Save As stays the user's");
        assert_eq!(check(&s, "file.save", &json!({})).map(|c| c.risk).ok(), Some("small"));
        let ok = check(&s, "clip.rename", &Value::Null).expect("null params become {}");
        assert_eq!((ok.risk, ok.label, ok.params.clone()), ("small", "Rename…", json!({})));
    }

    /// Chat's `edit.apply`: each line passes its own checks, the change asks as its strictest line (at least big),
    /// and saving or writing files stays the user's step.
    #[test]
    fn chat_apply_is_checked_line_by_line() {
        let mut s = Session::default();
        s.open_test_fixture().expect("fixture");
        let risk = |p: Value| check(&s, "edit.apply", &p).map(|c| c.risk).map_err(|e| e.to_string());
        assert_eq!(risk(json!({"lines":[["clip.rename",{"item":1,"name":"a"}]]})), Ok("big"));
        assert_eq!(risk(json!({"lines":[["clip.rename",{"item":1,"name":"a"}],["sequence.rippleDelete",{"from":0,"to":1}]]})), Ok("outward"));
        assert!(risk(json!({"lines":[["file.save",{}]]})).is_err_and(|e| e.contains("line 1") && e.contains("File menu")));
        assert!(risk(json!({"lines":[["transcript.set",{}]]})).is_err_and(|e| e.contains("never deletes or replaces the transcript")));
        assert!(risk(json!({"lines":[["clip.rename",{"item":1,"name":"a"}]],"save":true})).is_err_and(|e| e.contains("does not save")));
        assert!(risk(json!({"lines":[["clip.rename",{"item":1,"name":"a"}]],"out":"/tmp/x"})).is_err_and(|e| e.contains("writes no files")));
        assert!(risk(json!({"lines":[["no.such",{}]]})).is_err_and(|e| e.contains("search_commands")));
    }

    /// Stage workflows: Chat reads and changes one rule; running, exporting, importing and stills are the tab's.
    #[test]
    fn chat_reads_stage_workflows_and_changes_rules_but_never_runs_them() {
        let mut s = Session::default();
        s.open_test_fixture().expect("fixture");
        let risk = |p: Value| check(&s, "workflow.stages", &p).map(|c| c.risk).map_err(|e| e.to_string());
        assert_eq!(risk(json!({"op":"status","run_dir":"/tmp/run"})), Ok("read"));
        assert_eq!(risk(json!({"op":"find"})), Ok("read"));
        assert_eq!(risk(json!({"op":"set","run_dir":"/tmp/run","rule":"r","value":3})), Ok("small"));
        assert_eq!(risk(json!({"op":"reset","run_dir":"/tmp/run","rule":"r"})), Ok("small"));
        for op in ["run", "export", "import", "image", "nope"] {
            assert!(risk(json!({"op":op,"run_dir":"/tmp/run"})).is_err_and(|e| e.contains("press Re-run")), "{op}");
        }
        assert!(risk(json!({"op":"status","run_dir":"/tmp/run","port":1})).is_err_and(|e| e.contains("takes only")));
        assert_eq!(command_risk("workflow.stages"), "small");
    }

    #[test]
    fn reads_go_through_the_vetted_read_endpoint() {
        let mut s = Session::default();
        s.open_test_fixture().expect("fixture");
        let checked = check(&s, "assistant.timelineOutline", &json!({"from":0,"to":30})).expect("read");
        assert_eq!(checked.risk, "read");
        let revision = s.revision;
        let out = read(&mut s, &checked).expect("outline");
        assert!(out["clips"].as_array().is_some_and(|c| !c.is_empty()), "{out}");
        assert_eq!(s.revision, revision);
    }

    /// The Assistant Lab's command fixture (tools/assistant-lab/assets/command-registry.json) is this registry's own
    /// output: `APPA_COMMAND_FIXTURE=<path> cargo test -p assembly-engine --lib command_lab_fixture -- --ignored`.
    #[test]
    #[ignore = "writes the Assistant Lab fixture when APPA_COMMAND_FIXTURE is set"]
    fn command_lab_fixture() {
        let Some(path) = std::env::var_os("APPA_COMMAND_FIXTURE") else { return };
        let mut s = Session::default();
        s.open_test_fixture().expect("fixture");
        let rows: Vec<Value> = crate::commands::command_specs()
            .iter()
            .map(|c| json!({"id":c.id,"label":c.label,"menu":c.menu,"params":c.params,"risk":command_risk(c.id),"enabled":s.is_enabled(c.id)}))
            .collect();
        let note =
            "Generated by assistant_risk.rs command_lab_fixture: every registry command with its risk class; enabled is for the engine's test fixture project.";
        std::fs::write(path, serde_json::to_string(&json!({"_fixture":note,"commands":rows})).expect("json")).expect("write");
    }
}
