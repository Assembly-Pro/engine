//! `judgment.edit`, the "Edit with judgment" step (framework middle-layer spec, section 4).
//!
//! The AI decides only at the step's authoring point (the webview's Decide button, `judgment-edit.js`): it
//! writes a plan, saved verbatim as a new file (`ai_save_bundle`) and set as the step's `path`, together with
//! `decided_for`, the fingerprint of the transcripts it was decided on. The runtime never calls AI. It reads the
//! plan, resolves every moment reference with the precision tool ([`super::moment_ref`]) against the timeline
//! as it is now, checks scope and allowed actions, previews the edits on a scratch copy and proposes them for
//! review. `native.apply` replays the same commands on a scratch copy and lands them as one Undo.
//!
//! Replay versus re-decide (product decision, 2026-11-04): a rerun on the same episode replays the stored plan; when the
//! transcripts differ from `decided_for` (a new transcript, or a new episode) the step stops with
//! `decision_stale` and needs a fresh decision. An empty `path` stops with `decision_required`.
//!
//! Plan file (version 1):
//! ```json
//! {"version":1,"edits":[
//!   {"action":"sequence.extract","from":{"quote":"so before we start"},"to":{"quote":"the real problem","edge":"before"},"note":"false start"},
//!   {"action":"markers.add","at":{"quote":"I started Northwind"}}]}
//! ```
//! Positions are moment references only; `params` never carries a time, clip or item.
//!
//! Marker text is never the AI's (decision 3): every removed passage gets a `Removed (<step>): ...` marker at its cut
//! point and a planned marker is `Marked (<step>): ...`, both templated from the step id and transcript words
//! ([`super::decision_markers`]). A plan's `note` stays step data in the review only. Older plans that still carry a
//! marker `name`, `comment` or `color` are accepted; those values are ignored.
use super::moment_ref::{self, Edge, MomentRange, MomentRef, Tolerances};
use crate::Session;
use assembly_edit::transcript::SeqWord;
use assembly_time::{FrameRate, Tick, TimeRange};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

/// Editor actions a judgment step may run (its `emits`). `markers.setInOut` / `markers.clearInOut` are the
/// plumbing that gives extract and lift their range. All are audited `PROJECT_EDITS`.
pub const EMITS: &[&str] =
    &["sequence.extract", "sequence.lift", "timeline.razor", "markers.add", "podcast.graphic.importScene", "markers.setInOut", "markers.clearInOut"];
/// Plan actions: (id, takes a from/to range, allowed params, summary label).
/// ponytail: trim/roll/slip/move address clips by id, which plans cannot name; add them when a moment-based form exists.
const ACTIONS: &[(&str, bool, &[&str], &str)] = &[
    ("sequence.extract", true, &[], "Remove passage"),
    ("sequence.lift", true, &[], "Lift passage (leave a gap)"),
    ("timeline.razor", false, &["track", "linked"], "Add cut"),
    ("markers.add", false, &["durationFrames"], "Add marker"),
    ("podcast.graphic.importScene", false, &["scene", "name"], "Place graphic"),
];
const MAX_EDITS: usize = 64;
const MAX_PLAN_BYTES: u64 = 1 << 20;

