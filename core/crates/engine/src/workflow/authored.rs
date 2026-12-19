//! Native host for authored workflows. The saved journal is not a timeline.
use super::{
    authored_definition::{self as definition, Definition, Result, fault},
    execution::{Artifact, MAX_BYTES, Run, Status, Token},
};
use crate::{
    Session,
    commands::{CommandSpec, always},
};
use assembly_project::ItemId;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    path::Path,
};

pub const CONTRACT: &str = "appa.workflow-panel/1";
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub project_path: String,
    pub sequence: u64,
    pub episode_id: String,
    pub transcript_sha256: String,
    pub analysis_sha256: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Candidate {
    pub id: String,
    pub label: String,
    pub start: f64,
    pub end: f64,
    pub transcript: String,
    pub source: Value,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Approval {
    pub token: String,
    pub run_revision: u64,
    pub project_revision: u64,
    pub project_hash: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Intent {
    pub before_hash: String,
    pub after_hash: String,
    pub result: Value,
    #[serde(default)]
    pub result_hash: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PassReceipt {
    pub pass_number: u32,
    pub definition: Definition,
    pub binding: Binding,
    pub decisions: BTreeMap<String, String>,
    pub applied_candidates: Vec<Candidate>,
    pub intent: Intent,
}
fn first_pass() -> u32 {
    1
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Snapshot {
    pub version: u32,
    pub run_id: String,
    pub revision: u64,
    pub definition: Definition,
    pub binding: Binding,
    pub run: Run,
    pub baseline_hash: String,
    pub candidates: Vec<Candidate>,
    pub decisions: BTreeMap<String, String>,
    pub approval: Option<Approval>,
    pub intent: Option<Intent>,
    #[serde(default = "first_pass")]
    pub pass_number: u32,
    #[serde(default)]
    pub history: Vec<PassReceipt>,
    #[serde(default)]
    pub previous_removals: Vec<Candidate>,
}
fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
struct HashWriter(Sha256);
impl Write for HashWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.update(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
fn project_hash(s: &Session) -> Result<String> {
    let mut writer = HashWriter(Sha256::new());
    // Native Save persists the last open tab; navigation is not an editorial change.
    let mut project = (*s.project).clone();
    project.last_active_sequence = None;
    serde_json::to_writer(&mut writer, &project).map_err(|e| fault("native_state", "project", e.to_string()))?;
    Ok(format!("{:x}", writer.0.finalize()))
}
// Completed receipts use scoped evidence. Active approval/reconciliation still use
// the exact whole-project hash, including all unrelated native edits.
fn result_hash(s: &Session, result: &Value) -> Result<Option<String>> {
    let Some(id) = result["sequence"].as_u64().map(ItemId) else { return Ok(None) };
    let Some(sequence) = s.project.sequence(id) else { return Ok(None) };
    let Some(record) = s.project.podcast_episodes.get(&id) else { return Ok(None) };
    let media_ids: BTreeSet<_> = sequence.all_tracks().flat_map(|t| t.items.iter().map(|clip| clip.item)).collect();
    let media: BTreeMap<_, _> = media_ids.iter().map(|id| (id, s.project.items.get(id))).collect();
    let bytes = serde_json::to_vec(&(s.project.items.get(&id), record, media)).map_err(|e| fault("native_state", "result", e.to_string()))?;
    Ok(Some(hash(&bytes)))
}
fn result_state(s: &Session, intent: &Intent) -> Result<&'static str> {
    let current = result_hash(s, &intent.result)?;
    if current.is_none() {
        return Ok("missing");
    }
    let unchanged = match &intent.result_hash {
        Some(expected) => current.as_ref() == Some(expected),
        None => project_hash(s)? == intent.after_hash,
    };
    Ok(if unchanged { "unchanged" } else { "modified" })
}
fn normalize_decisions(snap: &mut Snapshot) {
    snap.decisions.retain(|id, _| snap.candidates.iter().any(|c| &c.id == id));
    for candidate in &snap.candidates {
        snap.decisions.entry(candidate.id.clone()).or_insert_with(|| "later".into());
    }
}
fn cumulative_ids(snap: &Snapshot) -> (BTreeSet<String>, BTreeSet<String>, BTreeSet<String>) {
    let previous: BTreeSet<_> = snap.previous_removals.iter().map(|c| c.id.clone()).collect();
    let new: BTreeSet<_> = snap.candidates.iter().filter(|c| snap.decisions.get(&c.id).is_some_and(|d| d == "approved")).map(|c| c.id.clone()).collect();
    let all = previous.union(&new).cloned().collect();
    (previous, new, all)
}
fn check_decisions(snap: &Snapshot, decisions: &BTreeMap<String, String>) -> Result<()> {
    if decisions.iter().any(|(id, decision)| !snap.candidates.iter().any(|c| &c.id == id) || !["approved", "skipped", "later"].contains(&decision.as_str())) {
        return Err(fault("invalid_decisions", "decisions", "Use current candidate IDs and approved, skipped or later"));
    }
    Ok(())
}
fn validate_pass_history(snap: &Snapshot) -> Result<()> {
    let invalid = || fault("invalid_journal", "history", "Inconsistent saved pass evidence");
    let mut cumulative: BTreeMap<&str, &Candidate> = BTreeMap::new();
    for (index, receipt) in snap.history.iter().enumerate() {
        if receipt.pass_number as usize != index + 1 || receipt.binding != snap.binding || receipt.applied_candidates.len() > 20000 {
            return Err(invalid());
        }
        let next: BTreeMap<_, _> = receipt.applied_candidates.iter().map(|c| (c.id.as_str(), c)).collect();
        if next.len() != receipt.applied_candidates.len()
            || cumulative.iter().any(|(id, candidate)| next.get(id) != Some(candidate))
            || receipt
                .decisions
                .iter()
                .any(|(id, decision)| cumulative.contains_key(id.as_str()) || !["approved", "skipped", "later"].contains(&decision.as_str()))
        {
            return Err(invalid());
        }
        let added: BTreeSet<_> = next.keys().filter(|id| !cumulative.contains_key(**id)).copied().collect();
        let approved: BTreeSet<_> = receipt.decisions.iter().filter(|(_, decision)| *decision == "approved").map(|(id, _)| id.as_str()).collect();
        if added.is_empty() || added != approved {
            return Err(invalid());
        }
        cumulative = next;
    }
    let carried: BTreeMap<_, _> = snap.previous_removals.iter().map(|c| (c.id.as_str(), c)).collect();
    if carried.len() != snap.previous_removals.len()
        || carried != cumulative
        || snap.history.last().is_some_and(|receipt| receipt.applied_candidates != snap.previous_removals)
    {
        return Err(invalid());
    }
    let ids: BTreeSet<_> = snap.candidates.iter().map(|c| c.id.as_str()).collect();
    if snap.candidates.len() > 2000 || ids.len() != snap.candidates.len() || ids.iter().any(|id| carried.contains_key(id)) {
        return Err(fault("invalid_journal", "candidates", "Invalid or previously removed candidate IDs"));
    }
    check_decisions(snap, &snap.decisions).map_err(|e| fault("invalid_journal", e.field, e.message))?;
    Ok(())
}
fn decode<T: serde::de::DeserializeOwned>(v: &Value, field: &str) -> Result<T> {
    serde_json::from_value(v.get(field).cloned().unwrap_or(Value::Null)).map_err(|e| fault("invalid_request", field, e.to_string()))
}
fn core<T>(r: std::result::Result<T, String>) -> Result<T> {
    r.map_err(|e| fault("run_state", "run", e))
}
fn native<T>(r: crate::Result<T>) -> Result<T> {
    r.map_err(|e| fault("native_rejected", "project", e.to_string()))
}
fn path(s: &Session) -> Result<String> {
    let path = s
        .path
        .as_ref()
        .filter(|p| Path::new(p).is_absolute())
        .ok_or_else(|| fault("save_required", "binding.project_path", "Save the native project to an absolute path first"))?;
    Ok(format!("{path}.fcauthored-workflow.json"))
}
fn documents(s: &Session, sequence: u64) -> Result<(&str, &str)> {
    let record = s
        .project
        .podcast_episodes
        .get(&ItemId(sequence))
        .ok_or_else(|| fault("missing_input", "binding.sequence", "No imported native episode at this sequence"))?;
    if record.source_sequence.is_some() {
        return Err(fault("invalid_source", "binding.sequence", "Bind an intact source sequence, not an already edited result"));
    }
    let transcript =
        record.documents.get("transcript.json").ok_or_else(|| fault("missing_input", "binding.transcript", "Import existing transcript.json first"))?;
    let analysis = record.documents.get("edits.json").ok_or_else(|| fault("missing_input", "binding.analysis", "Import existing edits.json analysis first"))?;
    if transcript.len() > MAX_BYTES || analysis.len() > MAX_BYTES {
        return Err(fault("limit", "binding", "Each workflow input is limited to 4 MiB"));
    }
    Ok((transcript, analysis))
}
fn binding(s: &Session, sequence: u64) -> Result<Binding> {
    path(s)?;
    let (transcript, analysis) = documents(s, sequence)?;
    let sheet: Value = serde_json::from_str(analysis).map_err(|e| fault("invalid_input", "binding.analysis", e.to_string()))?;
    let episode_id =
        sheet["episode"]["id"].as_str().filter(|v| !v.is_empty()).ok_or_else(|| fault("invalid_input", "binding.episode_id", "Analysis has no episode ID"))?;
    Ok(Binding {
        project_path: s.path.clone().unwrap_or_default(),
        sequence,
        episode_id: episode_id.into(),
        transcript_sha256: hash(transcript.as_bytes()),
        analysis_sha256: hash(analysis.as_bytes()),
    })
}
fn read(s: &Session, path: &str) -> Result<Option<Snapshot>> {
    let size = match s.services.file_size(path) {
        Ok(n) => n,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(fault("journal_io", "journal", e.to_string())),
    };
    if size > MAX_BYTES as u64 {
        return Err(fault("limit", "journal", "Journal exceeds 4 MiB"));
    }
    let bytes = s.services.read_range(path, 0, MAX_BYTES + 1).map_err(|e| fault("journal_io", "journal", e.to_string()))?;
    if bytes.len() > MAX_BYTES {
        return Err(fault("limit", "journal", "Journal exceeds 4 MiB"));
    }
    let mut snap: Snapshot = serde_json::from_slice(&bytes).map_err(|e| fault("invalid_journal", "journal", e.to_string()))?;
    if ![1, 2].contains(&snap.version) || snap.run_id != snap.run.run_id || snap.binding.project_path != s.path.clone().unwrap_or_default() {
        return Err(fault("invalid_journal", "journal", "Journal version, run ID or project path mismatch"));
    }
    if snap.history.len() > 32
        || snap.pass_number == 0
        || snap.pass_number as usize != snap.history.len() + 1
        || (snap.version == 1 && (snap.pass_number != 1 || !snap.history.is_empty() || !snap.previous_removals.is_empty()))
    {
        return Err(fault("invalid_journal", "history", "Invalid pass history"));
    }
    validate_pass_history(&snap)?;
    if snap.version == 1 {
        // Version-one tokens did not bind pass identity or cumulative removals.
        snap.approval = None;
    }
    normalize_decisions(&mut snap);
    let plan = snap.definition.compile(&snap.binding.project_path)?;
    if plan != snap.run.plan {
        return Err(fault("invalid_journal", "run.plan", "Saved plan differs from its definition"));
    }
    core(snap.run.validate(&snap.binding.project_path))?;
    // Merely opening an Applying journal never confers permission to retry.
    for state in snap.run.states.values_mut() {
        if state.status == Status::Applying {
            state.status = Status::Uncertain;
        }
    }
    Ok(Some(snap))
}
fn save(s: &Session, snap: &mut Snapshot) -> Result<()> {
    core(snap.run.validate(&snap.binding.project_path))?;
    snap.version = 2;
    snap.revision = snap.revision.checked_add(1).ok_or_else(|| fault("limit", "revision", "Revision exhausted"))?;
    let bytes = serde_json::to_vec(snap).map_err(|e| fault("journal_io", "journal", e.to_string()))?;
    if bytes.len() > MAX_BYTES {
        return Err(fault("limit", "journal", "Journal exceeds 4 MiB"));
    }
    s.services.write_file(&path(s)?, &bytes).map_err(|e| fault("journal_io", "journal", e.to_string()))
}
fn check_revision(s: &Session, p: &Value) -> Result<()> {
    if p["expected_project_revision"].as_u64() != Some(s.revision) {
        return Err(fault("revision_conflict", "expected_project_revision", "Refresh native project state before this action"));
    }
    Ok(())
}
fn apply_id(snap: &Snapshot) -> Result<String> {
    Ok(snap.definition.node("cuts.apply")?.id.clone())
}
fn status(snap: &Snapshot) -> Result<Status> {
    Ok(snap.run.states.get(&apply_id(snap)?).ok_or_else(|| fault("invalid_journal", "run.states", "Missing Apply state"))?.status.clone())
}
fn fresh(s: &Session, snap: &Snapshot) -> Result<()> {
    if binding(s, snap.binding.sequence)? != snap.binding || project_hash(s)? != snap.baseline_hash {
        return Err(fault("stale_inputs", "binding", "Native project or inputs changed; resume and review again"));
    }
    Ok(())
}
fn active_source(s: &Session, snap: &Snapshot) -> Result<()> {
    if s.state.active_sequence != Some(ItemId(snap.binding.sequence)) {
        return Err(fault("wrong_sequence", "binding.sequence", "Open the bound source sequence before review or Apply"));
    }
    Ok(())
}
fn cut_list(s: &Session, sequence: u64) -> Result<Vec<Value>> {
    let (_, raw) = documents(s, sequence)?;
    let sheet: Value = serde_json::from_str(raw).map_err(|e| fault("invalid_input", "binding.analysis", e.to_string()))?;
    let edits = sheet["edits"]
        .as_array()
        .filter(|v| v.len() <= 20000)
        .ok_or_else(|| fault("invalid_input", "binding.analysis.edits", "Expected at most 20000 edits"))?;
    Ok(edits.iter().filter(|e| e["kind"] == "cut").cloned().collect())
}
fn seconds(v: &Value, field: &str) -> Result<f64> {
    v.as_f64().filter(|x| x.is_finite() && (0.0..=43200.0).contains(x)).ok_or_else(|| fault("invalid_input", field, "Expected finite seconds in 0–43200"))
}
fn candidates(s: &Session, snap: &Snapshot) -> Result<Vec<Candidate>> {
    let settings = snap.definition.settings()?;
    let (raw, analysis) = documents(s, snap.binding.sequence)?;
    let transcript: Value = serde_json::from_str(raw).map_err(|e| fault("invalid_input", "binding.transcript", e.to_string()))?;
    let words = transcript["words"]
        .as_array()
        .filter(|v| v.len() <= 100000)
        .ok_or_else(|| fault("invalid_input", "binding.transcript.words", "Expected words array with at most 100000 entries"))?;
    let sheet: Value = serde_json::from_str(analysis).map_err(|e| fault("invalid_input", "binding.analysis", e.to_string()))?;
    let duration = seconds(&sheet["episode"]["durationSeconds"], "binding.analysis.episode.durationSeconds")?;
    let mut out = vec![];
    let mut ids = BTreeSet::new();
    for cut in cut_list(s, snap.binding.sequence)? {
        let id = cut["id"]
            .as_str()
            .filter(|v| !v.is_empty() && v.len() <= 256)
            .ok_or_else(|| fault("invalid_input", "binding.analysis.edits.id", "Cut ID missing"))?;
        if !ids.insert(id.to_owned()) {
            return Err(fault("invalid_input", format!("cuts.{id}"), "Duplicate cut ID"));
        }
        let range = cut.get("aiRefined").filter(|v| !v.is_null()).unwrap_or(&cut);
        let start = seconds(&range["start"], &format!("cuts.{id}.start"))?;
        let end = seconds(&range["end"], &format!("cuts.{id}.end"))?;
        if end <= start || end > duration {
            return Err(fault("invalid_input", format!("cuts.{id}"), "Invalid cut range"));
        }
        if snap.previous_removals.iter().any(|c| c.id == id) {
            continue;
        }
        if (!settings.include_pacing && crate::podcast_pacing::is_pacing(&cut)) || end - start > settings.max_duration_seconds {
            continue;
        }
        let excerpt: String = words
            .iter()
            .filter(|w| w["end"].as_f64().is_some_and(|n| n > start) && w["start"].as_f64().is_some_and(|n| n < end))
            .filter_map(|w| w["word"].as_str())
            .take(100)
            .collect::<Vec<_>>()
            .join(" ");
        out.push(Candidate {
            id: id.into(),
            label: cut["label"].as_str().unwrap_or("Cut suggestion").chars().take(512).collect(),
            start,
            end,
            transcript: excerpt,
            source: cut.get("source").cloned().unwrap_or(Value::Null),
        });
        if out.len() > 2000 {
            return Err(fault("limit", "candidates", "At most 2000 cut candidates per run"));
        }
    }
    Ok(out)
}
fn prepare(s: &Session, snap: &mut Snapshot) -> Result<()> {
    for _ in 0..3 {
        let Some(step) = snap.run.ready().first().map(|s| (*s).clone()) else {
            break;
        };
        let token = core(snap.run.start(&step.id))?;
        let (port, kind, payload) = match step.capability.as_str() {
            "episode.context" => (
                "context",
                "transcript-analysis",
                json!({"binding":snap.binding,"provenance":"native embedded transcript.json and edits.json; existing analysis, no new inference"}),
            ),
            "cuts.suggest" => {
                snap.candidates = candidates(s, snap)?;
                normalize_decisions(snap);
                ("suggestions", "cut-suggestions", json!(snap.candidates))
            }
            "cuts.apply" => (
                "result",
                "native-cut-result",
                json!({"candidate_sha256":hash(serde_json::to_string(&snap.candidates).map_err(|e| fault("serialization","candidates",e.to_string()))?.as_bytes())}),
            ),
            _ => return Err(fault("missing_capability", format!("steps.{}", step.id), &step.capability)),
        };
        core(snap.run.complete(&token, BTreeMap::from([(port.into(), core(Artifact::new(kind.into(), payload))?)])))?;
    }
    Ok(())
}
fn snapshot_value(s: &Session, snap: &Snapshot) -> Result<Value> {
    let st = status(snap)?;
    let current = project_hash(s)?;
    let mut message = None;
    let state = if st == Status::Uncertain || st == Status::Applying {
        "uncertain"
    } else if st == Status::Succeeded {
        if snap.intent.as_ref().map(|i| result_state(s, i)).transpose()? == Some("unchanged") {
            "succeeded"
        } else {
            message = Some("Native result changed, was undone or was not saved; reconcile explicitly. It will not be recreated.");
            "stale"
        }
    } else if snap.run.cancelled {
        "cancelled"
    } else if current != snap.baseline_hash || binding(s, snap.binding.sequence).ok().as_ref() != Some(&snap.binding) {
        "stale"
    } else if snap.approval.as_ref().is_some_and(|a| a.project_revision == s.revision) {
        "approved"
    } else {
        "awaiting_review"
    };
    let mut value = serde_json::to_value(snap).map_err(|e| fault("serialization", "snapshot", e.to_string()))?;
    value["status"] = json!(state);
    let (previous, new, all) = cumulative_ids(snap);
    value["cumulative_review"] = json!({"previous_cut_ids":previous,"new_cut_ids":new,"all_cut_ids":all});
    if let Some(receipts) = value["history"].as_array_mut() {
        for (receipt, saved) in receipts.iter_mut().zip(&snap.history) {
            receipt["result_state"] = json!(result_state(s, &saved.intent)?);
        }
    }
    value["result_state"] = snap.intent.as_ref().map(|i| result_state(s, i)).transpose()?.map_or(Value::Null, |state| json!(state));
    value["message"] = json!(message);
    value["review_token"] = if state == "approved" { json!(snap.approval.as_ref().map(|a| &a.token)) } else { Value::Null };
    value["project_revision"] = json!(s.revision);
    value["progress"] = json!({"completed":snap.run.states.values().filter(|s|s.status==Status::Succeeded).count(),"total":snap.run.states.len()});
    value["skill_omissions"] = json!(
        snap.definition
            .skills
            .values()
            .flat_map(|p| p
                .metadata
                .optional_capabilities
                .iter()
                .filter(|c| !["episode.context", "cuts.suggest", "cuts.apply"].contains(&c.as_str()))
                .map(|c| format!("{}: optional {c} unavailable", p.metadata.id)))
            .collect::<Vec<_>>()
    );
    Ok(value)
}
fn approval_token(snap: &Snapshot, run_revision: u64, project_revision: u64) -> Result<String> {
    let bytes=serde_json::to_vec(&json!({"run":snap.run_id,"revision":run_revision,"project":snap.baseline_hash,"native_revision":project_revision,"definition":snap.definition,"candidates":snap.candidates,"decisions":snap.decisions,"pass_number":snap.pass_number,"previous_removals":snap.previous_removals}))
        .map_err(|e| fault("serialization","approval",e.to_string()))?;
    Ok(hash(&bytes))
}
fn response(s: &Session, snap: &Snapshot) -> Result<Value> {
    Ok(json!({"ok":true,"contract_version":CONTRACT,"snapshot":snapshot_value(s,snap)?}))
}
struct JournalLock(String);
impl Drop for JournalLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
fn lock(path: &str) -> Result<JournalLock> {
    let name = format!("{path}.lock");
    let mut file = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&name)
        .map_err(|e| fault("journal_busy", "journal", format!("{e}; inspect the owning process before removing a stale lock: {name}")))?;
    let guard = JournalLock(name);
    write!(file, "{}", std::process::id()).map_err(|e| fault("journal_io", "journal", e.to_string()))?;
    Ok(guard)
}
fn configure_snapshot(s: &Session, snap: &mut Snapshot, p: &Value) -> Result<Vec<String>> {
    if snap.run.cancelled {
        return Err(fault("cancelled", "run", "Resume before configuring"));
    }
    fresh(s, snap)?;
    let def = definition::parse(&p["definition"])?;
    // Stable graph/identity is required for a settings edit; new process = new project run.
    let mut old = snap.definition.clone();
    old.skills = def.skills.clone();
    for node in &mut old.steps {
        let next =
            def.steps.iter().find(|n| n.id == node.id).ok_or_else(|| fault("graph_changed", "steps", "Configure changes settings and selected skills only"))?;
        node.settings = next.settings.clone();
        node.skills = next.skills.clone();
    }
    old.name = def.name.clone();
    if old != def {
        return Err(fault("graph_changed", "definition", "Configure changes settings, selected skills and name only"));
    }
    let first_changed = if snap.definition.skills != def.skills || snap.definition.node("episode.context")? != def.node("episode.context")? {
        snap.definition.node("episode.context")?.id.clone()
    } else {
        snap.definition.node("cuts.suggest")?.id.clone()
    };
    let invalidated = if first_changed == snap.definition.node("episode.context")?.id {
        vec![
            snap.definition.node("episode.context")?.id.clone(),
            snap.definition.node("cuts.suggest")?.id.clone(),
            snap.definition.node("cuts.apply")?.id.clone(),
        ]
    } else {
        vec![snap.definition.node("cuts.suggest")?.id.clone(), snap.definition.node("cuts.apply")?.id.clone()]
    };
    core(snap.run.rerun(&first_changed))?;
    snap.run.plan = def.compile(&snap.binding.project_path)?;
    snap.definition = def;
    snap.approval = None;
    snap.decisions.clear();
    prepare(s, snap)?;
    Ok(invalidated)
}
fn execute(s: &mut Session, p: &Value) -> Result<Value> {
    if p.to_string().len() > MAX_BYTES {
        return Err(fault("limit", "request", "Request exceeds 4 MiB"));
    }
    let op = p["op"].as_str().ok_or_else(|| fault("invalid_request", "op", "Operation required"))?;
    if op == "validate" {
        return Ok(match definition::parse(&p["definition"]) {
            Ok(_) => json!({"ok":true,"contract_version":CONTRACT,"valid":true,"errors":[]}),
            Err(e) => json!({"ok":true,"contract_version":CONTRACT,"valid":false,"errors":[e]}),
        });
    }
    if op == "inspect" {
        let saved = path(s).ok().map(|path| read(s, &path)).transpose()?.flatten();
        let bound =
            s.state.active_sequence.ok_or_else(|| fault("missing_input", "binding.sequence", "Open a source episode sequence")).and_then(|id| binding(s, id.0));
        let binding_error = bound.as_ref().err().cloned();
        let bound = bound.ok();
        return Ok(
            json!({"ok":true,"contract_version":CONTRACT,"capabilities":definition::capabilities(),"binding":bound,"binding_error":binding_error,"project_revision":s.revision,"snapshot":saved.as_ref().map(|snap|snapshot_value(s,snap)).transpose()?}),
        );
    }
    if !["start", "configure", "preview_configure", "save_decisions", "next_pass", "review", "apply", "resume", "cancel", "reconcile"].contains(&op) {
        return Err(fault("unsupported_operation", "op", op));
    }
    let journal_path = path(s)?;
    let _lock = if op == "preview_configure" { None } else { Some(lock(&journal_path)?) };
    let saved = read(s, &journal_path)?;
    if op == "start" {
        if saved.is_some() {
            return Err(fault("run_exists", "run_id", "A run already exists for this project; configure/resume it or use a different project copy"));
        }
        check_revision(s, p)?;
        let def = definition::parse(&p["definition"])?;
        let bound: Binding = decode(p, "binding")?;
        if binding(s, bound.sequence)? != bound || s.state.active_sequence != Some(ItemId(bound.sequence)) {
            return Err(fault("stale_inputs", "binding", "Refresh explicit source binding"));
        }
        let run_id: String = decode(p, "run_id")?;
        let run = core(Run::new(run_id.clone(), def.compile(&bound.project_path)?))?;
        let mut snap = Snapshot {
            version: 2,
            pass_number: 1,
            history: vec![],
            previous_removals: vec![],
            run_id,
            revision: 0,
            definition: def,
            binding: bound,
            run,
            baseline_hash: project_hash(s)?,
            candidates: vec![],
            decisions: BTreeMap::new(),
            approval: None,
            intent: None,
        };
        prepare(s, &mut snap)?;
        save(s, &mut snap)?;
        return response(s, &snap);
    }
    let mut snap = saved.ok_or_else(|| fault("missing_run", "run_id", "Start a workflow first"))?;
    if p["run_id"].as_str() != Some(&snap.run_id) || p["expected_run_revision"].as_u64() != Some(snap.revision) {
        return Err(fault("revision_conflict", "expected_run_revision", "Refresh the run snapshot before changing it"));
    }
    let st = status(&snap)?;
    if matches!(st, Status::Uncertain | Status::Applying) && !["reconcile", "cancel", "resume"].contains(&op) {
        return Err(fault("uncertain_apply", "run", "Reconcile native evidence before any further action"));
    }
    if st == Status::Succeeded && !["resume", "reconcile", "next_pass"].contains(&op) {
        return Err(fault("already_applied", "run", "Completed Apply cannot be replayed or reconfigured"));
    }
    match op {
        "configure" => {
            configure_snapshot(s, &mut snap, p)?;
        }
        "preview_configure" => {
            let mut proposed = snap.clone();
            let invalidated_steps = configure_snapshot(s, &mut proposed, p)?;
            let before = &snap.definition;
            let after = &proposed.definition;
            let mut changes = vec![];
            if before.name != after.name {
                changes.push(json!({"field":"name","before":before.name,"after":after.name}));
            }
            if before.skills != after.skills {
                changes.push(json!({"field":"skills","before":before.skills,"after":after.skills}));
            }
            for node in &before.steps {
                let next = after.steps.iter().find(|n| n.id == node.id).ok_or_else(|| fault("graph_changed", "steps", "Missing stable step"))?;
                if node.settings != next.settings {
                    changes.push(json!({"field":format!("steps.{}.settings",node.id),"before":node.settings,"after":next.settings}));
                }
                if node.skills != next.skills {
                    changes.push(json!({"field":format!("steps.{}.skills",node.id),"before":node.skills,"after":next.skills}));
                }
            }
            return Ok(json!({"ok":true,"contract_version":CONTRACT,"preview":{
                "before_definition":before,"after_definition":after,"changes":changes,
                "invalidated_steps":invalidated_steps,"review_invalidated":true
            },"snapshot":snapshot_value(s,&snap)?}));
        }
        "next_pass" => {
            if st != Status::Succeeded {
                return Err(fault("pass_not_complete", "run", "Complete the current Apply before starting another pass"));
            }
            check_revision(s, p)?;
            active_source(s, &snap)?;
            if binding(s, snap.binding.sequence)? != snap.binding {
                return Err(fault("stale_inputs", "binding", "Changed source inputs require a new project run"));
            }
            if snap.history.len() >= 32 {
                return Err(fault("limit", "history", "At most 32 completed pass receipts"));
            }
            let mut intent = snap.intent.clone().ok_or_else(|| fault("no_intent", "run", "Missing completed result evidence"))?;
            let current_result = result_hash(s, &intent.result)?
                .ok_or_else(|| fault("native_result_missing", "result", "Restore the completed result before starting another pass"))?;
            if intent.result_hash.is_none() {
                if project_hash(s)? != intent.after_hash {
                    return Err(fault("native_result_changed", "result", "Legacy result requires exact original evidence before migration"));
                }
                intent.result_hash = Some(current_result);
            }
            let mut applied_candidates = snap.previous_removals.clone();
            applied_candidates.extend(snap.candidates.iter().filter(|c| snap.decisions.get(&c.id).is_some_and(|d| d == "approved")).cloned());
            snap.history.push(PassReceipt {
                pass_number: snap.pass_number,
                definition: snap.definition.clone(),
                binding: snap.binding.clone(),
                decisions: snap.decisions.clone(),
                applied_candidates: applied_candidates.clone(),
                intent,
            });
            snap.previous_removals = applied_candidates;
            snap.pass_number = snap.pass_number.checked_add(1).ok_or_else(|| fault("limit", "pass_number", "Pass number exhausted"))?;
            snap.run = core(Run::new(snap.run_id.clone(), snap.definition.compile(&snap.binding.project_path)?))?;
            snap.baseline_hash = project_hash(s)?;
            snap.approval = None;
            snap.intent = None;
            prepare(s, &mut snap)?;
        }
        "save_decisions" => {
            check_revision(s, p)?;
            active_source(s, &snap)?;
            fresh(s, &snap)?;
            if snap.run.cancelled {
                return Err(fault("cancelled", "run", "Resume before saving decisions"));
            }
            let decisions: BTreeMap<String, String> = decode(p, "decisions")?;
            check_decisions(&snap, &decisions)?;
            snap.decisions.extend(decisions);
            snap.approval = None;
        }
        "review" => {
            check_revision(s, p)?;
            active_source(s, &snap)?;
            fresh(s, &snap)?;
            if snap.run.cancelled {
                return Err(fault("cancelled", "run", "Resume before review"));
            }
            if candidates(s, &snap)? != snap.candidates {
                return Err(fault("invalid_journal", "candidates", "Candidates do not match current analysis and settings"));
            }
            let decisions: BTreeMap<String, String> = decode(p, "decisions")?;
            if decisions.len() != snap.candidates.len()
                || snap.candidates.iter().any(|c| !decisions.get(&c.id).is_some_and(|v| ["approved", "skipped", "later"].contains(&v.as_str())))
            {
                return Err(fault("incomplete_review", "decisions", "Supply approved, skipped or later for every candidate exactly once"));
            }
            check_decisions(&snap, &decisions)?;
            snap.decisions = decisions;
            if snap.pass_number > 1 {
                let confirmed: Vec<String> = decode(p, "confirmed_cumulative_cut_ids")
                    .map_err(|_| fault("cumulative_review_required", "confirmed_cumulative_cut_ids", "Confirm every previous and newly approved cut"))?;
                let set: BTreeSet<_> = confirmed.iter().cloned().collect();
                if set.len() != confirmed.len() || set != cumulative_ids(&snap).2 {
                    return Err(fault("cumulative_review_required", "confirmed_cumulative_cut_ids", "Confirm the exact cumulative removal set"));
                }
            }
            let run_revision = snap.revision.checked_add(1).ok_or_else(|| fault("limit", "revision", "Revision exhausted"))?;
            let token = approval_token(&snap, run_revision, s.revision)?;
            snap.approval = Some(Approval { token, run_revision, project_revision: s.revision, project_hash: snap.baseline_hash.clone() });
        }
        "apply" => {
            check_revision(s, p)?;
            active_source(s, &snap)?;
            fresh(s, &snap)?;
            if snap.run.cancelled {
                return Err(fault("cancelled", "run", "Resume and review before Apply"));
            }
            let approval = snap.approval.as_ref().ok_or_else(|| fault("review_required", "review_token", "Review all candidates first"))?;
            if p["review_token"].as_str() != Some(&approval.token)
                || approval.project_revision != s.revision
                || approval.project_hash != snap.baseline_hash
                || approval.run_revision != snap.revision
                || approval.token != approval_token(&snap, approval.run_revision, s.revision)?
            {
                return Err(fault("stale_approval", "review_token", "Review was invalidated by native changes"));
            }
            if candidates(s, &snap)? != snap.candidates {
                return Err(fault("invalid_journal", "candidates", "Candidates differ from current inputs"));
            }
            if snap.decisions.len() != snap.candidates.len()
                || snap.candidates.iter().any(|c| !snap.decisions.get(&c.id).is_some_and(|v| ["approved", "skipped", "later"].contains(&v.as_str())))
            {
                return Err(fault("incomplete_review", "decisions", "Review every candidate"));
            }
            if !snap.decisions.values().any(|v| v == "approved") {
                return Err(fault("empty_selection", "decisions", "Approve at least one cut, or cancel this run"));
            }
            // Existing commands validate and run on an isolated native snapshot first.
            let mut work = crate::podcast_assistant::snapshot(s);
            for cut in cut_list(s, snap.binding.sequence)? {
                let id = cut["id"].as_str().ok_or_else(|| fault("invalid_input", "cuts.id", "Missing ID"))?;
                let approved = snap.previous_removals.iter().any(|c| c.id == id) || snap.decisions.get(id).is_some_and(|d| d == "approved");
                let decision = if approved { "approved" } else { "skipped" };
                native(work.execute("podcast.episode.reviewCut", json!({"id":id,"status":decision})))?;
            }
            let result = native(work.execute("podcast.episode.applyCuts", json!({})))?;
            let intent =
                Intent { before_hash: snap.baseline_hash.clone(), after_hash: project_hash(&work)?, result_hash: result_hash(&work, &result)?, result };
            let id = apply_id(&snap)?;
            let attempt = snap.run.states.get(&id).ok_or_else(|| fault("invalid_journal", "run", "Missing Apply"))?.attempt;
            let token = Token { run_id: snap.run_id.clone(), step_id: id, attempt };
            core(snap.run.begin_apply(&token))?;
            let artifact = core(Artifact::new("native-cut-result".into(), json!({"native_result":intent.result,"expected_project_sha256":intent.after_hash})))?;
            snap.run
                .states
                .get_mut(&token.step_id)
                .ok_or_else(|| fault("invalid_journal", "run", "Missing Apply state"))?
                .results
                .insert("result".into(), artifact);
            snap.intent = Some(intent);
            save(s, &mut snap)?; // Intent MUST be durable before publishing any native edit.
            native(s.edit("Apply reviewed workflow cuts", |project, state| {
                *project = (*work.project).clone();
                *state = work.state.clone();
                Ok(())
            }))?;
            core(snap.run.finish_apply(&token))?;
            snap.approval = None;
            // A failed write here leaves Applying on disk. Next read exposes Uncertain.
        }
        "resume" => {
            snap.approval = None;
            if st == Status::Succeeded || st == Status::Uncertain { /* inspection only; never replay */
            } else {
                active_source(s, &snap)?;
                let current = binding(s, snap.binding.sequence)?;
                if current.episode_id != snap.binding.episode_id {
                    return Err(fault("wrong_episode", "binding.episode_id", "A different episode requires a new project run"));
                }
                if !snap.previous_removals.is_empty() && current != snap.binding {
                    return Err(fault("stale_inputs", "binding", "Changed source inputs require a new project run after prior removals"));
                }
                snap.run.resume();
                if current != snap.binding || project_hash(s)? != snap.baseline_hash {
                    let source = snap.definition.node("episode.context")?.id.clone();
                    core(snap.run.rerun(&source))?;
                    snap.binding = current;
                    snap.baseline_hash = project_hash(s)?;
                    snap.decisions.clear();
                }
                prepare(s, &mut snap)?;
            }
        }
        "cancel" => {
            snap.run.cancel();
            snap.approval = None;
        }
        "reconcile" => {
            let intent = snap.intent.clone().ok_or_else(|| fault("no_intent", "run", "No native Apply intent to reconcile"))?;
            let current = project_hash(s)?;
            let id = apply_id(&snap)?;
            snap.approval = None;
            if st == Status::Succeeded {
                // Undo or later editing is evidence, not permission for another application.
                if result_state(s, &intent)? != "unchanged" {
                    return Err(fault(
                        "native_result_changed",
                        "project",
                        "Saved native result differs; preserve manual work. This completed run cannot replay Apply.",
                    ));
                }
            } else if st == Status::Uncertain {
                if current == intent.after_hash {
                    core(snap.run.reconcile_apply(&id, true))?;
                } else if current == intent.before_hash {
                    core(snap.run.reconcile_apply(&id, false))?;
                    snap.intent = None;
                } else {
                    return Err(fault(
                        "uncertain_apply",
                        "project",
                        "Neither exact pre-state nor expected native result matches; inspect native history manually",
                    ));
                }
            } else {
                return Err(fault("no_intent", "run", "Run is not awaiting reconciliation"));
            }
        }
        _ => return Err(fault("unsupported_operation", "op", op)),
    }
    save(s, &mut snap)?;
    response(s, &snap)
}
pub fn request(s: &mut Session, p: &Value) -> crate::Result<Value> {
    Ok(match execute(s, p) {
        Ok(v) => v,
        Err(e) => json!({"ok":false,"contract_version":CONTRACT,"error":e}),
    })
}
pub fn commands() -> Vec<CommandSpec> {
    vec![CommandSpec {
        id: "workflow.authored",
        label: "Authored episode workflow",
        menu: &[],
        shortcut: None,
        params: "{op:inspect|validate|start|configure|preview_configure|save_decisions|next_pass|review|apply|resume|cancel|reconcile, definition?:object, binding?:object, run_id?:string, expected_run_revision?:u64, expected_project_revision?:u64, decisions?:object, confirmed_cumulative_cut_ids?:string[], review_token?:string}; contract appa.workflow-panel/1",
        enabled: always,
        run: request,
        journal: false,
    }]
}
