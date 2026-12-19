//! Native host for the canonical graph. Only fixed, registered adapters can run.
use super::{
    execution::{Artifact, InputRef, MAX_BYTES, Run, Status, Token},
    graph_definition::{self, Fault, Graph, Result},
    graph_jobs::{self, Completion, JobOutput, Owner, Task},
    node_registry::{self, Effect},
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
    path::Path,
};
pub const CONTRACT: &str = "appa.workflow-graph/1";
#[path = "recipe_transfer.rs"]
mod recipe_transfer;
#[path = "structure_review.rs"]
pub mod structure_review;
use structure_review::StructureReview;
#[path = "graph_experiments.rs"]
pub mod graph_experiments;
#[path = "graph_step_tests.rs"]
pub mod graph_step_tests;
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Authorization {
    token: String,
    project_revision: u64,
    project_hash: String,
    input_hash: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Intent {
    before_hash: String,
    after_hash: String,
    result: Value,
    #[serde(default)]
    result_hash: Option<String>,
    #[serde(default)]
    supersedes: Vec<String>,
    #[serde(default)]
    superseded_receipts: BTreeMap<String, String>,
    #[serde(default)]
    publication_revision: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Snapshot {
    pub version: u32,
    pub run_id: String,
    pub revision: u64,
    pub project_path: String,
    pub graph: Graph,
    pub run: Run,
    pub baseline_hash: String,
    pub authorizations: BTreeMap<String, Authorization>,
    pub intents: BTreeMap<String, Intent>,
    #[serde(default)]
    pub graph_revision: u64,
    #[serde(default)]
    pub jobs: BTreeMap<String, JobBinding>,
    #[serde(default)]
    pub review_drafts: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub experiment: Option<graph_experiments::Experiment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step_test: Option<graph_step_tests::StepTest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structure_review: Option<StructureReview>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct JobBinding {
    pub owner: Owner,
    pub job_id: Option<String>,
    #[serde(default)]
    pub native_apply: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct RunEntry {
    file: String,
    revision: u64,
    graph_id: String,
    name: String,
    status: String,
    intents: BTreeMap<String, Intent>,
    /// True for every isolated attempt (lecture experiment or step test); never the active run.
    #[serde(default)]
    experiment: bool,
    #[serde(skip)]
    legacy: Option<Snapshot>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Journal {
    version: u32,
    revision: u64,
    active_run_id: String,
    runs: BTreeMap<String, RunEntry>,
}
#[derive(Clone, Debug, Deserialize)]
struct LegacyJournal {
    version: u32,
    revision: u64,
    active_run_id: String,
    runs: BTreeMap<String, Snapshot>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Library {
    version: u32,
    revision: u64,
    graphs: BTreeMap<String, Graph>,
}
fn error(code: &str, field: impl Into<String>, message: impl Into<String>) -> Fault {
    Fault { code: code.into(), field: field.into(), message: message.into() }
}
fn core<T>(r: std::result::Result<T, String>) -> Result<T> {
    r.map_err(|e| error("run_state", "run", e))
}
fn native<T>(r: crate::Result<T>) -> Result<T> {
    r.map_err(|e| error("native_rejected", "project", e.to_string()))
}
fn encode<T: Serialize>(value: &T) -> Result<Value> {
    serde_json::to_value(value).map_err(|e| error("serialization", "value", e.to_string()))
}
fn digest<T: Serialize>(value: &T) -> Result<String> {
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(value).map_err(|e| error("serialization", "hash", e.to_string()))?)))
}
fn project_hash(s: &Session) -> Result<String> {
    hash_project(&s.project)
}
fn hash_project(project: &assembly_project::Project) -> Result<String> {
    let mut p = project.clone();
    p.last_active_sequence = None;
    digest(&p)
}
/// Settings equal as JSON, a whole float and its integer (4.0 and 4) counting as the same number: a graph that went
/// through the webview's JSON comes back with 4.0 written as 4.
fn same_setting(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x == y || x.as_f64().is_some_and(|x| y.as_f64() == Some(x)),
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(x, y)| same_setting(x, y)),
        (Value::Object(x), Value::Object(y)) => x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| same_setting(v, w))),
        _ => a == b,
    }
}
fn landed(snap: &Snapshot, id: &str) -> bool {
    snap.intents.contains_key(id) && state(snap, id).is_ok_and(|st| st.status == Status::Succeeded)
}
/// Undo labels of the changes made after this run's latest landed edit, oldest first: the user's own changes.
fn changes_since_run(s: &Session, snap: &Snapshot) -> Result<Vec<String>> {
    let Some(last) = snap.intents.iter().filter(|(id, _)| landed(snap, id)).max_by_key(|(_, i)| i.publication_revision).map(|(_, i)| &i.after_hash) else {
        return Ok(vec![]);
    };
    let mut labels = vec![];
    for (label, before) in s.history.undo.iter().rev() {
        labels.push(label.clone());
        if &hash_project(before)? == last {
            break;
        }
    }
    labels.reverse();
    Ok(labels)
}
/// "Replace my own result" (spec 7.2): while this run's edits are still the latest thing on the timeline, step
/// back its own Undo items, newest first, until no `affected` step is landed. Returns every step stepped back
/// (unaffected ones on the way rerun too). Hand edits on top are never undone: the caller refuses instead.
fn step_back(s: &mut Session, snap: &mut Snapshot, affected: &BTreeSet<String>) -> Result<BTreeSet<String>> {
    let mut undone = BTreeSet::new();
    let mut steps = 0;
    let result = step_back_each(s, snap, affected, &mut undone, &mut steps);
    if result.is_err() {
        // All or nothing: put back what was stepped back (the caller drops the unsaved snapshot).
        for _ in 0..steps {
            s.redo();
        }
    }
    result.map(|()| undone)
}
fn step_back_each(s: &mut Session, snap: &mut Snapshot, affected: &BTreeSet<String>, undone: &mut BTreeSet<String>, steps: &mut usize) -> Result<()> {
    while affected.iter().any(|id| landed(snap, id)) {
        let (top, intent) = snap
            .intents
            .iter()
            .filter(|(id, _)| landed(snap, id))
            .max_by_key(|(_, i)| i.publication_revision)
            .map(|(id, i)| (id.clone(), i.clone()))
            .ok_or_else(|| error("native_replay_forbidden", "nodes", "No landed result to replace"))?;
        if project_hash(s)? != intent.after_hash {
            return Err(error("hand_edits_present", "project", "The timeline changed after this run; your edits are kept"));
        }
        if intent.before_hash != intent.after_hash {
            if s.undo().is_none() {
                return Err(error("history_unavailable", "project", "This run's earlier edit is no longer in Undo history; start a new run"));
            }
            *steps += 1;
            if project_hash(s)? != intent.before_hash {
                return Err(error("history_unavailable", "project", "This run's earlier edit is no longer in Undo history; start a new run"));
            }
        }
        snap.intents.remove(&top);
        snap.baseline_hash = project_hash(s)?;
        undone.insert(top);
    }
    Ok(())
}
fn project_path(s: &Session) -> Result<&str> {
    s.path
        .as_deref()
        .filter(|p| Path::new(p).is_absolute())
        .ok_or_else(|| error("save_required", "project", "Save the native project to an absolute path first"))
}
fn path(s: &Session, suffix: &str) -> Result<String> {
    Ok(format!("{}{suffix}", project_path(s)?))
}
fn decode<T: serde::de::DeserializeOwned>(value: &Value, field: &str) -> Result<T> {
    serde_json::from_value(value.get(field).cloned().unwrap_or(Value::Null)).map_err(|e| error("invalid_request", field, e.to_string()))
}
/// Ceiling for one run journal file (the small index, one run's snapshot, an archived run). A run's snapshot holds
/// every step's results: the episode context alone carries the transcript, and each graphic step its proposal with
/// review stills (plus the same proposal again on its review step), so a full episode workflow passes 4 MiB. Each
/// step's own results stay capped at `MAX_BYTES`.
pub const MAX_JOURNAL_BYTES: usize = 32 * 1024 * 1024;
fn read<T: serde::de::DeserializeOwned>(s: &Session, path: &str) -> Result<Option<T>> {
    let size = match s.services.file_size(path) {
        Ok(n) => n,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(error("journal_io", "journal", e.to_string())),
    };
    if size > MAX_JOURNAL_BYTES as u64 {
        return Err(error("limit", "journal", "Sidecar exceeds 32 MiB"));
    }
    let bytes = s.services.read_range(path, 0, MAX_JOURNAL_BYTES + 1).map_err(|e| error("journal_io", "journal", e.to_string()))?;
    if bytes.len() > MAX_JOURNAL_BYTES {
        return Err(error("limit", "journal", "Sidecar exceeds 32 MiB"));
    }
    serde_json::from_slice(&bytes).map(Some).map_err(|e| error("invalid_journal", "journal", e.to_string()))
}
fn write<T: Serialize>(s: &Session, path: &str, value: &T) -> Result<()> {
    let bytes = serde_json::to_vec(value).map_err(|e| error("serialization", "journal", e.to_string()))?;
    if bytes.len() > MAX_JOURNAL_BYTES {
        return Err(error("limit", "journal", "Sidecar exceeds 32 MiB"));
    }
    // FsServices atomically replaces and fsyncs the file and its directory.
    s.services.write_file(path, &bytes).map_err(|e| error("journal_io", "journal", e.to_string()))
}
// A permanent file, locked by the OS. Never unlink a locked file: another
// process must see the same inode, and a crashed process releases its handle.
struct Lock {
    _file: std::fs::File,
}
fn lock(path: &str) -> Result<Lock> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(format!("{path}.lock"))
        .map_err(|e| error("journal_io", "journal", e.to_string()))?;
    file.try_lock().map_err(|e| error("journal_busy", "journal", e.to_string()))?;
    Ok(Lock { _file: file })
}
fn structural_plan(graph: &Graph, project: &str) -> Result<super::execution::Plan> {
    let mut registry = node_registry::catalog();
    for ty in &mut registry {
        if ty.adapter.is_some() {
            ty.availability = super::node_registry::Availability::Available;
        }
    }
    graph.compile(project, &registry)
}
fn validate_snapshot(s: &Session, snap: &mut Snapshot) -> Result<()> {
    if snap.version != 1
        || snap.project_path != project_path(s)?
        || snap.run_id != snap.run.run_id
        || if let Some(experiment) = &snap.experiment {
            !graph_experiments::valid_plan(snap, experiment)?
        } else if let Some(test) = &snap.step_test {
            !graph_step_tests::valid_plan(snap, test)?
        } else {
            structural_plan(&snap.graph, &snap.project_path)? != snap.run.plan
        }
    {
        return Err(error("invalid_journal", "run", "Saved graph/plan/project identity mismatch"));
    }
    core(snap.run.validate(&snap.project_path))?;
    if let Some(review) = &snap.structure_review {
        review.validate(snap)?;
    }
    for state in snap.run.states.values_mut() {
        if state.status == Status::Applying {
            state.status = Status::Uncertain;
        }
    }
    Ok(())
}
fn run_filename(id: &str) -> String {
    format!("{:x}.json", Sha256::digest(id.as_bytes()))
}
fn run_path(s: &Session, id: &str) -> Result<String> {
    Ok(format!("{}/{}", path(s, ".fcgraph-runs")?, run_filename(id)))
}
fn entry(s: &Session, snap: &Snapshot) -> Result<RunEntry> {
    Ok(RunEntry {
        file: run_filename(&snap.run_id),
        revision: snap.revision,
        graph_id: snap.graph.id.clone(),
        name: snap.graph.name.clone(),
        status: snapshot_state(s, snap)?.0.into(),
        intents: snap
            .intents
            .iter()
            .filter(|(id, _)| snap.run.states.get(*id).is_some_and(|state| state.status == Status::Succeeded))
            .map(|(id, intent)| (id.clone(), intent.clone()))
            .collect(),
        experiment: snap.experiment.is_some() || snap.step_test.is_some(),
        legacy: None,
    })
}
fn load_journal(s: &Session) -> Result<Option<Journal>> {
    let Some(raw) = read::<Value>(s, &path(s, ".fcgraph-workflow.json")?)? else { return Ok(None) };
    let journal = if raw["version"] == 3 {
        serde_json::from_value::<Journal>(raw).map_err(|e| error("invalid_journal", "journal", e.to_string()))?
    } else {
        let legacy = if raw["version"] == 1 {
            let snap: Snapshot = serde_json::from_value(raw).map_err(|e| error("invalid_journal", "run", e.to_string()))?;
            LegacyJournal { version: 2, revision: 0, active_run_id: snap.run_id.clone(), runs: BTreeMap::from([(snap.run_id.clone(), snap)]) }
        } else {
            serde_json::from_value::<LegacyJournal>(raw).map_err(|e| error("invalid_journal", "journal", e.to_string()))?
        };
        if legacy.version != 2 {
            return Err(error("invalid_journal", "version", "Unsupported graph journal"));
        }
        let mut runs = BTreeMap::new();
        for (id, mut snap) in legacy.runs {
            if id != snap.run_id {
                return Err(error("invalid_journal", "run_id", "Run key mismatch"));
            }
            validate_snapshot(s, &mut snap)?;
            let mut item = entry(s, &snap)?;
            item.legacy = Some(snap);
            runs.insert(id, item);
        }
        Journal { version: 2, revision: legacy.revision, active_run_id: legacy.active_run_id, runs }
    };
    if ![2, 3].contains(&journal.version)
        || journal.runs.is_empty()
        || journal.runs.len() > 32
        || (!journal.active_run_id.is_empty() && !journal.runs.contains_key(&journal.active_run_id))
        || (journal.active_run_id.is_empty() && journal.runs.values().any(|item| !item.experiment))
        || journal.runs.iter().any(|(id, item)| item.file != run_filename(id))
    {
        return Err(error("invalid_journal", "runs", "Invalid bounded run index"));
    }
    Ok(Some(journal))
}
fn load_snapshot(s: &Session, journal: &Journal, id: &str) -> Result<Snapshot> {
    let item = journal.runs.get(id).ok_or_else(|| error("missing_run", "run_id", "Unknown retained run"))?;
    let mut snap = match &item.legacy {
        Some(snap) => snap.clone(),
        None => read::<Snapshot>(s, &run_path(s, id)?)?.ok_or_else(|| error("invalid_journal", "run", "Indexed run file is missing"))?,
    };
    if snap.run_id != id {
        return Err(error("invalid_journal", "run_id", "Run file identity mismatch"));
    }
    validate_snapshot(s, &mut snap)?;
    for intent in snap.intents.values_mut() {
        if intent.result_hash.is_none() && project_hash(s)? == intent.after_hash {
            intent.result_hash = scoped_result(s, &intent.result)?;
        }
    }
    Ok(snap)
}
/// The active run (not cancelled) has a step waiting for review. Unsaved projects have no runs.
pub fn awaiting_review(s: &Session) -> bool {
    matches!(load_run(s), Ok(Some(snap)) if !snap.run.cancelled && (snap.run.states.values().any(|st| st.status == Status::AwaitingReview) || snap.structure_review.as_ref().is_some_and(|r| !r.approved && r.ready(&snap))))
}
/// The workflow run linked to one of `sequences` (review big change, review_bigchange.rs): the name of a run, not an
/// isolated attempt, whose landed steps made or worked on one of them. Unsaved projects have no runs.
pub fn linked_run(s: &Session, sequences: &[u64]) -> Option<String> {
    let journal = load_journal(s).ok()??;
    journal
        .runs
        .values()
        .filter(|r| !r.experiment)
        .find(|r| r.intents.values().any(|i| i.result["sequence"].as_u64().is_some_and(|q| sequences.contains(&q))))
        .map(|r| if r.name.trim().is_empty() { r.graph_id.clone() } else { r.name.clone() })
}
fn load_run(s: &Session) -> Result<Option<Snapshot>> {
    load_journal(s)?.as_ref().filter(|j| !j.active_run_id.is_empty()).map(|j| load_snapshot(s, j, &j.active_run_id)).transpose()
}
fn save(s: &Session, snap: &mut Snapshot) -> Result<()> {
    core(snap.run.validate(&snap.project_path))?;
    snap.revision = snap.revision.checked_add(1).ok_or_else(|| error("limit", "revision", "Revision exhausted"))?;
    let mut journal = load_journal(s)?.unwrap_or(Journal { version: 3, revision: 0, active_run_id: snap.run_id.clone(), runs: BTreeMap::new() });
    if journal.runs.len() >= 32 && !journal.runs.contains_key(&snap.run_id) {
        return Err(error("limit", "runs", "At most 32 retained runs"));
    }
    let folder = path(s, ".fcgraph-runs")?;
    std::fs::create_dir_all(&folder).map_err(|e| error("journal_io", "runs", e.to_string()))?;
    if !Path::new(&run_path(s, &snap.run_id)?).exists() {
        let count = std::fs::read_dir(&folder)
            .map_err(|e| error("journal_io", "runs", e.to_string()))?
            .collect::<std::io::Result<Vec<_>>>()
            .map_err(|e| error("journal_io", "runs", e.to_string()))?
            .iter()
            .filter(|entry| entry.path().is_file())
            .take(32)
            .count();
        if count >= 32 {
            return Err(error("limit", "runs", "Run folder already retains 32 files; inspect unindexed attempts before adding another"));
        }
    }
    if journal.version == 3 && journal.active_run_id == snap.run_id && journal.runs.contains_key(&snap.run_id) {
        return write(s, &run_path(s, &snap.run_id)?, snap);
    }
    // Migration writes individual snapshots first. The old index remains usable
    // until its single atomic replacement succeeds.
    let old_active = journal.active_run_id.clone();
    for (id, item) in &mut journal.runs {
        if let Some(legacy) = item.legacy.take() {
            write(s, &run_path(s, id)?, &legacy)?;
        }
    }
    if old_active != snap.run_id && journal.runs.contains_key(&old_active) {
        let previous = load_snapshot(s, &journal, &old_active)?;
        journal.runs.insert(old_active, entry(s, &previous)?);
    }
    write(s, &run_path(s, &snap.run_id)?, snap)?;
    journal.runs.insert(snap.run_id.clone(), entry(s, snap)?);
    journal.active_run_id = snap.run_id.clone();
    journal.version = 3;
    journal.revision = journal.revision.checked_add(1).ok_or_else(|| error("limit", "journal_revision", "Revision exhausted"))?;
    write(s, &path(s, ".fcgraph-workflow.json")?, &journal)
}
// Durable archive publication precedes index removal. Existing backups are immutable.
fn archive_bytes(s: &Session, file: &str, bytes: &[u8]) -> Result<()> {
    if bytes.len() > MAX_JOURNAL_BYTES {
        return Err(error("limit", "archive", "Archive exceeds 32 MiB"));
    }
    if Path::new(file).exists() {
        let prior = s.services.read_range(file, 0, MAX_JOURNAL_BYTES + 1).map_err(|e| error("journal_io", "archive", e.to_string()))?;
        if prior != bytes {
            return Err(error("archive_conflict", "archive", "Existing archive differs; preserved without overwrite"));
        }
        return Ok(());
    }
    let parent = Path::new(file).parent().ok_or_else(|| error("journal_io", "archive", "Missing archive directory"))?;
    std::fs::create_dir_all(parent).map_err(|e| error("journal_io", "archive", e.to_string()))?;
    s.services.write_file(file, bytes).map_err(|e| error("journal_io", "archive", e.to_string()))
}
fn archive_run(s: &Session, p: &Value) -> Result<Value> {
    if p["expected_project_path"].as_str() != Some(project_path(s)?) {
        return Err(error("project_conflict", "expected_project_path", "Refresh the intended project"));
    }
    let file = path(s, ".fcgraph-workflow.json")?;
    let _guard = lock(&file)?;
    let mut journal = load_journal(s)?.ok_or_else(|| error("missing_run", "run_id", "No retained runs"))?;
    if p["expected_journal_revision"].as_u64() != Some(journal.revision) {
        return Err(error("revision_conflict", "expected_journal_revision", "Refresh saved runs"));
    }
    let id = p["run_id"].as_str().ok_or_else(|| error("invalid_request", "run_id", "Run required"))?;
    if id == journal.active_run_id {
        return Err(error("active_run", "run_id", "The active run cannot be archived"));
    }
    if journal.runs.len() == 1 {
        return Err(error("archive_forbidden", "run_id", "Keep the last retained attempt until a new run exists"));
    }
    let snap = load_snapshot(s, &journal, id)?;
    if p["expected_run_revision"].as_u64() != Some(snap.revision) {
        return Err(error("revision_conflict", "expected_run_revision", "Refresh the saved run"));
    }
    if !archivable(&snap) {
        return Err(error("archive_forbidden", "run_id", "Only historical completed or cancelled runs without in-flight work can be archived"));
    }
    let (archive, cleanup_warning) = archive_retained(s, &mut journal, id, &snap)?;
    let active = if journal.active_run_id.is_empty() { None } else { Some(load_snapshot(s, &journal, &journal.active_run_id)?) };
    Ok(
        json!({"ok":true,"contract_version":CONTRACT,"project_revision":s.revision,"project_path":project_path(s)?,"archive_path":archive,"cleanup_warning":cleanup_warning,"snapshot":active.as_ref().map(|snap|view(s,snap)).transpose()?,"active_run_id":journal.active_run_id,"journal_revision":journal.revision,"runs":run_summaries(s,&journal)?}),
    )
}
fn archivable(snap: &Snapshot) -> bool {
    snap.jobs.is_empty()
        && !snap.run.states.values().any(|st| matches!(st.status, Status::Applying | Status::Uncertain | Status::Preparing))
        && (snap.run.cancelled
            || snap.run.states.values().all(|st| st.status == Status::Succeeded)
            || (snap.experiment.is_some() || snap.step_test.is_some()) && snap.run.states.values().all(|st| st.status == Status::Failed))
}
/// Back up a retained, archivable run and drop it from the index. Caller holds the journal lock.
fn archive_retained(s: &Session, journal: &mut Journal, id: &str, snap: &Snapshot) -> Result<(String, Option<String>)> {
    let source = run_path(s, id)?;
    let bytes = if journal.runs.get(id).is_some_and(|item| item.legacy.is_some()) {
        serde_json::to_vec(snap).map_err(|e| error("serialization", "archive", e.to_string()))?
    } else {
        s.services.read_range(&source, 0, MAX_JOURNAL_BYTES + 1).map_err(|e| error("journal_io", "archive", e.to_string()))?
    };
    let archive = format!("{}/archive/{}.revision-{}.json", path(s, ".fcgraph-runs")?, run_filename(id).trim_end_matches(".json"), snap.revision);
    archive_bytes(s, &archive, &bytes)?;
    journal.runs.remove(id);
    for (retained_id, item) in &mut journal.runs {
        if let Some(legacy) = item.legacy.take() {
            write(s, &run_path(s, retained_id)?, &legacy)?;
        }
    }
    journal.version = 3;
    journal.revision = journal.revision.checked_add(1).ok_or_else(|| error("limit", "journal_revision", "Revision exhausted"))?;
    write(s, &path(s, ".fcgraph-workflow.json")?, &*journal)?;
    let cleanup_warning = if Path::new(&source).exists() {
        std::fs::remove_file(&source).err().map(|e| format!("Archived and removed from index; retained unindexed source file: {e}"))
    } else {
        None
    };
    Ok((archive, cleanup_warning))
}
/// A full journal makes room for a new direct edit by archiving the oldest finished direct run (spec 3.4).
/// Saved-workflow runs are never auto-archived; with no candidate the usual limit error follows.
fn archive_oldest_direct(s: &Session, journal: &mut Journal) -> Result<()> {
    let mut candidates: Vec<(u128, String)> = journal
        .runs
        .iter()
        .filter(|(id, item)| !item.experiment && **id != journal.active_run_id)
        .filter_map(|(id, item)| item.graph_id.strip_prefix(super::graph_direct::PREFIX).map(|stamp| (stamp.parse().unwrap_or(0), id.clone())))
        .collect();
    candidates.sort();
    for (_, id) in candidates {
        let snap = load_snapshot(s, journal, &id)?;
        if archivable(&snap) {
            archive_retained(s, journal, &id, &snap)?;
            return Ok(());
        }
    }
    Ok(())
}
/// Persist a validated isolated attempt (experiment or step test) without touching the active run.
/// Callers validate their own attempt shape first.
fn save_isolated(s: &Session, snap: &mut Snapshot) -> Result<()> {
    core(snap.run.validate(&snap.project_path))?;
    snap.revision = snap.revision.checked_add(1).ok_or_else(|| error("limit", "revision", "Revision exhausted"))?;
    let mut journal = load_journal(s)?.unwrap_or(Journal { version: 3, revision: 0, active_run_id: String::new(), runs: BTreeMap::new() });
    if journal.runs.len() >= 32 && !journal.runs.contains_key(&snap.run_id) {
        return Err(error("limit", "runs", "At most 32 retained runs"));
    }
    if journal.runs.get(&snap.run_id).is_some_and(|item| !item.experiment) {
        return Err(error("run_exists", "run_id", "Production run identity is reserved"));
    }
    let folder = path(s, ".fcgraph-runs")?;
    std::fs::create_dir_all(&folder).map_err(|e| error("journal_io", "runs", e.to_string()))?;
    if !Path::new(&run_path(s, &snap.run_id)?).exists() {
        let count = std::fs::read_dir(&folder)
            .map_err(|e| error("journal_io", "runs", e.to_string()))?
            .collect::<std::io::Result<Vec<_>>>()
            .map_err(|e| error("journal_io", "runs", e.to_string()))?
            .iter()
            .filter(|entry| entry.path().is_file())
            .take(32)
            .count();
        if count >= 32 {
            return Err(error("limit", "runs", "Run folder already retains 32 files"));
        }
    }
    for (id, item) in &mut journal.runs {
        if let Some(legacy) = item.legacy.take() {
            write(s, &run_path(s, id)?, &legacy)?;
        }
    }
    write(s, &run_path(s, &snap.run_id)?, snap)?;
    journal.runs.insert(snap.run_id.clone(), entry(s, snap)?);
    journal.version = 3;
    journal.revision = journal.revision.checked_add(1).ok_or_else(|| error("limit", "journal_revision", "Revision exhausted"))?;
    write(s, &path(s, ".fcgraph-workflow.json")?, &journal)
}
fn scoped_result(s: &Session, result: &Value) -> Result<Option<String>> {
    if result["operation"] == "media-import" {
        // The imported items themselves; deleting one makes the result missing.
        let items: Option<Vec<_>> =
            result["items"].as_object().into_iter().flatten().map(|(_, id)| id.as_u64().and_then(|id| s.project.items.get(&ItemId(id)))).collect();
        return items.map(|items| digest(&items)).transpose();
    }
    let Some(sequence) = result["sequence"].as_u64().map(ItemId) else { return Ok(None) };
    let Some(q) = s.project.sequence(sequence) else { return Ok(None) };
    if let Some(track) = result["target_track"].as_u64() {
        return q.all_tracks().find(|t| t.id.0 == track).map(|t| digest(&(sequence, t))).transpose();
    }
    let record = s.project.podcast_episodes.get(&sequence);
    let ids: BTreeSet<_> = q.all_tracks().flat_map(|t| t.items.iter().map(|clip| clip.item)).collect();
    let media: BTreeMap<_, _> = ids.iter().map(|id| (id, s.project.items.get(id))).collect();
    if let Some(record) = record.filter(|_| result["operation"].is_null()) {
        return digest(&(s.project.items.get(&sequence), record, media)).map(Some);
    }
    let graphics: BTreeMap<_, _> = ids.iter().filter_map(|id| s.project.podcast_graphics.get(id).map(|graphic| (id, graphic))).collect();
    digest(&(s.project.items.get(&sequence), record, media, graphics)).map(Some)
}
fn result_state(s: &Session, intent: &Intent) -> Result<&'static str> {
    let current = scoped_result(s, &intent.result)?;
    if current.is_none() {
        return Ok("missing");
    }
    let unchanged = match &intent.result_hash {
        Some(expected) => current.as_ref() == Some(expected),
        None => project_hash(s)? == intent.after_hash,
    };
    Ok(if unchanged { "unchanged" } else { "modified" })
}
fn result_states(s: &Session, snap: &Snapshot) -> Result<BTreeMap<String, String>> {
    let completed: BTreeMap<_, _> = snap
        .intents
        .iter()
        .filter(|(id, _)| snap.run.states.get(*id).is_some_and(|st| st.status == Status::Succeeded))
        .map(|(id, intent)| (id.clone(), intent.clone()))
        .collect();
    completed.iter().map(|(id, intent)| Ok((id.clone(), retained_result_state(s, id, intent, &completed)?.into()))).collect()
}
fn retained_result_state(s: &Session, id: &str, intent: &Intent, all: &BTreeMap<String, Intent>) -> Result<&'static str> {
    if let Some(replacement) = all.values().filter(|other| other.superseded_receipts.contains_key(id)).max_by_key(|other| other.publication_revision) {
        return Ok(match scoped_result(s, &intent.result)? {
            None => "missing",
            Some(actual) => {
                if replacement.superseded_receipts.get(id) == Some(&actual) {
                    "superseded"
                } else {
                    "modified"
                }
            }
        });
    }
    result_state(s, intent)
}
fn run_summaries(s: &Session, journal: &Journal) -> Result<Vec<Value>> {
    journal.runs.iter().map(|(id,item)|{
        if item.experiment {
            let snap = load_snapshot(s, journal, id)?;
            if snap.step_test.is_some() {
                return graph_step_tests::summary(&snap);
            }
            return graph_experiments::summary(s, &snap);
        }
        if id==&journal.active_run_id{let snap=load_snapshot(s,journal,id)?;return Ok(json!({"run_id":id,"revision":snap.revision,"graph_id":snap.graph.id,"name":snap.graph.name,"status":snapshot_state(s,&snap)?.0,"result_states":result_states(s,&snap)?}))}
        let states:BTreeMap<_,_>=item.intents.iter().map(|(node,intent)|Ok((node.clone(),retained_result_state(s,node,intent,&item.intents)?))).collect::<Result<_>>()?;
        let status=if item.status=="succeeded"&&states.values().any(|state|matches!(*state,"modified"|"missing")){"stale"}else{item.status.as_str()};
        Ok(json!({"run_id":id,"revision":item.revision,"graph_id":item.graph_id,"name":item.name,"status":status,"result_states":states}))
    }).collect()
}
fn current_revision(s: &Session, p: &Value) -> Result<()> {
    if p["expected_project_revision"].as_u64() != Some(s.revision) {
        return Err(error("revision_conflict", "expected_project_revision", "Refresh native project revision"));
    }
    Ok(())
}
fn fresh(s: &Session, snap: &Snapshot) -> Result<()> {
    if project_hash(s)? != snap.baseline_hash {
        return Err(error("stale_inputs", "project", "Native content changed; resume and review again"));
    }
    Ok(())
}
fn node<'a>(snap: &'a Snapshot, id: &str) -> Result<&'a super::graph_definition::Node> {
    snap.graph.nodes.iter().find(|n| n.id == id).ok_or_else(|| error("invalid_reference", "node_id", "Unknown graph node"))
}
fn effect(snap: &Snapshot, id: &str) -> Result<Effect> {
    let n = node(snap, id)?;
    node_registry::catalog()
        .into_iter()
        .find(|t| t.id == n.node_type)
        .map(|t| t.effect)
        .ok_or_else(|| error("unknown_node_type", "node_id", "No registered adapter"))
}
fn state<'a>(snap: &'a Snapshot, id: &str) -> Result<&'a super::execution::StepState> {
    snap.run.states.get(id).ok_or_else(|| error("invalid_reference", "node_id", "Missing node state"))
}
fn input(snap: &Snapshot, id: &str, port: &str) -> Result<Value> {
    let step = snap.run.plan.steps.iter().find(|step| step.id == id).ok_or_else(|| error("invalid_reference", "node_id", "Missing step"))?;
    let reference: InputRef = serde_json::from_value(step.instructions["input_ports"][port].clone())
        .map_err(|e| error("invalid_port", format!("nodes.{id}.inputs.{port}"), e.to_string()))?;
    let artifact = state(snap, &reference.step)?.results.get(&reference.output).ok_or_else(|| error("missing_input", port, "Upstream artifact unavailable"))?;
    core(artifact.verify())?;
    if artifact.kind != reference.kind {
        return Err(error("type_mismatch", port, "Saved artifact has wrong type"));
    }
    Ok(artifact.payload.clone())
}
fn input_hash(snap: &Snapshot, id: &str) -> Result<String> {
    let mut values = BTreeMap::new();
    for edge in snap.graph.edges.iter().filter(|e| e.to.node == id) {
        values.insert(edge.to.port.clone(), input(snap, id, &edge.to.port)?);
    }
    digest(&values)
}
fn authorize(s: &Session, snap: &mut Snapshot, id: &str) -> Result<()> {
    let ih = input_hash(snap, id)?;
    let token = digest(
        &json!({"run":snap.run_id,"node":id,"attempt":state(snap,id)?.attempt,"graph":snap.graph,"input":ih,"project":snap.baseline_hash,"native_revision":s.revision,"run_revision":snap.revision}),
    )?;
    snap.authorizations.insert(id.into(), Authorization { token, project_revision: s.revision, project_hash: snap.baseline_hash.clone(), input_hash: ih });
    Ok(())
}
fn binding(s: &Session) -> Result<Value> {
    Ok(json!({"project_path":project_path(s)?,"sequence":s.state.active_sequence.map(|id|id.0),"project_revision":s.revision}))
}
fn check_sequence(s: &Session, value: &Value) -> Result<()> {
    if s.state.active_sequence.map(|id| id.0) != value["sequence"].as_u64() {
        return Err(error("wrong_sequence", "sequence", "Open the bound native source sequence"));
    }
    Ok(())
}
fn cut_versions(s: &Session) -> Vec<Value> {
    s.project
        .podcast_episodes
        .iter()
        .filter_map(|(id, record)| record.source_sequence.map(|source| json!({"id":id.0,"name":format!("Cut version {}",id.0),"source_sequence":source.0})))
        .collect()
}
fn episode(s: &Session) -> Result<Value> {
    let bound = binding(s)?;
    let id = bound["sequence"].as_u64().map(ItemId).ok_or_else(|| error("missing_input", "sequence", "Missing sequence"))?;
    let record = s.project.podcast_episodes.get(&id).ok_or_else(|| error("missing_input", "episode", "Import a saved native episode"))?;
    if record.source_sequence.is_some() {
        return Err(error("invalid_source", "episode", "Use the intact original source"));
    }
    let mut documents = BTreeMap::new();
    let mut hashes = BTreeMap::new();
    for name in ["transcript.json", "edits.json"] {
        let raw = record.documents.get(name).ok_or_else(|| error("missing_input", name, "Missing saved episode document"))?;
        if raw.len() > MAX_BYTES {
            return Err(error("limit", name, "Document exceeds 4 MiB"));
        }
        let value: Value = serde_json::from_str(raw).map_err(|e| error("invalid_input", name, e.to_string()))?;
        hashes.insert(name, format!("{:x}", Sha256::digest(raw.as_bytes())));
        documents.insert(name, value);
    }
    Ok(
        json!({"binding":bound,"documents":documents,"input_sha256":digest(&hashes)?,"transcript_sha256":hashes.get("transcript.json"),"analysis_sha256":hashes.get("edits.json")}),
    )
}
fn cut_candidates(context: &Value, settings: &Value) -> Result<Value> {
    let analysis = &context["documents"]["edits.json"];
    let words = context["documents"]["transcript.json"]["words"]
        .as_array()
        .filter(|w| w.len() <= 100000)
        .ok_or_else(|| error("invalid_input", "transcript.words", "Expected bounded words array"))?;
    let edits =
        analysis["edits"].as_array().filter(|e| e.len() <= 20000).ok_or_else(|| error("invalid_input", "analysis.edits", "Expected bounded edits array"))?;
    let duration = analysis["episode"]["durationSeconds"]
        .as_f64()
        .filter(|n| n.is_finite() && *n > 0.0 && *n <= 43200.0)
        .ok_or_else(|| error("invalid_input", "episode.durationSeconds", "Invalid episode duration"))?;
    let mut candidates = vec![];
    let mut ids = BTreeSet::new();
    for cut in edits.iter().filter(|e| e["kind"] == "cut") {
        let id = cut["id"].as_str().filter(|id| !id.is_empty() && id.len() <= 256).ok_or_else(|| error("invalid_input", "cuts.id", "Missing cut ID"))?;
        if !ids.insert(id) {
            return Err(error("invalid_input", "cuts.id", "Duplicate cut ID"));
        }
        let range = cut.get("aiRefined").filter(|v| !v.is_null()).unwrap_or(cut);
        let start = range["start"].as_f64().filter(|v| v.is_finite() && *v >= 0.0).ok_or_else(|| error("invalid_input", "cuts.start", "Invalid cut start"))?;
        let end = range["end"]
            .as_f64()
            .filter(|v| v.is_finite() && *v > start && *v <= duration)
            .ok_or_else(|| error("invalid_input", "cuts.end", "Invalid cut end"))?;
        if (!settings["include_pacing"].as_bool().unwrap_or(false) && crate::podcast_pacing::is_pacing(cut))
            || end - start > settings["max_duration_seconds"].as_f64().unwrap_or(f64::INFINITY)
        {
            continue;
        }
        let excerpt = words
            .iter()
            .filter(|w| w["end"].as_f64().is_some_and(|v| v > start) && w["start"].as_f64().is_some_and(|v| v < end))
            .filter_map(|w| w["word"].as_str())
            .take(100)
            .collect::<Vec<_>>()
            .join(" ");
        candidates.push(json!({"id":id,"start":start,"end":end,"label":cut["label"],"transcript":excerpt,"source":cut["source"]}));
        if candidates.len() > 2000 {
            return Err(error("limit", "candidates", "At most 2000 candidates"));
        }
    }
    Ok(
        json!({"binding":context["binding"],"input_sha256":context["input_sha256"],"candidates":candidates,"provenance":"saved native analysis; no new inference"}),
    )
}
fn adapter(s: &Session, snap: &Snapshot, id: &str) -> Result<Value> {
    let n = node(snap, id)?;
    match n.node_type.as_str() {
        "project.context" => binding(s),
        "footage.log" => super::footage_log::node_outputs(&n.settings).map_err(|e| error("missing_input", "analysis_dir", e)),
        "moments.pick" => pick_moments(n, &input(snap, id, "footage_log")?),
        "multicam.build" => super::graph_multicam::plan_build(&input(snap, id, "project")?, &input(snap, id, "sync_map")?, &n.settings)
            .map_err(|e| error("invalid_input", "sync_map", e)),
        "media.import" => super::graph_media::plan(s, &input(snap, id, "project")?, &n.settings).map_err(|e| error("invalid_input", "paths", e)),
        "media.place" | "audio.place" => {
            let media = if snap.graph.edges.iter().any(|edge| edge.to.node == id && edge.to.port == "media") { Some(input(snap, id, "media")?) } else { None };
            let settings = if n.settings["from_plan"] == true {
                super::edit_plan::place_settings(s, &input(snap, id, "plan")?, media.as_ref(), &n.settings).map_err(|e| error("invalid_input", "plan", e))?
            } else {
                n.settings.clone()
            };
            super::graph_place::plan(s, &input(snap, id, "project")?, media.as_ref(), &settings, n.node_type == "audio.place")
                .map_err(|e| error("invalid_input", "items", e))
        }
        "edit.plan" => super::edit_plan::plan(s, &input(snap, id, "project")?, &n.settings).map_err(|(code, message)| error(code, "path", message)),
        "shot.frame" => super::graph_picture::plan_frame(s, &input(snap, id, "project")?, &input(snap, id, "footage_log")?, &n.settings)
            .map_err(|e| error("invalid_input", id, e)),
        "still.save" => super::graph_still::plan(s, &input(snap, id, "project")?, &n.settings).map_err(|e| error("invalid_input", id, e)),
        "color.apply" => super::graph_picture::plan_color(s, &input(snap, id, "project")?, &n.settings).map_err(|e| error("invalid_input", id, e)),
        "clip.key" => {
            let log = if snap.graph.edges.iter().any(|edge| edge.to.node == id && edge.to.port == "footage_log") {
                Some(input(snap, id, "footage_log")?)
            } else {
                None
            };
            super::graph_picture::plan_key(s, &input(snap, id, "project")?, log.as_ref(), &n.settings).map_err(|e| error("invalid_input", id, e))
        }
        "clip.stabilize" => {
            let log = if snap.graph.edges.iter().any(|edge| edge.to.node == id && edge.to.port == "footage_log") {
                Some(input(snap, id, "footage_log")?)
            } else {
                None
            };
            super::graph_picture::plan_stabilize(s, &input(snap, id, "project")?, log.as_ref(), &n.settings).map_err(|e| error("invalid_input", id, e))
        }
        "judgment.edit" => super::judgment::plan(s, &input(snap, id, "project")?, &n.settings, id).map_err(|(code, message)| error(code, "path", message)),
        "captions.add" => {
            let log = if snap.graph.edges.iter().any(|edge| edge.to.node == id && edge.to.port == "footage_log") {
                Some(input(snap, id, "footage_log")?)
            } else {
                None
            };
            super::words::captions_with_faces(s, &input(snap, id, "project")?, log.as_ref(), &n.settings)
                .map_err(|(code, message)| error(code, "settings", message))
        }
        "chapters.find" => super::words::chapters(s, &input(snap, id, "project")?, &n.settings).map_err(|(code, message)| error(code, "path", message)),
        "text.write" => super::words::text(s, &input(snap, id, "project")?, &input(snap, id, "chapters")?, &n.settings, id)
            .map_err(|(code, message)| error(code, "path", message)),
        "graphic.place" => {
            let chapters =
                if snap.graph.edges.iter().any(|edge| edge.to.node == id && edge.to.port == "chapters") { Some(input(snap, id, "chapters")?) } else { None };
            let log = if snap.graph.edges.iter().any(|edge| edge.to.node == id && edge.to.port == "footage_log") {
                Some(input(snap, id, "footage_log")?)
            } else {
                None
            };
            super::graphic_steps::plan_place(s, &input(snap, id, "project")?, chapters.as_ref(), log.as_ref(), &n.settings)
                .map_err(|(code, message)| error(code, "design", message))
        }
        "graphic.create" => {
            let log = if snap.graph.edges.iter().any(|edge| edge.to.node == id && edge.to.port == "footage_log") {
                Some(input(snap, id, "footage_log")?)
            } else {
                None
            };
            super::graphic_steps::plan_create(s, &input(snap, id, "project")?, log.as_ref(), &n.settings, id)
                .map_err(|(code, message)| error(code, "path", message))
        }
        "native.result_context" | "cuts.result_context" => {
            let result = input(snap, id, "result")?;
            let sequence = result["sequence"]
                .as_u64()
                .map(ItemId)
                .ok_or_else(|| error("missing_input", "result.sequence", "Completed result has no explicit sequence"))?;
            if s.project.sequence(sequence).is_none() {
                return Err(error("missing_input", "result.sequence", "Completed native sequence no longer exists"));
            }
            Ok(json!({"project_path":project_path(s)?,"sequence":sequence.0,"project_revision":s.revision}))
        }
        "episode.context" => episode(s),
        "cuts.version" => super::graph_cuts::previous(
            s,
            &input(snap, id, "project")?,
            n.settings["sequence"].as_u64().ok_or_else(|| error("invalid_settings", "sequence", "Select a prior version"))?,
        )
        .map_err(|e| error("invalid_history", id, e)),
        "cleanup.suggest" => {
            let connected = |port: &str| snap.graph.edges.iter().any(|edge| edge.to.node == id && edge.to.port == port);
            let footage_log = if connected("footage_log") { Some(input(snap, id, "footage_log")?) } else { None };
            let history = if connected("history") { Some(input(snap, id, "history")?) } else { None };
            suggest_cleanup(s, n, &input(snap, id, "context")?, footage_log.as_ref(), history.as_ref())
        }
        "project.tracks" => {
            let bound = input(snap, id, "project")?;
            let sequence_id = bound["sequence"].as_u64().map(ItemId).ok_or_else(|| error("missing_input", "sequence", "The bound context has no sequence"))?;
            let sequence = s.project.sequence(sequence_id).ok_or_else(|| error("missing_input", "sequence", "Bound native sequence no longer exists"))?;
            let tracks: Vec<_> =
                sequence.all_tracks().map(|t| json!({"id":t.id.0,"name":t.name,"kind":t.kind,"volume_db":t.volume_db,"locked":t.locked})).collect();
            Ok(json!({"binding":bound,"tracks":tracks}))
        }
        "audio.gain.plan" => {
            let tracks = input(snap, id, "tracks")?;
            let target = n.settings["target_track"].as_u64().ok_or_else(|| error("invalid_settings", "target_track", "Need track ID"))?;
            let track = tracks["tracks"]
                .as_array()
                .and_then(|ts| ts.iter().find(|t| t["id"].as_u64() == Some(target)))
                .ok_or_else(|| error("invalid_reference", "target_track", "Track not present in bound input"))?;
            Ok(
                json!({"kind":"track_volume","binding":tracks["binding"],"target_track":target,"before_volume_db":track["volume_db"],"volume_db":n.settings["volume_db"]}),
            )
        }
        "review.cuts" => input(snap, id, "suggestions"),
        "review.artifact" => input(snap, id, "artifact"),
        "review.derivatives" => input(snap, id, "collection"),
        "lecture.selections" => super::graph_derivative_forms::form(s, &input(snap, id, "project")?).map_err(|e| error("invalid_human_input", id, e)),
        "review.native" => input(snap, id, "proposal"),
        "cuts.apply" => Ok(json!({"preview":input(snap,id,"reviewed")?})),
        "native.apply" => Ok(json!({"preview":input(snap,id,"reviewed")?})),
        "export.apply" => Ok(json!({"preview":input(snap,id,"reviewed")?})),
        other => Err(match super::retired::find(other, &node_registry::catalog()) {
            Some(retired) => error("retired_node_type", "node_id", retired.message),
            None => error("adapter_unavailable", "node_id", "No registered native adapter"),
        }),
    }
}
/// moments.pick in production (adapter) and in step tests: check the saved paper edit. Synchronous like cleanup.suggest
/// (the checker takes well under a second). ponytail: move to a job if a large analysis makes it slow.
fn pick_moments(n: &super::graph_definition::Node, footage_log: &Value) -> Result<Value> {
    let env = super::footage_log::Environment::configured().map_err(|e| error("adapter_unavailable", n.id.as_str(), e))?;
    super::footage_log::pick_outputs(&env, &n.settings, footage_log).map_err(|e| error("paper_edit", "path", e))
}
/// cleanup.suggest in production (adapter) and in step tests. Footage-analysis cleanup (when a footage log is
/// connected) plus, with `saved_cuts`, the saved analysis cuts that were `cuts.suggest` before 2026-11-04 (saved cuts
/// alone give exactly its old output), then prior cut versions merged in.
fn suggest_cleanup(s: &Session, n: &super::graph_definition::Node, context: &Value, footage_log: Option<&Value>, history: Option<&Value>) -> Result<Value> {
    let saved = if n.settings["saved_cuts"] == true { Some(cut_candidates(context, &n.settings)?) } else { None };
    let suggestions = match (footage_log, saved) {
        (None, Some(saved)) => saved,
        (None, None) => return Err(error("missing_input", "footage_log", "Connect a footage log or turn on cuts from the saved analysis")),
        (Some(log), saved) => {
            let sequence = context["binding"]["sequence"].as_u64().map(ItemId).ok_or_else(|| error("missing_input", "context", "Missing episode sequence"))?;
            let record = s.project.podcast_episodes.get(&sequence).ok_or_else(|| error("missing_input", "episode", "Import a saved native episode"))?;
            let mut out = super::cleanup::suggest(context, log, &record.media_path, &n.settings).map_err(|e| error("invalid_input", n.id.as_str(), e))?;
            if let Some(saved) = saved {
                // Saved cuts first; a cleanup cut an earlier run already added to the analysis is listed once.
                let mut all = saved["candidates"].as_array().cloned().unwrap_or_default();
                let known: BTreeSet<String> = all.iter().filter_map(|c| c["id"].as_str().map(str::to_owned)).collect();
                all.extend(out["candidates"].as_array().into_iter().flatten().filter(|c| !c["id"].as_str().is_some_and(|id| known.contains(id))).cloned());
                if all.len() > 2000 {
                    return Err(error("limit", "candidates", "At most 2000 candidates"));
                }
                out["candidates"] = Value::Array(all);
            }
            out
        }
    };
    match history {
        Some(history) => super::graph_cuts::merge_candidates(context, &suggestions, history).map_err(|e| error("invalid_history", n.id.as_str(), e)),
        None => Ok(suggestions),
    }
}
/// assemble.sequence preparation shared by production runs and step tests. `get` answers None for an unconnected port.
fn assemble_task(s: &Session, graph_id: &str, n: &super::graph_definition::Node, get: impl Fn(&str) -> Option<Result<Value>>) -> Result<Task> {
    Ok(Task::Assemble {
        binding: get("project").ok_or_else(|| error("missing_input", "project", "Connect the project"))??,
        paper_edit: get("paper_edit").transpose()?,
        sync_map: get("sync_map").transpose()?,
        media: get("media").transpose()?,
        settings: n.settings.clone(),
        // Stable per workflow and step (forks get their own graph id), so a rerun replaces its own sequence.
        identity: digest(&json!({"project":project_path(s)?,"workflow":graph_id,"node":n.id}))?,
    })
}
/// Derivative preparation shared by production runs and step tests.
fn derivative_task(n: &super::graph_definition::Node, binding: Value, selections: Value, output_dir: std::path::PathBuf) -> Result<Task> {
    Ok(Task::Derivatives {
        binding,
        selections,
        kind: if n.node_type == "lecture.clips.prepare" { super::graph_derivatives::Kind::Clips } else { super::graph_derivatives::Kind::Thumbnails },
        settings: n.settings.clone(),
        output_dir,
        environment: super::graph_derivatives::environment().map_err(|e| error("adapter_unavailable", n.id.as_str(), e))?,
    })
}
fn complete(snap: &mut Snapshot, token: &Token, payload: Value) -> Result<()> {
    let step = snap.run.plan.steps.iter().find(|s| s.id == token.step_id).ok_or_else(|| error("invalid_reference", "node_id", "Missing step"))?;
    // A multi-output adapter (footage.log) returns one payload per output port name.
    let results = if step.outputs.len() > 1 {
        step.outputs
            .iter()
            .map(|(port, kind)| Ok((port.clone(), core(Artifact::new(kind.clone(), payload[port.as_str()].clone()))?)))
            .collect::<Result<BTreeMap<_, _>>>()?
    } else {
        let (port, kind) = step.outputs.iter().next().ok_or_else(|| error("invalid_port", "outputs", "Adapter requires one output"))?;
        BTreeMap::from([(port.clone(), core(Artifact::new(kind.clone(), payload))?)])
    };
    core(snap.run.complete(token, results))
}
fn job_input_hash(snap: &Snapshot, id: &str) -> Result<String> {
    digest(&(node(snap, id)?, input_hash(snap, id)?))
}
fn job_owner(s: &Session, snap: &Snapshot, id: &str) -> Result<Owner> {
    Ok(Owner {
        project_path: snap.project_path.clone(),
        run_id: snap.run_id.clone(),
        node_id: id.into(),
        attempt: state(snap, id)?.attempt,
        input_hash: job_input_hash(snap, id)?,
        graph_revision: snap.graph_revision,
        project_hash: project_hash(s)?,
    })
}
fn abandon(snap: &mut Snapshot, ids: &BTreeSet<String>) -> Result<()> {
    for id in ids {
        if let Some(job) = snap.jobs.remove(id)
            && let Some(job_id) = job.job_id
        {
            graph_jobs::global().discard(&job_id, &job.owner).map_err(|e| error("job_state", "jobs", e))?;
        }
    }
    Ok(())
}
fn downstream(snap: &Snapshot, roots: &BTreeSet<String>) -> BTreeSet<String> {
    let mut all = roots.clone();
    loop {
        let before = all.len();
        for edge in &snap.graph.edges {
            if all.contains(&edge.from.node) {
                all.insert(edge.to.node.clone());
            }
        }
        if before == all.len() {
            return all;
        }
    }
}
fn rerun(snap: &mut Snapshot, roots: &BTreeSet<String>) -> Result<()> {
    let all = downstream(snap, roots);
    if all.iter().any(|id| snap.intents.contains_key(id) && state(snap, id).is_ok_and(|st| st.status == Status::Succeeded)) {
        return Err(error("native_replay_forbidden", "nodes", "Retry would invalidate completed native work"));
    }
    abandon(snap, &all)?;
    for root in roots {
        core(snap.run.rerun(root))?;
    }
    if let Some(review) = &mut snap.structure_review
        && all.iter().any(|id| review.nodes.contains(id))
    {
        review.approved = false;
    }
    snap.review_drafts.retain(|id, _| !all.contains(id));
    snap.authorizations.clear();
    Ok(())
}
fn preparation_task(s: &Session, snap: &Snapshot, id: &str) -> Result<Option<Task>> {
    let n = node(snap, id)?;
    let task = match n.node_type.as_str() {
        "media.file" => Task::MediaFile { path: n.settings["path"].as_str().ok_or_else(|| error("invalid_settings", "path", "Choose a media file"))?.into() },
        "artifact.supplied" => {
            let mut dependencies = BTreeMap::new();
            for edge in snap.graph.edges.iter().filter(|edge| edge.to.node == id) {
                dependencies.insert(edge.to.port.clone(), input(snap, id, &edge.to.port)?);
            }
            Task::SuppliedArtifact {
                path: n.settings["path"].as_str().ok_or_else(|| error("invalid_settings", "path", "Choose a supplied artifact"))?.into(),
                contract: n.settings["contract"].as_str().ok_or_else(|| error("invalid_settings", "contract", "Choose an artifact contract"))?.into(),
                dependencies,
            }
        }
        "scene.plan" => Task::ScenePlan { reviewed: input(snap, id, "authored")?, binding: input(snap, id, "project")? },
        "map.prepare" => {
            let root = std::path::PathBuf::from(format!("{}.fcgraph-jobs", project_path(s)?));
            std::fs::create_dir_all(&root).map_err(|e| error("job_io", "map", e.to_string()))?;
            Task::Map {
                binding: input(snap, id, "project")?,
                settings: n.settings.clone(),
                output_dir: root.join(digest(&(snap.run_id.clone(), id, state(snap, id)?.attempt))?),
            }
        }
        "lecture.selections.file" => Task::LectureSelections {
            path: n.settings["path"].as_str().ok_or_else(|| error("invalid_settings", "path", "Choose saved selections"))?.into(),
            transcript: n.settings["transcript_path"].as_str().ok_or_else(|| error("invalid_settings", "transcript_path", "Choose source transcript"))?.into(),
        },
        "lecture.clips.prepare" | "lecture.thumbnails.prepare" => {
            let root = std::path::PathBuf::from(format!("{}.fcgraph-jobs", project_path(s)?));
            std::fs::create_dir_all(&root).map_err(|e| error("job_io", "jobs", e.to_string()))?;
            derivative_task(
                n,
                input(snap, id, "project")?,
                input(snap, id, "selections")?,
                root.join(digest(&(snap.run_id.clone(), id, state(snap, id)?.attempt))?),
            )?
        }
        "lecture.scenes.plan" | "lecture.band.plan" | "lecture.chapters.plan" => Task::LectureScenes {
            binding: input(snap, id, "project")?,
            reviewed: input(snap, id, "authored")?,
            settings: n.settings.clone(),
            scene_role: match n.node_type.as_str() {
                "lecture.band.plan" => Some("lecture-band".into()),
                "lecture.chapters.plan" => Some("chapter-card".into()),
                _ => None,
            },
        },
        "assemble.sequence" => assemble_task(s, &snap.graph.id, n, |port| {
            snap.graph.edges.iter().any(|edge| edge.to.node == id && edge.to.port == port).then(|| input(snap, id, port))
        })?,
        "export.plan" => Task::ExportPlan { binding: input(snap, id, "project")?, settings: n.settings.clone() },
        "edit.check" => Task::EditCheck { binding: input(snap, id, "project")?, settings: n.settings.clone() },
        "layout.review" => Task::LayoutReview {
            binding: input(snap, id, "project")?,
            footage_log: if snap.graph.edges.iter().any(|edge| edge.to.node == id && edge.to.port == "footage_log") {
                Some(input(snap, id, "footage_log")?)
            } else {
                None
            },
            settings: n.settings.clone(),
        },
        "footage.analyze" => {
            let root = std::path::PathBuf::from(format!("{}.fcgraph-jobs", project_path(s)?));
            std::fs::create_dir_all(&root).map_err(|e| error("job_io", "jobs", e.to_string()))?;
            Task::FootageAnalyze {
                footage_log: input(snap, id, "footage_log")?,
                settings: n.settings.clone(),
                output_dir: root.join(digest(&(snap.run_id.clone(), id, state(snap, id)?.attempt))?),
                environment: super::footage_log::Environment::configured().map_err(|e| error("adapter_unavailable", id, e))?,
            }
        }
        "sound.level.plan" => Task::SoundLevel { binding: input(snap, id, "tracks")?["binding"].clone(), settings: n.settings.clone() },
        "multicam.switch" => Task::MulticamSwitch { binding: input(snap, id, "project")?, settings: n.settings.clone(), step: id.to_owned() },
        "subject.cutout" => {
            // Cached cutout frames live beside the project, inside its (approved) folder.
            let root = std::path::PathBuf::from(format!("{}.cutouts", project_path(s)?));
            let environment = super::graph_picture::CutoutEnvironment::configured(&root).map_err(|e| error("missing_environment", "model", e))?;
            Task::SubjectCutout { binding: input(snap, id, "project")?, settings: n.settings.clone(), root, environment }
        }
        _ => return Ok(None),
    };
    Ok(Some(task))
}
fn start_job(s: &Session, snap: &mut Snapshot, id: &str, task: Task, native_apply: bool) -> Result<()> {
    let owner = job_owner(s, snap, id)?;
    snap.jobs.insert(id.into(), JobBinding { owner: owner.clone(), job_id: None, native_apply });
    save(s, snap)?; // The attempt exists durably before a worker can finish.
    match graph_jobs::global().start(s, owner.clone(), task) {
        Ok(job_id) => {
            snap.jobs.insert(id.into(), JobBinding { owner: owner.clone(), job_id: Some(job_id.clone()), native_apply });
            if let Err(e) = save(s, snap) {
                let _ = graph_jobs::global().discard(&job_id, &owner);
                return Err(e);
            }
        }
        Err(message) => {
            snap.jobs.remove(id);
            let token = Token { run_id: snap.run_id.clone(), step_id: id.into(), attempt: owner.attempt };
            core(snap.run.fail(&token, message))?;
        }
    }
    Ok(())
}
fn poll_jobs(s: &mut Session, snap: &mut Snapshot) -> Result<()> {
    if snap.run.cancelled {
        return Ok(());
    }
    let jobs: Vec<_> = snap.jobs.iter().map(|(id, job)| (id.clone(), job.clone())).collect();
    for (id, job) in jobs {
        let token = Token { run_id: snap.run_id.clone(), step_id: id.clone(), attempt: job.owner.attempt };
        let current = job_owner(s, snap, &id)?;
        if current != job.owner || state(snap, &id)?.status != Status::Preparing {
            abandon(snap, &BTreeSet::from([id.clone()]))?;
            if state(snap, &id)?.status == Status::Preparing {
                core(snap.run.fail(&token, "Preparation identity changed; resume with a fresh attempt".into()))?;
            }
            continue;
        }
        let status =
            job.job_id.as_deref().map(|job_id| graph_jobs::global().poll(job_id, &job.owner)).transpose().map_err(|e| error("job_state", "jobs", e))?.flatten();
        if status.is_none() {
            snap.jobs.remove(&id);
            core(snap.run.fail(&token, "Preparation worker is missing after interruption; resume with a fresh attempt".into()))?;
            continue;
        }
        if status.is_some_and(|st| matches!(st.state, graph_jobs::State::Running | graph_jobs::State::Cancelling)) {
            continue;
        }
        let Some(job_id) = job.job_id else { continue };
        let completion = graph_jobs::global().take(&job_id, &job.owner).map_err(|e| error("job_state", "jobs", e))?;
        snap.jobs.remove(&id);
        match completion {
            Some(Completion::Succeeded(JobOutput::Media(media))) => complete(snap, &token, encode(&media)?)?,
            Some(Completion::Succeeded(JobOutput::Artifact(artifact))) => {
                complete(snap, &token, artifact)?;
                if matches!(effect(snap, &id)?, Effect::Review | Effect::Export) {
                    core(snap.run.begin_apply(&token))?;
                    core(snap.run.finish_apply(&token))?;
                }
            }
            Some(Completion::Succeeded(JobOutput::Candidate { project, state: candidate_state, result })) => {
                if !job.native_apply {
                    return Err(error("invalid_job", "jobs", "Unapproved native candidate"));
                }
                complete(snap, &token, result.clone())?;
                let mut candidate = crate::podcast_assistant::snapshot(s);
                candidate.path = s.path.clone();
                candidate.project = std::sync::Arc::new(*project);
                candidate.state = *candidate_state;
                publish_candidate(s, snap, &id, candidate, result)?;
            }
            Some(Completion::Failed(message)) => core(snap.run.fail(&token, message.chars().take(4000).collect()))?,
            Some(Completion::Cancelled) => core(snap.run.fail(&token, "Preparation cancelled; explicit retry required".into()))?,
            None => core(snap.run.fail(&token, "Preparation completion unavailable; resume with a fresh attempt".into()))?,
        }
    }
    Ok(())
}
fn drive(s: &Session, snap: &mut Snapshot) -> Result<()> {
    // A native candidate publishes a new project hash. Schedule further
    // preparation only after it settles so unrelated workers keep valid owners.
    if snap.jobs.values().any(|job| job.native_apply) {
        return Ok(());
    }
    for _ in 0..64 {
        let Some(step) = snap.run.ready().into_iter().find(|step| snap.structure_review.as_ref().is_none_or(|review| review.permits(&step.id))).cloned() else {
            break;
        };
        let token = core(snap.run.start(&step.id))?;
        match preparation_task(s, snap, &step.id) {
            Ok(Some(task)) => {
                start_job(s, snap, &step.id, task, false)?;
                continue;
            }
            Ok(None) => {}
            Err(e) => {
                core(snap.run.fail(&token, e.message.chars().take(4000).collect()))?;
                continue;
            }
        }
        let prepared = adapter(s, snap, &step.id).and_then(|payload| complete(snap, &token, payload));
        if let Err(e) = prepared {
            let message = format!("{} [{}]: {}", e.field, e.code, e.message).chars().take(4000).collect();
            core(snap.run.fail(&token, message))?;
            continue;
        }
        if matches!(effect(snap, &step.id)?, Effect::Native | Effect::Export) {
            let reviewed = input(snap, &step.id, "reviewed")?;
            if reviewed["authorization"]["project_hash"] == snap.baseline_hash && reviewed["authorization"]["project_revision"].as_u64() == Some(s.revision) {
                authorize(s, snap, &step.id)?;
            }
        }
    }
    Ok(())
}
fn preview(s: &Session, snap: &Snapshot, id: &str) -> Result<Value> {
    let n = node(snap, id)?;
    if n.node_type == "lecture.selections" {
        let mut form = super::graph_derivative_forms::form(s, &input(snap, id, "project")?).map_err(|e| error("invalid_human_input", id, e))?;
        if let Some(values) = snap.review_drafts.get(id).and_then(|draft| draft.get("values")) {
            form["initial"] = values.clone();
        }
        return Ok(json!({"form":form,"summary":form["summary"]}));
    }
    if n.node_type == "review.derivatives" {
        let collection = input(snap, id, "collection")?;
        return Ok(
            json!({"summary":"Review the actual editable candidates; the live project stays unchanged","collection_sha256":digest(&collection)?,"collection":collection}),
        );
    }
    if n.node_type == "review.artifact" {
        let artifact = input(snap, id, "artifact")?;
        return Ok(json!({"summary":"Review the supplied content; approval is tied to these exact bytes","artifact":artifact}));
    }
    if n.node_type == "review.cuts" {
        let source = input(snap, id, "suggestions")?;
        return Ok(
            json!({"candidates":source["candidates"],"decisions":snap.review_drafts.get(id).cloned().unwrap_or(json!({})),"previous_cut_ids":source["history"]["previous_cut_ids"],"previous_removals":source["history"]["previous_removals"],"prior_sequence":source["history"]["prior_sequence"]}),
        );
    }
    if n.node_type == "cuts.apply" {
        let reviewed = input(snap, id, "reviewed")?;
        return Ok(
            json!({"candidates":reviewed["source"]["candidates"],"decisions":reviewed["decisions"],"summary":"Apply the explicitly approved source cuts as a new native version"}),
        );
    }
    let source = if n.node_type == "review.native" { input(snap, id, "proposal")? } else { input(snap, id, "reviewed")?["source"].clone() };
    let source = versioned(s, snap, source);
    if source["kind"] != "track_volume" {
        return Ok(
            json!({"proposal":source,"summary":source.get("summary").cloned().unwrap_or(json!("Apply the reviewed native composition proposal")),"before":source["before"],"after":source["after"]}),
        );
    }
    let sequence =
        source["binding"]["sequence"].as_u64().map(ItemId).ok_or_else(|| error("invalid_proposal", "sequence", "Missing explicit target sequence"))?;
    let track = source["target_track"].as_u64().ok_or_else(|| error("invalid_proposal", "target_track", "Missing target track"))?;
    let actual = s
        .project
        .sequence(sequence)
        .and_then(|q| q.all_tracks().find(|t| t.id.0 == track))
        .ok_or_else(|| error("invalid_reference", "target_track", "Target track no longer exists"))?;
    Ok(
        json!({"proposal":{"kind":"track-gain","sequence":sequence.0,"target_track":track,"volume_db":source["volume_db"],"before_volume_db":actual.volume_db},"summary":format!("Set {} volume to {} dB",actual.name,source["volume_db"])}),
    )
}
fn snapshot_state(s: &Session, snap: &Snapshot) -> Result<(&'static str, bool)> {
    let current = project_hash(s)?;
    let uncertain = snap.run.states.values().any(|st| matches!(st.status, Status::Applying | Status::Uncertain));
    let result_states = result_states(s, snap)?;
    let succeeded = snap.run.states.values().all(|st| st.status == Status::Succeeded);
    let failed = snap.run.states.values().any(|st| st.status == Status::Failed);
    let preparing = snap.run.states.values().any(|st| st.status == Status::Preparing);
    let stale = if succeeded { result_states.values().any(|state| matches!(state.as_str(), "modified" | "missing")) } else { current != snap.baseline_hash };
    let status = if uncertain {
        "uncertain"
    } else if snap.run.cancelled {
        "cancelled"
    } else if stale {
        "stale"
    } else if preparing {
        "preparing"
    } else if failed {
        "failed"
    } else if snap.structure_review.as_ref().is_some_and(|review| !review.approved && review.ready(snap)) {
        "awaiting_structure_review"
    } else if succeeded {
        "succeeded"
    } else {
        "awaiting_review"
    };
    Ok((status, stale))
}
fn view(s: &Session, snap: &Snapshot) -> Result<Value> {
    let (status, stale) = snapshot_state(s, snap)?;
    let result_states = result_states(s, snap)?;
    let mut waiting = vec![];
    for (id, st) in &snap.run.states {
        if st.status == Status::AwaitingReview {
            let ef = effect(snap, id)?;
            let preview = match preview(s, snap, id) {
                Ok(value) => value,
                Err(e) => json!({"error":e}),
            };
            let token = if stale { None } else { snap.authorizations.get(id).filter(|a| a.project_revision == s.revision).map(|a| a.token.clone()) };
            waiting.push(json!({"node_id":id,"effect":ef,"preview":preview,"review_token":token,"review":review_timing(snap,id)}));
        }
    }
    let mut outputs = BTreeMap::new();
    for o in &snap.graph.outputs {
        if state(snap, &o.node)?.status == Status::Succeeded
            && let Some(a) = state(snap, &o.node)?.results.get(&o.port)
        {
            outputs.insert(o.name.clone(), a.clone());
        }
    }
    let mut value = encode(snap)?;
    value["status"] = json!(status);
    value["waiting"] = json!(waiting);
    value["outputs"] = json!(outputs);
    value["project_revision"] = json!(s.revision);
    value["result_states"] = json!(result_states);
    let statuses:BTreeMap<_,_>=snap.jobs.iter().map(|(node,job)|{
        let status=job.job_id.as_deref().map(|id|graph_jobs::global().poll(id,&job.owner)).transpose().map_err(|e|error("job_state","jobs",e))?.flatten();
        Ok((node.clone(),json!({"owner":job.owner,"job_id":job.job_id,"native_apply":job.native_apply,"state":status.as_ref().map(|st|encode(&st.state)).transpose()?.unwrap_or(json!("interrupted")),"stage":status.map(|st|st.stage).unwrap_or_else(||"worker_missing".into())})))
    }).collect::<Result<_>>()?;
    value["jobs"] = json!(statuses);
    value["review"] = review_summary(snap);
    value["phase"] = json!(if status == "succeeded" {
        "complete"
    } else if snap.structure_review.as_ref().is_some_and(|r| !r.approved) {
        "structure"
    } else {
        "finishing"
    });
    value["progress"] = json!({"completed":snap.run.states.values().filter(|st|st.status == Status::Succeeded).count(),"total":snap.run.states.len(),"running":snap.jobs.len()});
    Ok(value)
}
/// Review modes: which waiting review points to show now, and the end review (in run order) once nothing else can move.
fn review_timing(snap: &Snapshot, id: &str) -> super::review_mode::Review {
    use super::review_mode::{Mode, Review};
    let default = super::review_mode::timing(&snap.graph, id);
    if !snap.structure_review.as_ref().is_some_and(|r| !r.approved && r.nodes.contains(id))
        || snap.graph.review_mode == Some(Mode::Careful)
        || !snap.graph.nodes.iter().any(|n| n.id == id && matches!(n.node_type.as_str(), "review.native" | "native.apply"))
        || !structure_review::structural(structure_review::source_type(&snap.graph, id))
    {
        return default;
    }
    // Respect explicit review choices along this step's own plumbing only.
    let mut at = id;
    for _ in 0..snap.graph.nodes.len() {
        if snap.graph.reviews.get(at) == Some(&Review::Now) {
            return Review::Now;
        }
        let Some(n) = snap.graph.nodes.iter().find(|n| n.id == at) else { return default };
        if !matches!(n.node_type.as_str(), "review.native" | "native.apply") {
            break;
        }
        let Some(edge) = snap.graph.edges.iter().find(|e| e.to.node == at) else { return default };
        at = &edge.from.node;
    }
    // Judgment can also carry a graphic import. Run's structural authorization is
    // only for these inspected timeline commands, never designs or unknown actions.
    if structure_review::source_type(&snap.graph, id) == "judgment.edit" {
        let source = if node(snap, id).is_ok_and(|n| n.node_type == "review.native") {
            input(snap, id, "proposal")
        } else {
            input(snap, id, "reviewed").map(|v| v["source"].clone())
        };
        let safe = source.is_ok_and(|v| {
            v["commands"].as_array().is_some_and(|commands| {
                commands.iter().all(|c| {
                    matches!(
                        c["id"].as_str(),
                        Some("sequence.extract" | "sequence.lift" | "timeline.razor" | "markers.add" | "markers.setInOut" | "markers.clearInOut")
                    )
                })
            })
        });
        if !safe {
            return Review::Now;
        }
    }
    Review::Auto
}
fn review_summary(snap: &Snapshot) -> Value {
    use super::review_mode::Review;
    let waiting: Vec<(&str, Review)> = snap
        .run
        .plan
        .steps
        .iter()
        .filter(|st| snap.run.states.get(&st.id).is_some_and(|state| state.status == Status::AwaitingReview))
        .map(|st| (st.id.as_str(), review_timing(snap, &st.id)))
        .collect();
    let pick = |want: Review| waiting.iter().filter(|(_, r)| *r == want).map(|(id, _)| *id).collect::<Vec<_>>();
    let (now, end) = (pick(Review::Now), pick(Review::End));
    let moving = snap.run.states.values().any(|st| matches!(st.status, Status::Preparing | Status::Applying)) || !pick(Review::Auto).is_empty();
    json!({"mode":snap.graph.review_mode.unwrap_or_default(),"now":now,"end":end,"end_ready":now.is_empty() && !moving && !end.is_empty()})
}
fn response(s: &Session, snap: &Snapshot) -> Result<Value> {
    Ok(json!({"ok":true,"contract_version":CONTRACT,"project_revision":s.revision,"snapshot":view(s,snap)?}))
}
fn publish(s: &mut Session, snap: &mut Snapshot, id: &str, p: &Value) -> Result<()> {
    let auth = snap.authorizations.get(id).ok_or_else(|| error("review_required", "review_token", "Explicit fresh review required"))?;
    if p["review_token"].as_str() != Some(&auth.token)
        || auth.project_revision != s.revision
        || auth.project_hash != project_hash(s)?
        || auth.input_hash != input_hash(snap, id)?
    {
        return Err(error("stale_approval", "review_token", "Review native changes again"));
    }
    let reviewed = input(snap, id, "reviewed")?;
    let mut source = reviewed["source"].clone();
    if node(snap, id)?.node_type == "native.apply" {
        source = versioned(s, snap, source);
        // multicam.build on a sequence this run already made works on it instead of making another version.
        if source["kind"] == "multicam_build" && source["binding"]["sequence"].as_u64().is_some_and(|q| own_sequences(snap, id).contains(&q)) {
            source["in_place"] = json!(true);
        }
    }
    let source = &source;
    // An assembled sequence is new and never edits the bound one, so any open sequence will do (a rerun usually
    // runs with the previous one open). Project identity is still checked inside the apply.
    if source["kind"] != "assemble-sequence" {
        check_sequence(s, &source["binding"])?;
    }
    if node(snap, id)?.node_type == "export.apply" {
        if source["kind"] != "export-media" {
            return Err(error("invalid_proposal", "proposal", "Export requires a fixed encoder proposal"));
        }
        core(snap.run.rerun(id))?;
        core(snap.run.start(id))?;
        snap.authorizations.remove(id);
        let root = std::path::PathBuf::from(format!("{}.fcgraph-jobs", project_path(s)?));
        std::fs::create_dir_all(&root).map_err(|e| error("job_io", "export", e.to_string()))?;
        let context = super::graph_export::ExportContext {
            output_dir: root.join(digest(&(snap.run_id.clone(), id, state(snap, id)?.attempt))?),
            input_id: format!("{}-{}", id, state(snap, id)?.attempt),
        };
        return start_job(s, snap, id, Task::Export { proposal: source.clone(), context }, false);
    }
    // track_volume and sound_level publish synchronously below (cheap mixer/sound cleanup
    // commands). multicam_build/multicam_switch take the candidate job like other content; judgment-plan publishes below.
    let synchronous =
        ["track_volume", "sound_level", "judgment-plan", "edit-check", "media-place", "audio-place", "graphic-commands", "graphic-design", "still-save"];
    if node(snap, id)?.node_type == "native.apply"
        && !synchronous.iter().any(|kind| source["kind"] == *kind)
        && !super::words::KINDS.contains(&source["kind"].as_str().unwrap_or(""))
    {
        // Explicit Apply authorizes only this attempt; heavy integrity checks and
        // candidate construction happen off the UI thread before live publication.
        core(snap.run.rerun(id))?;
        core(snap.run.start(id))?;
        snap.authorizations.remove(id);
        return start_job(s, snap, id, Task::NativeContent { proposal: source.clone() }, true);
    }
    let mut work = crate::podcast_assistant::snapshot(s);
    work.path = s.path.clone();
    let result = match node(snap, id)?.node_type.as_str() {
        // Synchronous native proposals.
        "native.apply" => match source["kind"].as_str() {
            Some("track_volume") => {
                let target = source["target_track"].as_u64().ok_or_else(|| error("invalid_proposal", "target_track", "Missing target track"))?;
                let db = source["volume_db"]
                    .as_f64()
                    .filter(|v| v.is_finite() && (-96.0..=15.0).contains(v))
                    .ok_or_else(|| error("invalid_proposal", "volume_db", "Invalid track level"))?;
                native(work.execute("timeline.setTrack", json!({"track":target,"volumeDb":db})))?;
                json!({"sequence":source["binding"]["sequence"],"target_track":target,"volume_db":db})
            }
            Some("sound_level") => apply_sound_level(&mut work, source)?,
            Some("judgment-plan") => native(super::judgment::apply(&mut work, source))?,
            Some("edit-check") => native(super::graph_check::apply(&mut work, source))?,
            Some("media-place" | "audio-place") => native(super::graph_place::apply(&mut work, source))?,
            Some(kind) if super::words::KINDS.contains(&kind) => native(super::words::apply(&mut work, source))?,
            Some("graphic-commands") => native(super::graphic_steps::apply_commands(&mut work, source))?,
            Some("graphic-design") => native(super::graphic_steps::apply_design(s, source))?,
            Some("still-save") => native(super::graph_still::apply(&mut work, source))?,
            _ => return Err(error("invalid_proposal", "proposal", "Unsupported native proposal kind")),
        },
        "cuts.apply" => {
            super::graph_cuts::verify_recordings(s, &source["binding"]).map_err(|e| error("stale_recording", "source", e))?;
            if source.get("history").is_some() {
                let previous = &reviewed["cumulative"];
                let original_decisions: BTreeMap<String, String> = source["candidates"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|c| c["id"].as_str())
                    .map(|id| {
                        (
                            id.to_owned(),
                            if previous["new_cut_ids"].as_array().is_some_and(|ids| ids.iter().any(|v| v == id)) { "approved" } else { "skipped" }.into(),
                        )
                    })
                    .collect();
                let checked = super::graph_cuts::cumulative_decisions(
                    s,
                    source,
                    &json!({"decisions":original_decisions,"confirmed_cumulative_cut_ids":previous["all_cut_ids"]}),
                )
                .map_err(|e| error("invalid_history", "source", e))?;
                if !checked["reuse_result"].is_null() {
                    return publish_candidate(s, snap, id, work, checked["reuse_result"].clone());
                }
            }
            let decisions: BTreeMap<String, String> =
                serde_json::from_value(reviewed["decisions"].clone()).map_err(|e| error("invalid_proposal", "decisions", e.to_string()))?;
            if !decisions.values().any(|v| v == "approved") {
                return publish_candidate(
                    s,
                    snap,
                    id,
                    work,
                    json!({"sequence":source["binding"]["sequence"],"changed":false,"removed_seconds":0,"reason":"No cuts approved; continue with the unchanged source"}),
                );
            }
            let sequence = source["binding"]["sequence"].as_u64().map(ItemId).ok_or_else(|| error("missing_input", "sequence", "Missing source"))?;
            let record = work.project.podcast_episodes.get(&sequence).ok_or_else(|| error("missing_input", "episode", "Missing source episode"))?;
            let mut sheet: Value =
                serde_json::from_str(record.documents.get("edits.json").ok_or_else(|| error("missing_input", "analysis", "Missing analysis"))?)
                    .map_err(|e| error("invalid_input", "analysis", e.to_string()))?;
            // cleanup.suggest cuts join the saved analysis here, inside this same single Undo.
            if super::cleanup::add_approved(&mut sheet, &source["candidates"], &decisions).map_err(|e| error("invalid_proposal", "candidates", e))? {
                let document: std::sync::Arc<str> = sheet.to_string().into();
                native(work.edit("Add cleanup cuts", |project, _| {
                    project.podcast_episodes.get_mut(&sequence).ok_or(crate::EngineError::NoSequence)?.documents.insert("edits.json".into(), document);
                    Ok(())
                }))?;
            }
            for cut in sheet["edits"].as_array().into_iter().flatten().filter(|e| e["kind"] == "cut") {
                let cut_id = cut["id"].as_str().ok_or_else(|| error("invalid_input", "cuts.id", "Missing cut ID"))?;
                let decision = if decisions.get(cut_id).is_some_and(|d| d == "approved") { "approved" } else { "skipped" };
                native(work.execute("podcast.episode.reviewCut", json!({"id":cut_id,"status":decision})))?;
            }
            let applied = native(work.execute("podcast.episode.applyCuts", json!({})))?;
            native(super::graph_cuts::mark_cuts(&mut work, id, sequence))?;
            // The cut is this run's version of the source, named like every other version.
            let name = super::version::next_name(&work.project, sequence);
            if let Some(item) = applied["sequence"].as_u64().and_then(|q| std::sync::Arc::make_mut(&mut work.project).item_mut(ItemId(q))) {
                item.name = name;
            }
            // made from the bound sequence: a version of an edit gets its next version (version.rs `tag`)
            let mut applied = applied;
            if applied["sequence"].as_u64().is_some_and(|q| q != sequence.0) {
                applied["previous_version"] = sequence.0.into();
            }
            applied
        }
        _ => return Err(error("invalid_proposal", "node_id", "Not a native adapter")),
    };
    publish_candidate(s, snap, id, work, result)
}
/// Apply a `sound_level` proposal inside the candidate session: per-track fader relative to the
/// proposed `before_volume_db`, then (when requested) sound cleanup DeNoise at default intensity
/// on the dialogue-tagged clips of the measured tracks. publish_candidate commits it as one undo.
fn apply_sound_level(work: &mut Session, source: &Value) -> Result<Value> {
    let mut measured = BTreeSet::new();
    let mut applied = Vec::new();
    for t in source["tracks"].as_array().into_iter().flatten() {
        let Some(track) = t["track"].as_u64() else { continue };
        if t.get("skipped").is_some() {
            continue;
        }
        measured.insert(track);
        let gain = t["gain_db"].as_f64().filter(|v| v.is_finite()).unwrap_or(0.0);
        if gain == 0.0 {
            continue;
        }
        let before =
            t["before_volume_db"].as_f64().filter(|v| v.is_finite()).ok_or_else(|| error("invalid_proposal", "before_volume_db", "Missing track level"))?;
        let db = (before + gain).clamp(-96.0, 15.0);
        native(work.execute("timeline.setTrack", json!({"track":track,"volumeDb":db})))?;
        applied.push(json!({"track":track,"volume_db":db}));
    }
    let denoise = source["denoise"].as_bool().unwrap_or(false);
    if denoise {
        let clips: Vec<u64> = work
            .active_sequence()
            .map(|seq| {
                seq.audio_tracks
                    .iter()
                    .filter(|tr| measured.contains(&tr.id.0))
                    .flat_map(|tr| tr.items.iter())
                    .filter(|it| it.essential.as_ref().is_some_and(|e| e.kind == assembly_project::AudioType::Dialogue))
                    .map(|it| it.id.0)
                    .collect()
            })
            .unwrap_or_default();
        if !clips.is_empty() {
            native(work.execute("soundCleanup.set", json!({"clips":clips,"values":{"repair.noise.on":true}})))?;
        }
    }
    Ok(json!({"sequence":source["binding"]["sequence"],"tracks":applied,"denoise":denoise}))
}
/// `source` bound to a sequence this run already versioned, rebound to the version.
fn versioned(s: &Session, snap: &Snapshot, mut source: Value) -> Value {
    super::version::redirect(&s.project, snap.intents.values().map(|i| &i.result), &mut source);
    source
}
/// Sequences this run's other landed steps made or worked on: its own version, edited in place. A step that only
/// names a sequence it left as it was (Import media names the bound one so the chain continues) does not make it the
/// run's own, or the next step would edit the previous run's version in place.
fn own_sequences(snap: &Snapshot, id: &str) -> BTreeSet<u64> {
    snap.intents.iter().filter(|(step, i)| *step != id && i.result["sequence_untouched"] != true).filter_map(|(_, i)| i.result["sequence"].as_u64()).collect()
}
fn publish_candidate(s: &mut Session, snap: &mut Snapshot, id: &str, mut work: Session, mut result: Value) -> Result<()> {
    if let Some(t) = result["sequence"].as_u64().map(ItemId)
        && s.project.sequence(t).is_some()
        && s.project.sequence(t) == work.project.sequence(t)
    {
        result["sequence_untouched"] = true.into();
    }
    super::version::fork(&s.project, &mut work, &mut result, &own_sequences(snap, id));
    // A run that started from a version of an edit makes that edit's next version (version.rs `tag`).
    let types = node_registry::catalog();
    let type_of = |kind: &str| types.iter().find(|t| t.id == kind);
    let kind = snap.graph.nodes.iter().find(|n| n.id == id).map(|n| n.node_type.as_str()).unwrap_or_default();
    let step = type_of(kind).map_or(kind, |t| t.name.as_str());
    let stage = super::version::stage_of(snap.graph.nodes.iter().filter_map(|n| type_of(&n.node_type)).map(|t| t.category.as_str()));
    super::version::tag(&s.project, &mut work, &result, &snap.graph.name, step, stage);
    let token = Token { run_id: snap.run_id.clone(), step_id: id.into(), attempt: state(snap, id)?.attempt };
    core(snap.run.begin_apply(&token))?;
    let supersedes: Vec<_> = snap
        .intents
        .iter()
        .filter(|(prior, intent)| intent.result["sequence"] == result["sequence"] && downstream(snap, &BTreeSet::from([(*prior).clone()])).contains(id))
        .map(|(prior, _)| prior.clone())
        .collect();
    let mut superseded_receipts = BTreeMap::new();
    for prior in &supersedes {
        if let Some(old) = snap.intents.get(prior)
            && let Some(hash) = scoped_result(&work, &old.result)?
        {
            superseded_receipts.insert(prior.clone(), hash);
        }
    }
    let intent = Intent {
        before_hash: snap.baseline_hash.clone(),
        after_hash: project_hash(&work)?,
        result_hash: scoped_result(&work, &result)?,
        result: result.clone(),
        supersedes,
        superseded_receipts,
        publication_revision: snap.revision,
    };
    let step = snap.run.plan.steps.iter().find(|st| st.id == id).ok_or_else(|| error("invalid_reference", "node_id", "Missing step"))?;
    let (port, kind) = step.outputs.iter().next().ok_or_else(|| error("invalid_port", "outputs", "Missing output"))?;
    let output = core(Artifact::new(kind.clone(), result))?;
    snap.run.states.get_mut(id).ok_or_else(|| error("invalid_reference", "node_id", "Missing state"))?.results = BTreeMap::from([(port.clone(), output)]);
    snap.intents.insert(id.into(), intent);
    save(s, snap)?;
    if project_hash(s)? != project_hash(&work)? {
        native(s.edit("Apply reviewed graph workflow", |project, state| {
            *project = (*work.project).clone();
            *state = work.state.clone();
            Ok(())
        }))?;
    }
    core(snap.run.finish_apply(&token))?;
    snap.baseline_hash = project_hash(s)?;
    snap.authorizations.clear();
    drive(s, snap)?;
    Ok(())
}
/// Runs one op, then lets the runner take every `auto` review point itself (review, then apply) through the same ops a
/// person would use. A failed automatic step stops the loop and leaves that review point waiting.
fn execute(s: &mut Session, p: &Value) -> Result<Value> {
    let mut value = execute_op(s, p)?;
    if !matches!(p["op"].as_str(), Some("start" | "approve_structure" | "review" | "apply" | "poll" | "resume" | "retry" | "revise" | "configure")) {
        return Ok(value);
    }
    for _ in 0..64 {
        let Some(next) = auto_step(s, &value["snapshot"]) else { break };
        match execute_op(s, &next) {
            Ok(v) => value = v,
            Err(e) => {
                value["auto_review_error"] = json!(e);
                break;
            }
        }
    }
    Ok(value)
}
fn auto_step(s: &Session, view: &Value) -> Option<Value> {
    if !matches!(view["status"].as_str(), Some("awaiting_review" | "preparing")) {
        return None;
    }
    if view["jobs"].as_object().is_some_and(|jobs| jobs.values().any(|job| job["native_apply"] == true)) {
        return None;
    }
    let busy = view["jobs"].as_object().is_some_and(|jobs| !jobs.is_empty());
    let w = view["waiting"].as_array()?.iter().find(|w| w["review"] == "auto" && !(busy && w["effect"] == "native"))?;
    let mut next = json!({"run_id":view["run_id"],"expected_run_revision":view["revision"],"expected_project_revision":s.revision,"node_id":w["node_id"]});
    if w["effect"] == "native" && w["review_token"].is_string() {
        next["op"] = json!("apply");
        next["review_token"] = w["review_token"].clone();
    } else {
        next["op"] = json!("review");
        next["decisions"] = json!({"approved":true});
    }
    Some(next)
}
fn execute_op(s: &mut Session, p: &Value) -> Result<Value> {
    if p.to_string().len() > MAX_BYTES {
        return Err(error("limit", "request", "Request exceeds 4 MiB"));
    }
    let op = p["op"].as_str().ok_or_else(|| error("invalid_request", "op", "Operation required"))?;
    if op.starts_with("experiment_") {
        return graph_experiments::execute(s, p, op);
    }
    if op.starts_with("step_test_") {
        return graph_step_tests::execute(s, p, op);
    }
    if op == "catalog" {
        return Ok(
            json!({"ok":true,"contract_version":CONTRACT,"project_revision":s.revision,"node_types":node_registry::catalog_view(),"cut_versions":cut_versions(s),"camera_items":super::graph_derivatives::camera_items(s),"export_presets":s.export_presets.all().iter().map(|preset|json!({"name":preset.name,"description":preset.description})).collect::<Vec<_>>(),"retired":super::retired::view(),"templates":super::graph_templates::catalog().map_err(|e|error("template_error","templates",e.to_string()))?,"limits":{"max_nodes":64,"max_edges":256,"max_outputs":256,"max_positions":64,"id_max_bytes":128,"name_max_bytes":256,"max_groups":16}}),
        );
    }
    if op == "words_context" {
        return super::words::context(s, p)
            .map(|v| json!({"ok":true,"contract_version":CONTRACT,"context":v}))
            .map_err(|(code, message)| error(code, "settings", message));
    }
    if op == "graphic_create_context" {
        return super::graphic_steps::context(s, p)
            .map(|v| json!({"ok":true,"contract_version":CONTRACT,"context":v}))
            .map_err(|(code, message)| error(code, "settings", message));
    }
    if op == "judgment_context" {
        return super::judgment::context(s, p)
            .map(|v| json!({"ok":true,"contract_version":CONTRACT,"context":v}))
            .map_err(|(code, message)| error(code, "settings", message));
    }
    if op == "validate" {
        let result = graph_definition::parse(&p["graph"]).and_then(|g| g.compile(s.path.as_deref().unwrap_or("unsaved-project"), &node_registry::catalog()));
        return Ok(match result {
            Ok(_) => json!({"ok":true,"contract_version":CONTRACT,"valid":true,"errors":[]}),
            Err(e) => json!({"ok":true,"contract_version":CONTRACT,"valid":false,"errors":[e]}),
        });
    }
    if op == "plan_prompt" || op == "plan_submit" {
        return super::plan_request::execute(s, p, op);
    }
    if op == "plan_direct" || op == "recipe" || op == "bind_recipe" {
        return Ok(super::graph_direct::execute(s, p, op));
    }
    if op == "inspect_recipe_source" || op == "import_recipe" {
        return recipe_transfer::execute(s, p, op);
    }
    if op == "deliverables" || op == "export_selected" {
        let snapshot = if op == "deliverables" && s.path.is_some() { load_run(s)? } else { None };
        return super::assistant_deliverables::execute(s, p, snapshot.as_ref(), op);
    }
    if op == "save_recipe" {
        super::graph_direct::validate_scope(p)?;
        let registry = node_registry::catalog();
        let (graph, removed) = super::graph_direct::recipe(&p["graph"], p["id"].as_str().unwrap_or(""), p["name"].as_str().unwrap_or(""), &registry)?;
        let required_bindings = super::graph_direct::required_bindings(&graph, &registry)?;
        let mut save_request = p.clone();
        save_request["op"] = json!("save");
        save_request["graph"] = encode(&graph)?;
        let mut result = execute_op(s, &save_request)?;
        result["scope"] = json!("project");
        result["removed"] = json!(removed);
        result["required_bindings"] = json!(required_bindings);
        result["valid"] = json!(required_bindings.is_empty() && graph.compile(project_path(s)?, &registry).is_ok());
        return Ok(result);
    }
    if ["list", "load", "save", "archive_graph"].contains(&op) {
        let file = path(s, ".fcgraphs.json")?;
        let _guard = if matches!(op, "save" | "archive_graph") { Some(lock(&file)?) } else { None };
        let mut library = read::<Library>(s, &file)?.unwrap_or(Library { version: 1, revision: 0, graphs: BTreeMap::new() });
        if library.version != 1 || library.graphs.len() > 64 {
            return Err(error("invalid_journal", "library", "Unsupported graph library"));
        }
        for (id, g) in &mut library.graphs {
            super::retired::migrate(g);
            g.validate_structure()?;
            if id != &g.id {
                return Err(error("invalid_journal", "library", "Graph identity mismatch"));
            }
        }
        if op == "load" {
            let id = p["graph_id"].as_str().ok_or_else(|| error("invalid_request", "graph_id", "Graph ID required"))?;
            let graph = library.graphs.get(id).ok_or_else(|| error("missing_graph", "graph_id", id))?;
            return Ok(
                json!({"ok":true,"contract_version":CONTRACT,"project_path":project_path(s)?,"library_revision":library.revision,"graph":graph,"retired_steps":super::retired::notices(graph)}),
            );
        }
        let mut saved_graph = None;
        let mut archive_path = None;
        if matches!(op, "save" | "archive_graph") {
            if p["expected_project_path"].as_str() != Some(project_path(s)?) {
                return Err(error("project_conflict", "expected_project_path", "Refresh the intended native project binding"));
            }
            if p["expected_library_revision"].as_u64() != Some(library.revision) {
                return Err(error("revision_conflict", "expected_library_revision", "Refresh library revision"));
            }
            if op == "archive_graph" {
                let id = p["graph_id"].as_str().ok_or_else(|| error("invalid_request", "graph_id", "Graph required"))?;
                let graph = library.graphs.get(id).ok_or_else(|| error("missing_graph", "graph_id", id))?;
                let archive =
                    format!("{}/graphs/{}.revision-{}.json", path(s, ".fcgraph-archive")?, run_filename(id).trim_end_matches(".json"), library.revision);
                let bytes = serde_json::to_vec(graph).map_err(|e| error("serialization", "archive", e.to_string()))?;
                archive_bytes(s, &archive, &bytes)?;
                library.graphs.remove(id);
                archive_path = Some(archive);
            } else {
                let graph = graph_definition::parse(&p["graph"])?;
                if library.graphs.len() >= 64 && !library.graphs.contains_key(&graph.id) {
                    return Err(error("limit", "library", "At most 64 saved graphs"));
                }
                saved_graph = Some(graph.clone());
                library.graphs.insert(graph.id.clone(), graph);
            }
            library.revision = library.revision.checked_add(1).ok_or_else(|| error("limit", "library_revision", "Revision exhausted"))?;
            write(s, &file, &library)?;
        }
        let summaries: Vec<_> = library.graphs.values().map(|g| json!({"id":g.id,"name":g.name})).collect();
        return Ok(
            json!({"ok":true,"contract_version":CONTRACT,"project_path":project_path(s)?,"library_revision":library.revision,"graphs":summaries,"graph":saved_graph,"archive_path":archive_path}),
        );
    }
    if op == "archive_run" {
        return archive_run(s, p);
    }
    if op == "inspect_lecture_bundle" {
        let bound = binding(s)?;
        if p["expected_binding"] != bound {
            return Err(error("stale_binding", "expected_binding", "Refresh the exact native project, sequence and revision binding"));
        }
        let context = super::graph_lecture::handoff_context(s);
        if context.is_null() {
            return Err(error(
                "unsupported_lecture_context",
                "sequence",
                "Requires a saved imported 1920x1080 rational 30fps episode with an enabled unit-speed native source clock",
            ));
        }
        let file = p["path"]
            .as_str()
            .filter(|path| Path::new(path).is_absolute())
            .ok_or_else(|| error("invalid_request", "path", "Choose an absolute scene-bundle file path"))?;
        // Inspect only the selected JSON bytes here. Asset hashing and native scene
        // validation remain on the existing supplied-artifact worker path.
        use std::io::Read;
        let handle = std::fs::File::open(file).map_err(|e| error("invalid_artifact", "path", e.to_string()))?;
        if !handle.metadata().map_err(|e| error("invalid_artifact", "path", e.to_string()))?.is_file() {
            return Err(error("invalid_artifact", "path", "Choose a regular scene-bundle JSON file"));
        }
        let mut bytes = Vec::new();
        handle.take(4 * 1024 * 1024 + 1).read_to_end(&mut bytes).map_err(|e| error("invalid_artifact", "path", e.to_string()))?;
        if bytes.len() > 4 * 1024 * 1024 {
            return Err(error("limit", "path", "Scene bundle exceeds 4 MiB"));
        }
        let payload: Value = serde_json::from_slice(&bytes).map_err(|e| error("invalid_artifact", "path", e.to_string()))?;
        if payload["version"] != 1
            || payload["clock"] != "source"
            || !payload["scenes"].as_array().is_some_and(|scenes| !scenes.is_empty() && scenes.len() <= 64)
            || !payload.as_object().is_some_and(|value| value.keys().all(|key| ["version", "clock", "scenes"].contains(&key.as_str())))
        {
            return Err(error("invalid_artifact", "path", "Expected a version 1 source-clock scene-bundle envelope"));
        }
        let sha = format!("{:x}", Sha256::digest(&bytes));
        return Ok(json!({"ok":true,"binding":bound,"lecture_context":context,"bundle":payload,"path":file,"sha256":sha,"nativeValidation":false}));
    }
    if op == "inspect" || op == "list_runs" {
        let journal = if s.path.is_some() { load_journal(s)? } else { None };
        let requested = p["run_id"].as_str().or_else(|| journal.as_ref().map(|j| j.active_run_id.as_str()).filter(|id| !id.is_empty()));
        let snap = match requested {
            Some(id) => Some(load_snapshot(s, journal.as_ref().ok_or_else(|| error("missing_run", "run_id", "Unknown retained run"))?, id)?),
            None => None,
        };
        if snap.as_ref().is_some_and(|snap| snap.experiment.is_some() || snap.step_test.is_some()) {
            return Err(error("experiment_run", "run_id", "Use experiment_inspect_run or step_test_inspect_run for this attempt"));
        }
        let bound = binding(s);
        let tracks: Vec<_> = s
            .active_sequence()
            .map(|q| q.all_tracks().map(|t| json!({"id":t.id.0,"name":t.name,"kind":t.kind,"volume_db":t.volume_db})).collect())
            .unwrap_or_default();
        return Ok(
            json!({"ok":true,"contract_version":CONTRACT,"project_revision":s.revision,"binding":bound.as_ref().ok(),"binding_error":bound.as_ref().err(),"lecture_context":super::graph_lecture::handoff_context(s),"source_media":source_media(s),"tracks":tracks,"cut_versions":cut_versions(s),"camera_items":super::graph_derivatives::camera_items(s),"snapshot":snap.as_ref().map(|snap|view(s,snap)).transpose()?,"active_run_id":journal.as_ref().map(|j|&j.active_run_id),"journal_revision":journal.as_ref().map(|j|j.revision).unwrap_or(0),"runs":journal.as_ref().map(|j|run_summaries(s,j)).transpose()?.unwrap_or_default()}),
        );
    }
    if !["start", "approve_structure", "review", "save_decisions", "revise", "apply", "resume", "retry", "poll", "cancel", "reconcile", "configure"]
        .contains(&op)
    {
        return Err(error("unsupported_operation", "op", op));
    }
    let file = path(s, ".fcgraph-workflow.json")?;
    let _guard = lock(&file)?;
    let saved = load_run(s)?;
    if op == "start" {
        if let Some(previous) = &saved {
            if p["expected_previous_run_revision"].as_u64() != Some(previous.revision) {
                return Err(error("revision_conflict", "expected_previous_run_revision", "Refresh the active run before starting another"));
            }
            if previous.run.states.values().any(|st| matches!(st.status, Status::Applying | Status::Uncertain)) {
                return Err(error("uncertain_apply", "run", "Reconcile the previous native intent before archiving"));
            }
            if !previous.run.cancelled
                && (!previous.run.states.values().all(|st| st.status == Status::Succeeded) || previous.structure_review.as_ref().is_some_and(|r| !r.approved))
            {
                return Err(error("run_incomplete", "run", "Finish or explicitly cancel the current run before starting another"));
            }
        } else if !p["expected_previous_run_revision"].is_null() {
            return Err(error("revision_conflict", "expected_previous_run_revision", "There is no prior run"));
        }
        current_revision(s, p)?;
        if p["binding"] != binding(s)? {
            return Err(error("stale_binding", "binding", "Refresh the explicit native project and sequence binding"));
        }
        let mut graph = graph_definition::parse(&p["graph"])?;
        if !p["review_mode"].is_null() {
            graph.review_mode = Some(decode(p, "review_mode")?);
        }
        let plan = graph.compile(project_path(s)?, &node_registry::catalog())?;
        let run_id: String = decode(p, "run_id")?;
        if let Some(mut journal) = load_journal(s)? {
            if journal.runs.contains_key(&run_id) {
                return Err(error("run_exists", "run_id", "Run IDs are immutable and unique"));
            }
            if journal.runs.len() >= 32 && graph.id.starts_with(super::graph_direct::PREFIX) {
                archive_oldest_direct(s, &mut journal)?;
            }
            if journal.runs.len() >= 32 {
                return Err(error("limit", "runs", "At most 32 retained runs"));
            }
        }
        let checkpoint = p.get("structure_review").filter(|v| !v.is_null()).cloned().or_else(|| structure_review::recommendation(&graph));
        let structure_review = checkpoint.as_ref().map(|value| StructureReview::new(&graph, value)).transpose()?;
        let run = core(Run::new(run_id.clone(), plan))?;
        let mut snap = Snapshot {
            version: 1,
            run_id,
            revision: 0,
            project_path: project_path(s)?.into(),
            graph,
            run,
            baseline_hash: project_hash(s)?,
            authorizations: BTreeMap::new(),
            intents: BTreeMap::new(),
            graph_revision: 0,
            jobs: BTreeMap::new(),
            review_drafts: BTreeMap::new(),
            experiment: None,
            step_test: None,
            structure_review,
        };
        drive(s, &mut snap)?;
        save(s, &mut snap)?;
        return response(s, &snap);
    }
    let mut snap = saved.ok_or_else(|| error("missing_run", "run_id", "Start a graph first"))?;
    if snap.experiment.is_some() {
        return Err(error("experiment_run", "run_id", "Production commands cannot operate on an experiment"));
    }
    if p["run_id"].as_str() != Some(&snap.run_id) || p["expected_run_revision"].as_u64() != Some(snap.revision) {
        return Err(error("revision_conflict", "expected_run_revision", "Refresh run revision"));
    }
    let uncertain = snap.run.states.values().any(|st| matches!(st.status, Status::Applying | Status::Uncertain));
    if uncertain && !matches!(op, "reconcile" | "cancel" | "resume") {
        return Err(error("uncertain_apply", "run", "Reconcile exact native evidence first"));
    }
    match op {
        "approve_structure" => {
            current_revision(s, p)?;
            fresh(s, &snap)?;
            if snap.run.cancelled {
                return Err(error("cancelled", "run", "Resume before approving structure"));
            }
            let review = snap.structure_review.as_ref().ok_or_else(|| error("not_waiting", "structure_review", "This run has no structural checkpoint"))?;
            if p["approved"] != true || review.approved || !review.ready(&snap) {
                return Err(error("review_required", "structure_review", "Approve the completed structural draft explicitly"));
            }
            if let Some(review) = &mut snap.structure_review {
                review.approved = true;
            }
            drive(s, &mut snap)?;
        }
        "save_decisions" => {
            current_revision(s, p)?;
            fresh(s, &snap)?;
            let id: String = decode(p, "node_id")?;
            if effect(&snap, &id)? != Effect::Review || state(&snap, &id)?.status != Status::AwaitingReview {
                return Err(error("not_waiting", "node_id", "Save decisions for a waiting human checkpoint"));
            }
            let decisions = p["decisions"].as_object().ok_or_else(|| error("invalid_request", "decisions", "Decision draft must be an object"))?;
            if node(&snap, &id)?.node_type == "review.cuts" {
                let source = input(&snap, &id, "suggestions")?;
                if decisions.iter().any(|(key, value)| {
                    !source["candidates"].as_array().is_some_and(|items| items.iter().any(|c| c["id"] == key.as_str()))
                        || !value.as_str().is_some_and(|value| matches!(value, "approved" | "skipped" | "later"))
                }) {
                    return Err(error("invalid_decision", "decisions", "Draft must reference current candidates and Remove, Keep or Later"));
                }
            } else if decisions.len() != 1 || !decisions.get("values").is_some_and(Value::is_object) {
                return Err(error("invalid_decision", "decisions", "Human drafts require exactly values:object; approval is separate"));
            }
            snap.review_drafts.insert(id, json!(decisions));
        }
        "revise" => {
            current_revision(s, p)?;
            fresh(s, &snap)?;
            let id: String = decode(p, "node_id")?;
            if effect(&snap, &id)? != Effect::Review {
                return Err(error("not_reviewable", "node_id", "Revise a human checkpoint"));
            }
            rerun(&mut snap, &BTreeSet::from([id]))?;
            drive(s, &mut snap)?;
        }
        "poll" => {
            current_revision(s, p)?;
            poll_jobs(s, &mut snap)?;
            // Durable accepted artifacts precede scheduling the next attempt.
            save(s, &mut snap)?;
            if project_hash(s)? == snap.baseline_hash {
                drive(s, &mut snap)?;
            }
        }
        "retry" => {
            current_revision(s, p)?;
            fresh(s, &snap)?;
            if snap.run.cancelled {
                return Err(error("cancelled", "run", "Resume before retry"));
            }
            let id: String = decode(p, "node_id")?;
            if !matches!(state(&snap, &id)?.status, Status::Failed | Status::Cancelled) {
                return Err(error("not_failed", "node_id", "Retry a failed or cancelled preparation node"));
            }
            rerun(&mut snap, &BTreeSet::from([id]))?;
            drive(s, &mut snap)?;
        }
        "review" => {
            current_revision(s, p)?;
            fresh(s, &snap)?;
            if snap.run.cancelled {
                return Err(error("cancelled", "run", "Resume before review"));
            }
            let id: String = decode(p, "node_id")?;
            let ef = effect(&snap, &id)?;
            if state(&snap, &id)?.status != Status::AwaitingReview {
                return Err(error("not_waiting", "node_id", "Node is not awaiting review"));
            }
            if matches!(ef, Effect::Native | Effect::Export) {
                if p["decisions"]["approved"] != true {
                    return Err(error("review_required", "decisions.approved", "Confirm the current native preview"));
                }
                let reviewed = input(&snap, &id, "reviewed")?;
                check_sequence(s, &versioned(s, &snap, reviewed["source"].clone())["binding"])?;
                // Recompute from current native state; no saved work project is reused.
                let _current_preview = preview(s, &snap, &id)?;
                authorize(s, &mut snap, &id)?;
            } else if ef == Effect::Review {
                snap.review_drafts.insert(id.clone(), p["decisions"].clone());
                let n = node(&snap, &id)?;
                if n.node_type == "lecture.selections" || n.node_type == "review.derivatives" {
                    if p["decisions"]["approved"] != true {
                        return Err(error("review_required", "decisions", "Confirm this exact content explicitly"));
                    }
                    let task = if n.node_type == "lecture.selections" {
                        let root = std::path::PathBuf::from(format!("{}.fcgraph-jobs", project_path(s)?));
                        Task::HumanSelections {
                            binding: input(&snap, &id, "project")?,
                            decision: p["decisions"].clone(),
                            output_dir: root.join(digest(&(snap.run_id.clone(), &id, state(&snap, &id)?.attempt + 1))?),
                        }
                    } else {
                        Task::ReviewDerivatives { collection: input(&snap, &id, "collection")?, decision: p["decisions"].clone() }
                    };
                    core(snap.run.rerun(&id))?;
                    core(snap.run.start(&id))?;
                    start_job(s, &mut snap, &id, task, false)?;
                    save(s, &mut snap)?;
                    return response(s, &snap);
                }
                if n.node_type == "review.artifact" {
                    let artifact = input(&snap, &id, "artifact")?;
                    let decisions = p["decisions"].clone();
                    if decisions["approved"] != true || decisions["artifact_sha256"] != artifact["sha256"] {
                        return Err(error("review_required", "decisions", "Approve the exact displayed artifact digest"));
                    }
                    core(snap.run.rerun(&id))?;
                    core(snap.run.start(&id))?;
                    start_job(s, &mut snap, &id, Task::ReviewArtifact { artifact, decision: decisions }, false)?;
                    save(s, &mut snap)?;
                    return response(s, &snap);
                }
                let source = if n.node_type == "review.cuts" { input(&snap, &id, "suggestions")? } else { input(&snap, &id, "proposal")? };
                check_sequence(s, &versioned(s, &snap, source.clone())["binding"])?;
                let decisions = p["decisions"].clone();
                if n.node_type == "review.cuts" {
                    let map: BTreeMap<String, String> = decode(p, "decisions")?;
                    let candidates = source["candidates"].as_array().ok_or_else(|| error("invalid_input", "candidates", "Missing candidates"))?;
                    if map.len() != candidates.len()
                        || candidates
                            .iter()
                            .any(|c| !c["id"].as_str().and_then(|id| map.get(id)).is_some_and(|v| ["approved", "skipped", "later"].contains(&v.as_str())))
                    {
                        return Err(error("incomplete_review", "decisions", "Decide every candidate approved, skipped or later"));
                    }
                    super::graph_cuts::verify_recordings(s, &source["binding"]).map_err(|e| error("stale_recording", "source", e))?;
                } else if decisions != json!({"approved":true}) {
                    return Err(error("review_required", "decisions", "Confirm approved:true"));
                }
                let cumulative = if n.node_type == "review.cuts" && source.get("history").is_some() {
                    super::graph_cuts::cumulative_decisions(
                        s,
                        &source,
                        &json!({"decisions":decisions,"confirmed_cumulative_cut_ids":p["confirmed_cumulative_cut_ids"]}),
                    )
                    .map_err(|e| error("incomplete_review", "confirmed_cumulative_cut_ids", e))?
                } else {
                    Value::Null
                };
                let effective = if cumulative.is_null() { decisions } else { cumulative["decisions"].clone() };
                let payload = json!({"source":source,"decisions":effective,"cumulative":cumulative,"authorization":{"project_hash":snap.baseline_hash,"project_revision":s.revision}});
                let token = Token { run_id: snap.run_id.clone(), step_id: id.clone(), attempt: state(&snap, &id)?.attempt };
                core(snap.run.begin_apply(&token))?;
                let step = snap.run.plan.steps.iter().find(|st| st.id == id).ok_or_else(|| error("invalid_reference", "node_id", "Missing step"))?;
                let (port, kind) = step.outputs.iter().next().ok_or_else(|| error("invalid_port", "outputs", "Missing output"))?;
                let artifact = core(Artifact::new(kind.clone(), payload))?;
                snap.run.states.get_mut(&id).ok_or_else(|| error("invalid_reference", "node_id", "Missing state"))?.results =
                    BTreeMap::from([(port.clone(), artifact)]);
                core(snap.run.finish_apply(&token))?;
                drive(s, &mut snap)?;
            } else {
                return Err(error("not_reviewable", "node_id", "Node has no review boundary"));
            }
        }
        "apply" => {
            if snap.run.cancelled {
                return Err(error("cancelled", "run", "Resume before Apply"));
            }
            current_revision(s, p)?;
            fresh(s, &snap)?;
            let id: String = decode(p, "node_id")?;
            if !matches!(effect(&snap, &id)?, Effect::Native | Effect::Export) {
                return Err(error("not_native", "node_id", "Only native edits or exports can Apply"));
            }
            if state(&snap, &id)?.status == Status::Succeeded {
                return Err(error("already_applied", "node_id", "Completed native nodes cannot replay"));
            }
            publish(s, &mut snap, &id, p)?;
        }
        "cancel" => {
            let ids = snap.jobs.keys().cloned().collect();
            abandon(&mut snap, &ids)?;
            snap.run.cancel();
            snap.authorizations.clear();
        }
        "resume" => {
            let ids = snap.jobs.keys().cloned().collect();
            abandon(&mut snap, &ids)?;
            snap.authorizations.clear();
            snap.run.resume();
            if !uncertain {
                current_revision(s, p)?;
                let changed = project_hash(s)? != snap.baseline_hash;
                if changed && snap.intents.keys().any(|id| snap.run.states.get(id).is_some_and(|st| st.status == Status::Succeeded)) {
                    return Err(error("native_result_changed", "project", "Preserve completed native work; use a new project run"));
                }
                snap.run.resume();
                if changed {
                    let roots: Vec<_> = snap.run.plan.steps.iter().filter(|st| st.dependencies.is_empty()).map(|st| st.id.clone()).collect();
                    for root in roots {
                        core(snap.run.rerun(&root))?;
                    }
                    snap.baseline_hash = project_hash(s)?;
                } else {
                    let failures: BTreeSet<_> = snap.run.states.iter().filter(|(_, st)| st.status == Status::Failed).map(|(id, _)| id.clone()).collect();
                    if !failures.is_empty() {
                        rerun(&mut snap, &failures)?;
                    }
                    let reviews: Vec<_> = snap
                        .graph
                        .nodes
                        .iter()
                        .filter(|n| effect(&snap, &n.id).ok() == Some(Effect::Review) && state(&snap, &n.id).is_ok_and(|st| st.status == Status::Succeeded))
                        .map(|n| n.id.clone())
                        .collect();
                    for id in reviews {
                        let has_completed = snap.graph.edges.iter().filter(|e| e.from.node == id).any(|e| snap.intents.contains_key(&e.to.node));
                        if !has_completed {
                            core(snap.run.rerun(&id))?;
                        }
                    }
                }
                drive(s, &mut snap)?;
            }
        }
        "reconcile" => {
            current_revision(s, p)?;
            let id: String = decode(p, "node_id")?;
            let intent = snap.intents.get(&id).cloned().ok_or_else(|| error("no_intent", "node_id", "No native intent"))?;
            let current = project_hash(s)?;
            if state(&snap, &id)?.status == Status::Succeeded {
                if result_state(s, &intent)? != "unchanged" {
                    return Err(error("native_result_changed", "project", "Completed result changed; never replay"));
                }
            } else if state(&snap, &id)?.status == Status::Uncertain {
                if current == intent.after_hash {
                    core(snap.run.reconcile_apply(&id, true))?;
                    snap.baseline_hash = current;
                    drive(s, &mut snap)?;
                } else if current == intent.before_hash {
                    core(snap.run.reconcile_apply(&id, false))?;
                    snap.intents.remove(&id);
                } else {
                    return Err(error("uncertain_apply", "project", "Neither exact pre-state nor result matches"));
                }
            } else {
                return Err(error("no_intent", "node_id", "Node is not uncertain"));
            }
            snap.authorizations.clear();
        }
        "configure" => {
            current_revision(s, p)?;
            if snap.run.cancelled {
                return Err(error("cancelled", "run", "Resume before configure"));
            }
            let graph = graph_definition::parse(&p["graph"])?;
            let plan = graph.compile(&snap.project_path, &node_registry::catalog())?;
            if graph.id != snap.graph.id
                || graph.nodes.len() != snap.graph.nodes.len()
                || graph.nodes.iter().any(|n| !snap.graph.nodes.iter().any(|old| old.id == n.id))
            {
                return Err(error("graph_changed", "nodes", "Keep stable node identities in an active run"));
            }
            let mut changed = BTreeSet::new();
            for n in &graph.nodes {
                let old = node(&snap, &n.id)?;
                let before: Vec<_> = snap.graph.edges.iter().filter(|e| e.to.node == n.id).collect();
                let after: Vec<_> = graph.edges.iter().filter(|e| e.to.node == n.id).collect();
                let same = old.id == n.id && old.node_type == n.node_type && old.type_version == n.type_version && old.skills == n.skills;
                if !same || !same_setting(&old.settings, &n.settings) || before != after || (!n.skills.is_empty() && snap.graph.skills != graph.skills) {
                    changed.insert(n.id.clone());
                }
            }
            loop {
                let before = changed.len();
                for edge in snap.graph.edges.iter().chain(&graph.edges) {
                    if changed.contains(&edge.from.node) {
                        changed.insert(edge.to.node.clone());
                    }
                }
                if changed.len() == before {
                    break;
                }
            }
            let mut after_nodes = snap.structure_review.as_ref().map(|r| r.after_nodes.clone()).unwrap_or_default();
            if let Some(recommended) = structure_review::recommendation(&graph) {
                after_nodes.extend(recommended["after_nodes"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned));
            }
            let checkpoint_value = (!after_nodes.is_empty()).then(|| json!({"after_nodes":after_nodes}));
            let mut checkpoint = checkpoint_value.as_ref().map(|value| StructureReview::new(&graph, value)).transpose()?;
            if let (Some(next), Some(previous)) = (&mut checkpoint, &snap.structure_review) {
                next.approved = previous.approved && next.nodes == previous.nodes && !changed.iter().any(|id| next.nodes.contains(id));
            }
            // Settings changes take effect only at a settled worker boundary. Never
            // discard a native candidate or start replacement work behind a live job.
            if !snap.jobs.is_empty() {
                return Err(error("work_in_progress", "run", "Wait for the current step to finish, or cancel and resume before changing settings"));
            }
            // Feedback reruns replace this run's own landed result; the user's hand edits are never undone (product decision, answer 4).
            if changed.iter().any(|id| landed(&snap, id)) {
                if project_hash(s)? != snap.baseline_hash {
                    let mine = changes_since_run(s, &snap)?;
                    return Err(error(
                        "hand_edits_present",
                        "project",
                        format!("You changed the timeline after this run ({}); your edits are kept. Make the feedback a one-off fix instead", mine.join(", ")),
                    ));
                }
                let undone = step_back(s, &mut snap, &changed)?;
                changed.extend(downstream(&snap, &undone));
            }
            fresh(s, &snap)?;
            let pending: BTreeSet<_> = snap.jobs.keys().cloned().collect();
            if !pending.is_empty() {
                rerun(&mut snap, &pending)?;
            }
            for id in &changed {
                core(snap.run.rerun(id))?;
            }
            snap.graph_revision = snap.graph_revision.checked_add(1).ok_or_else(|| error("limit", "graph_revision", "Graph revision exhausted"))?;
            snap.review_drafts.retain(|id, _| !changed.contains(id));
            snap.run.plan = plan;
            snap.graph = graph;
            snap.structure_review = checkpoint;
            snap.authorizations.clear();
            drive(s, &mut snap)?;
        }
        _ => return Err(error("unsupported_operation", "op", op)),
    }
    save(s, &mut snap)?;
    response(s, &snap)
}
// Project inventory only: a file's presence does not bind it to a workflow step.
fn source_media(s: &Session) -> Vec<Value> {
    s.project
        .items
        .iter()
        .filter_map(|(id, item)| {
            let media = item.as_media()?;
            let assembly_project::MediaRef::File { path } = &media.media else { return None };
            if !matches!(media.info.kind, assembly_media::MediaKind::Movie | assembly_media::MediaKind::AudioOnly) {
                return None;
            }
            let episodes: Vec<_> = s.project.podcast_episodes.iter().filter(|(_, episode)| episode.media_path == *path).map(|(id, _)| id.0).collect();
            Some(json!({"id":id.0,"name":item.name,"path":path,"kind":media.info.kind,"offline":media.offline,"episode_sequences":episodes}))
        })
        .collect()
}
pub fn request(s: &mut Session, p: &Value) -> crate::Result<Value> {
    Ok(match execute(s, p) {
        Ok(mut value) => {
            value["project_revision"] = json!(s.revision);
            value
        }
        Err(error) => json!({"ok":false,"contract_version":CONTRACT,"project_revision":s.revision,"error":error}),
    })
}
pub fn commands() -> Vec<CommandSpec> {
    vec![CommandSpec {
        id: "workflow.graph",
        label: "Modular workflow",
        menu: &[],
        shortcut: None,
        params: "{op:catalog|list|load|save|archive_graph|archive_run|validate|plan_direct|recipe|bind_recipe|save_recipe|inspect_recipe_source|import_recipe|deliverables|export_selected|plan_prompt|plan_submit|start|approve_structure|inspect|inspect_lecture_bundle|list_runs|poll|review|save_decisions|revise|apply|resume|retry|cancel|reconcile|configure|experiment_inspect|experiment_start|experiment_poll|experiment_cancel|experiment_inspect_run|experiment_list|step_test_inspect|step_test_start|step_test_poll|step_test_cancel|step_test_list|step_test_inspect_run,graph?:object,graph_id?:string,run_id?:string,node_id?:string,scene_id?:string,base_run_id?:string,expected_input_identity?:string,approved_artifact_sha256?:string,expected_run_revision?:u64,expected_previous_run_revision?:u64,expected_project_revision?:u64,expected_library_revision?:u64,expected_journal_revision?:u64,expected_project_path?:string,binding?:object,decisions?:object,review_token?:string,structure_review?:{after_nodes:string[]},approved?:bool,source_sha256?:string,source_graph_id?:string,path?:string,scope?:project,id?:string,name?:string,bindings?:object,request_id?:string,confirmed?:bool,cancelled?:bool,expected_session_id?:string,expected_project_epoch?:u64,selections?:object[],review_mode?:careful|normal|overnight,request?:string,reply?:string,attempt?:u64,format?:string,show?:string}",
        enabled: always,
        run: request,
        journal: false,
    }]
}

#[cfg(test)]
mod structure_dispatch_tests {
    use super::*;

    #[test]
    fn automatic_publication_waits_for_other_preparations_and_native_candidates() {
        let session = Session::new(std::sync::Arc::new(crate::FsServices));
        let mut snapshot = json!({"status":"preparing","run_id":"run","revision":1,
            "waiting":[{"node_id":"apply","review":"auto","effect":"native","review_token":"token"}],
            "jobs":{"other":{"native_apply":false}}});
        assert!(auto_step(&session, &snapshot).is_none(), "publishing would stale the other worker's project hash");
        snapshot["jobs"] = json!({});
        assert_eq!(auto_step(&session, &snapshot).unwrap()["op"], "apply");
        snapshot["waiting"] = json!([{"node_id":"review","review":"auto","effect":"review"}]);
        snapshot["jobs"] = json!({"candidate":{"native_apply":true}});
        assert!(auto_step(&session, &snapshot).is_none(), "even a review may schedule preparation, so let the candidate land first");
    }
}