type Fail = (&'static str, String);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    version: u32,
    edits: Vec<PlanEdit>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlanEdit {
    action: String,
    #[serde(default)]
    from: Option<MomentRef>,
    #[serde(default)]
    to: Option<MomentRef>,
    #[serde(default)]
    at: Option<MomentRef>,
    #[serde(default)]
    params: Map<String, Value>,
    #[serde(default)]
    note: Option<String>,
}

/// Fingerprint of the transcripts heard in `words`: changes with a new transcript or a different episode,
/// never with timeline edits (those re-resolve the quotes instead).
pub fn fingerprint(s: &Session, words: &[SeqWord]) -> String {
    let heard: BTreeMap<_, _> = words.iter().filter_map(|w| s.project.transcripts.get(&w.item).map(|t| (w.item.0, t.words.as_slice()))).collect();
    format!("{:x}", Sha256::digest(serde_json::to_vec(&heard).unwrap_or_default()))
}

/// The step's range from its settings: `whole`, `first_seconds` / `last_seconds` (`scope_seconds`) or
/// `between` (`scope_from` quote through `scope_to` quote).
fn scope(words: &[SeqWord], duration: Tick, settings: &Value, rate: FrameRate) -> Result<(TimeRange, Value), Fail> {
    let all = TimeRange::from_bounds(Tick::ZERO, duration);
    let seconds = || {
        settings["scope_seconds"]
            .as_f64()
            .filter(|n| n.is_finite() && *n > 0.0)
            .map(Tick::from_seconds_f64)
            .ok_or(("invalid_settings", "Set the range length in seconds".to_string()))
    };
    let range = match settings["scope"].as_str().unwrap_or("whole") {
        "whole" => all,
        "first_seconds" => TimeRange::from_bounds(Tick::ZERO, seconds()?.min(duration)),
        "last_seconds" => TimeRange::from_bounds((duration - seconds()?).max(Tick::ZERO), duration),
        "between" => {
            let quote = |key: &str| {
                settings[key].as_str().filter(|q| !q.trim().is_empty()).map(|q| MomentRef { quote: q.into(), occurrence: None, near_seconds: None, edge: None })
            };
            let (Some(from), Some(to)) = (quote("scope_from"), quote("scope_to")) else {
                return Err(("invalid_settings", "Set the words the range starts and ends with".into()));
            };
            return match moment_ref::resolve_range(words, all, &MomentRange { from, to }, rate, Tolerances::default()) {
                Ok((range, report)) => Ok((range, json!({"start_seconds":range.start.seconds(),"end_seconds":range.end().seconds(),"refs":report}))),
                Err(failed) => Err((
                    "scope",
                    format!(
                        "The range could not be found:\n{}",
                        failed.iter().map(|r| format!("- {}", moment_ref::describe_failure(r))).collect::<Vec<_>>().join("\n")
                    ),
                )),
            };
        }
        other => return Err(("invalid_settings", format!("Unknown range: {other}"))),
    };
    Ok((range, json!({"start_seconds":range.start.seconds(),"end_seconds":range.end().seconds()})))
}

fn bound_words(s: &Session, binding: &Value) -> Result<(Vec<SeqWord>, Tick), Fail> {
    if s.state.active_sequence.map(|id| id.0) != binding["sequence"].as_u64() {
        return Err(("wrong_sequence", "Open the bound sequence".into()));
    }
    let q = s.active_sequence().ok_or(("missing_input", "Open a sequence".to_string()))?;
    let words = assembly_edit::transcript::sequence_words(q, &s.project.transcripts);
    if words.is_empty() {
        return Err(("missing_input", "Edit with judgment needs a transcript of this sequence. Import a transcript first.".into()));
    }
    Ok((words, q.duration()))
}

/// `judgment_context` (webview, before Decide): the real data the prompt is built from.
pub fn context(s: &Session, p: &Value) -> Result<Value, Fail> {
    let binding = json!({"sequence":s.state.active_sequence.map(|id| id.0)});
    let (words, duration) = bound_words(s, &binding)?;
    let (range, report) = scope(&words, duration, &p["settings"], s.sequence_rate())?;
    // A little context either side of the range; ponytail: fixed 10 s margin and 20000-word cap.
    let margin = Tick::from_seconds_f64(10.0);
    let near: Vec<Value> = words
        .iter()
        .filter(|w| w.end > range.start - margin && w.start < range.end() + margin)
        .take(20000)
        .map(|w| json!({"text":w.text,"start":w.start.seconds(),"end":w.end.seconds(),"speaker":w.speaker,"in_range":w.start >= range.start && w.end <= range.end()}))
        .collect();
    let actions: Vec<Value> = ACTIONS.iter().map(|(id, ranged, params, label)| json!({"action":id,"label":label,"range":ranged,"params":params})).collect();
    Ok(json!({"fingerprint":fingerprint(s, &words),"scope":report,"duration_seconds":duration.seconds(),"words":near,"actions":actions,"max_edits":MAX_EDITS}))
}

struct Step {
    at: Tick,
    range: Option<TimeRange>,
    action: &'static str,
    commands: Vec<Value>,
    view: Value,
}

/// The adapter: read and check the saved plan, resolve it against the timeline now, preview it on a scratch
/// copy and return the `judgment-plan` proposal.
/// `step` is the node id: it names the step in marker text and owns its markers across reruns.
pub fn plan(s: &Session, binding: &Value, settings: &Value, step_id: &str) -> Result<Value, Fail> {
    let (words, duration) = bound_words(s, binding)?;
    let path = std::path::PathBuf::from(settings["path"].as_str().unwrap_or(""));
    if path.as_os_str().is_empty() {
        return Err(("decision_required", "Press Decide. The AI decides these edits once; this step then replays them and never calls AI itself.".into()));
    }
    let print = fingerprint(s, &words);
    if settings["decided_for"].as_str() != Some(print.as_str()) {
        return Err((
            "decision_stale",
            "The transcript is not the one these edits were decided on (new transcript or another episode). Press Decide again.".into(),
        ));
    }
    if !path.is_absolute() || !path.is_file() {
        return Err(("decision_required", format!("The saved decision is missing: {}. Press Decide again.", path.display())));
    }
    if std::fs::metadata(&path).map_err(|e| ("plan", e.to_string()))?.len() > MAX_PLAN_BYTES {
        return Err(("plan", "The saved decision exceeds 1 MB".into()));
    }
    let bytes = std::fs::read(&path).map_err(|e| ("plan", format!("{}: {e}", path.display())))?;
    let sha256 = format!("{:x}", Sha256::digest(&bytes));
    let plan: Plan = serde_json::from_slice(&bytes).map_err(|e| ("plan", format!("The saved decision is not a valid plan: {e}. Press Decide again.")))?;
    if plan.version != 1 {
        return Err(("plan", format!("Unsupported plan version {}", plan.version)));
    }
    if plan.edits.is_empty() || plan.edits.len() > MAX_EDITS {
        return Err(("plan", format!("A plan has 1 to {MAX_EDITS} edits; this one has {}", plan.edits.len())));
    }
    let rate = s.sequence_rate();
    let (range, scope_report) = scope(&words, duration, settings, rate)?;
    let mut problems = vec![];
    let mut steps = vec![];
    for (i, edit) in plan.edits.iter().enumerate() {
        match step(&words, range, rate, edit, step_id) {
            Ok(step) => steps.push(step),
            Err(reasons) => problems.extend(reasons.into_iter().map(|r| format!("- edit {} ({}): {r}", i + 1, edit.action))),
        }
    }
    let mut ranges: Vec<_> = steps.iter().filter_map(|st| st.range.map(|r| (r, st.action))).collect();
    ranges.sort_by_key(|(r, _)| r.start);
    for pair in ranges.windows(2) {
        if pair[1].0.start < pair[0].0.end() {
            problems.push(format!("- two passages overlap at {:.2} s", pair[1].0.start.seconds()));
        }
    }
    for st in steps.iter().filter(|st| st.range.is_none()) {
        if ranges.iter().any(|(r, _)| r.start < st.at && st.at < r.end()) {
            problems.push(format!("- {} at {:.2} s falls inside a passage the plan removes", st.action, st.at.seconds()));
        }
    }
    if !problems.is_empty() {
        return Err(("judgment_plan", format!("The plan does not fit this timeline. Press Decide again to send these reasons:\n{}", problems.join("\n"))));
    }
    let views: Vec<Value> = steps.iter().map(|st| st.view.clone()).collect();
    // Passages right to left, so earlier positions do not shift; then the point edits, moved back by the removed
    // passages before them (independent of the ripple-markers preference).
    let removed: Vec<TimeRange> = steps.iter().filter(|st| st.action == "sequence.extract").filter_map(|st| st.range).collect();
    for st in steps.iter_mut().filter(|st| st.range.is_none()) {
        let shift = removed.iter().filter(|r| r.end() <= st.at).fold(Tick::ZERO, |sum, r| sum + r.duration);
        if let Some(command) = st.commands.first_mut() {
            command["params"]["time"] = json!((st.at - shift).0);
        }
    }
    // A removal marker at each passage's cut point, after the removals before it.
    let owner = super::decision_markers::owner(step_id);
    let mut markers = vec![];
    for r in steps.iter().filter_map(|st| st.range) {
        let shift = removed.iter().filter(|x| x.end() <= r.start).fold(Tick::ZERO, |sum, x| sum + x.duration);
        let said = words.iter().filter(|w| w.start >= r.start && w.end <= r.end()).map(|w| w.text.as_str());
        let name = super::decision_markers::removed(step_id, said, r.duration);
        markers.push(
            json!({"id":"markers.add","params":{"time":(r.start - shift).0,"name":name,"comment":owner,"color":super::decision_markers::REMOVED.name()}}),
        );
    }
    steps.sort_by(|a, b| a.range.is_none().cmp(&b.range.is_none()).then(b.at.cmp(&a.at)));
    let mut commands: Vec<Value> = steps.iter().flat_map(|st| st.commands.clone()).collect();
    commands.extend(markers);
    if steps.iter().any(|st| st.range.is_some()) {
        let q = s.active_sequence().ok_or(("missing_input", "Open a sequence".to_string()))?;
        commands.push(match (q.mark_in, q.mark_out) {
            (Some(a), Some(b)) => json!({"id":"markers.setInOut","params":{"in":a.0,"out":b.0}}),
            _ => json!({"id":"markers.clearInOut","params":{}}),
        });
    }
    let mut proposal = json!({"kind":"judgment-plan","binding":binding,"step":owner,"path":path,"sha256":sha256,"fingerprint":print,
        "instruction":settings["instruction"],"target_seconds":settings["target_seconds"],"scope":scope_report,"edits":views,"commands":commands});
    // Preview on a scratch copy: the same commands apply will run; nothing reaches the editor.
    let mut work = crate::podcast_assistant::snapshot(s);
    run(&mut work, &proposal).map_err(|e| ("judgment_plan", format!("The plan cannot be applied: {e}. Press Decide again.")))?;
    let after = work.active_sequence().map(|q| q.duration()).unwrap_or(duration);
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for st in &steps {
        *counts.entry(ACTIONS.iter().find(|a| a.0 == st.action).map_or(st.action, |a| a.3)).or_default() += 1;
    }
    // Spec 6.2: every planned judgment edit goes to missing-tools.jsonl (instruction, scope, action counts).
    crate::assistant_guard::append(s, "judgment", json!({"instruction":settings["instruction"],"scope":scope_report,"actions":counts}));
    let what: Vec<String> = counts.iter().map(|(label, n)| format!("{label}: {n}")).collect();
    proposal["summary"] = json!(format!("{}. Length {:.1} s -> {:.1} s.", what.join("; "), duration.seconds(), after.seconds()));
    proposal["before"] = json!({"duration_seconds":duration.seconds()});
    proposal["after"] = json!({"duration_seconds":after.seconds()});
    Ok(proposal)
}

/// Resolve one plan edit to native commands, or list why it cannot.
fn step(words: &[SeqWord], scope: TimeRange, rate: FrameRate, edit: &PlanEdit, step_id: &str) -> Result<Step, Vec<String>> {
    let Some(&(action, ranged, allowed, _)) = ACTIONS.iter().find(|a| a.0 == edit.action) else {
        return Err(vec![format!("not an allowed action; use one of {}", ACTIONS.iter().map(|a| a.0).collect::<Vec<_>>().join(", "))]);
    };
    let mut params = edit.params.clone();
    if action == "markers.add" {
        // Older plans named their markers; marker text is templated now, so those values are dropped.
        for key in ["name", "comment", "color"] {
            params.remove(key);
        }
    }
    if let Some(key) = params.keys().find(|k| !allowed.contains(&k.as_str())) {
        return Err(vec![format!("parameter `{key}` is not allowed (positions come from quotes only)")]);
    }
    let tol = Tolerances::default();
    let failed = |reports: Vec<Value>| reports.iter().map(moment_ref::describe_failure).collect::<Vec<_>>();
    let note = edit.note.as_deref().map(|n| n.chars().take(500).collect::<String>());
    if ranged {
        let (Some(from), Some(to), None) = (&edit.from, &edit.to, &edit.at) else {
            return Err(vec!["needs `from` and `to` quotes and no `at`".into()]);
        };
        let (range, refs) = moment_ref::resolve_range(words, scope, &MomentRange { from: from.clone(), to: to.clone() }, rate, tol).map_err(failed)?;
        // The Out mark is the last frame kept inside the range (In/Out are inclusive).
        let out = range.end() - rate.frame_duration();
        let commands = vec![json!({"id":"markers.setInOut","params":{"in":range.start.0,"out":out.0}}), json!({"id":action,"params":params})];
        let view = json!({"action":action,"note":note,"start_seconds":range.start.seconds(),"end_seconds":range.end().seconds(),"refs":refs});
        Ok(Step { at: range.start, range: Some(range), action, commands, view })
    } else {
        let (None, None, Some(at)) = (&edit.from, &edit.to, &edit.at) else {
            return Err(vec!["needs one `at` quote and no `from`/`to`".into()]);
        };
        let point = moment_ref::resolve(words, scope, at, Edge::Start, rate, tol).map_err(|r| failed(vec![r]))?;
        params.insert("time".into(), json!(point.at.0));
        if action == "markers.add" {
            let said = super::decision_markers::quote(words.iter().filter(|w| w.start >= point.at).take(3).map(|w| w.text.as_str()));
            params.insert("name".into(), json!(format!("Marked ({}): {said}", super::decision_markers::step_label(step_id))));
            params.insert("comment".into(), json!(super::decision_markers::owner(step_id)));
            params.insert("color".into(), json!(super::decision_markers::MARKED.name()));
        }
        let view = json!({"action":action,"note":note,"at_seconds":point.at.seconds(),"refs":{"at":point.report}});
        Ok(Step { at: point.at, range: None, action, commands: vec![json!({"id":action,"params":params})], view })
    }
}

/// Run a proposal's commands in `work`, refusing anything outside `EMITS` or the audited project edits.
/// Same allow-list and parameter contracts as `podcast_assistant::apply_batch`, run directly on the caller's scratch
/// or candidate session (apply_batch would take its own snapshot); the raw-action guard is for the public
/// `podcast.assistant.apply`, which this never goes through.
fn run(work: &mut Session, proposal: &Value) -> crate::Result<()> {
    // A rerun replaces the markers this step made before.
    if let Some(owner) = proposal["step"].as_str() {
        super::decision_markers::replace(work, owner, vec![])?;
    }
    for c in proposal["commands"].as_array().into_iter().flatten() {
        let id = c["id"].as_str().unwrap_or("");
        if !EMITS.contains(&id) || !crate::podcast_assistant::project_edit(id) {
            return Err(crate::commands::bad("judgment.edit", format!("`{id}` is not an allowed editor action")));
        }
        crate::assistant_parameters::validate_proposal(id, &c["params"])?;
        work.execute(id, c["params"].clone())?;
    }
    Ok(())
}

/// `native.apply` arm for `judgment-plan`: replay the reviewed commands in the candidate session.
pub fn apply(work: &mut Session, proposal: &Value) -> crate::Result<Value> {
    run(work, proposal)?;
    Ok(json!({"sequence":proposal["binding"]["sequence"],"edits":proposal["edits"].as_array().map_or(0, Vec::len),"plan_sha256":proposal["sha256"]}))
}
