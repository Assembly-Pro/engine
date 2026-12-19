//! Isolated single-step tests for deterministic Prepare steps. Saved upstream results from the
//! latest production run are reused, never recomputed; this module never publishes native edits.
use super::*;
use crate::workflow::execution::{Plan, Step};

pub const OUTCOME: &str = "step-test/1";
/// ponytail: explicit allow-list; widen per real need. Native/Review/Export steps stay out.
pub const ALLOWED: [&str; 6] = ["lecture.thumbnails.prepare", "lecture.clips.prepare", "cleanup.suggest", "export.plan", "moments.pick", "assemble.sequence"];

/// A retained step-test attempt. `upstream_identity` fingerprints the reused upstream results and
/// binding only (drift marks attempts outdated); `input_identity` additionally covers the target's
/// own settings and skills (the start guard).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StepTest {
    pub authoring_graph: Graph,
    pub node_id: String,
    #[serde(default)]
    pub source_run_id: Option<String>,
    pub input_identity: String,
    pub upstream_identity: String,
    pub input_manifest: Value,
    #[serde(default)]
    pub outcome: Option<Value>,
}

fn instructions(test: &StepTest, settings: &Value) -> Value {
    json!({"input_identity":test.input_identity,"settings":settings})
}

pub(super) fn valid_plan(snap: &Snapshot, test: &StepTest) -> Result<bool> {
    let target = snap.graph.nodes.iter().find(|node| node.id == test.node_id);
    let state = snap.run.states.get(&test.node_id);
    let outcome_valid = match (state, &test.outcome) {
        (Some(state), Some(outcome)) if state.status == Status::Succeeded => {
            state.results.len() == 1 && state.results.get("result").is_some_and(|artifact| artifact.kind == OUTCOME && artifact.payload == *outcome)
        }
        (Some(state), None) => state.status != Status::Succeeded && state.results.is_empty(),
        _ => false,
    };
    let steps = &snap.run.plan.steps;
    Ok(graph_definition::parse(&encode(&snap.graph)?)? == snap.graph
        && snap.graph == test.authoring_graph
        && target.is_some_and(|node| {
            ALLOWED.contains(&node.node_type.as_str())
                && node.type_version == "1"
                && node_registry::catalog().iter().find(|ty| ty.id == node.node_type).is_some_and(|ty| ty.validate_settings(&node.settings).is_ok())
        })
        && digest(&test.input_manifest)? == test.input_identity
        && digest(&test.input_manifest["upstream"])? == test.upstream_identity
        && outcome_valid
        && snap.authorizations.is_empty()
        && snap.intents.is_empty()
        && steps.len() == 1
        && steps.first().is_some_and(|step| {
            step.id == test.node_id
                && step.capability == OUTCOME
                && step.capability_version == "1"
                && !step.native_apply
                && step.dependencies.is_empty()
                && step.inputs.is_empty()
                && target.map(|node| instructions(test, &node.settings)).as_ref() == Some(&step.instructions)
                && step.outputs == BTreeMap::from([("result".into(), OUTCOME.into())])
        }))
}

struct Inspection {
    graph: Graph,
    node_id: String,
    binding: Value,
    source_run_id: Option<String>,
    inputs: Vec<Value>,
    payloads: BTreeMap<String, Value>,
    manifest: Value,
    upstream_identity: String,
    input_identity: String,
}
impl Inspection {
    fn can_start(&self) -> bool {
        self.inputs.iter().all(|row| row["status"] == "ready")
    }
    fn message(&self) -> String {
        self.inputs
            .iter()
            .filter(|row| row["status"] != "ready")
            .map(|row| {
                format!(
                    "Needs {}; {}.",
                    row["from_name"].as_str().or(row["port"].as_str()).unwrap_or("an input"),
                    row["reason"].as_str().unwrap_or("unavailable")
                )
            })
            .collect::<Vec<_>>()
            .join(" ")
    }
}

fn type_name(id: &str) -> String {
    node_registry::catalog().into_iter().find(|ty| ty.id == id).map(|ty| ty.name).unwrap_or_else(|| id.to_owned())
}

/// The producer plus everything upstream of it in `graph` (seen-set bounded by node count).
fn ancestors(graph: &Graph, from: &str) -> BTreeSet<String> {
    let mut seen = BTreeSet::from([from.to_owned()]);
    let mut frontier = vec![from.to_owned()];
    while let Some(id) = frontier.pop() {
        for edge in graph.edges.iter().filter(|edge| edge.to.node == id) {
            if seen.insert(edge.from.node.clone()) {
                frontier.push(edge.from.node.clone());
            }
        }
    }
    seen
}

/// True when any ancestor's definition, incoming connections or pinned skills differ from the saved run.
fn upstream_changed(current: &Graph, saved: &Graph, ids: &BTreeSet<String>) -> bool {
    let incoming = |graph: &Graph, id: &str| -> BTreeSet<(String, String, String)> {
        graph.edges.iter().filter(|edge| edge.to.node == id).map(|edge| (edge.from.node.clone(), edge.from.port.clone(), edge.to.port.clone())).collect()
    };
    ids.iter().any(|id| {
        let now = current.nodes.iter().find(|node| &node.id == id);
        now != saved.nodes.iter().find(|node| &node.id == id)
            || incoming(current, id) != incoming(saved, id)
            || now.is_some_and(|node| node.skills.iter().any(|skill| current.skills.get(skill) != saved.skills.get(skill)))
    })
}

/// Bindings a saved payload carries: project-ref payloads are bindings; others may embed one.
fn embedded_binding(payload: &Value) -> Option<&Value> {
    if payload.get("project_revision").is_some() { Some(payload) } else { payload.get("binding").filter(|value| value.is_object()) }
}

/// The latest production run of this graph: the active run when it belongs to the graph.
/// ponytail: active run only; scan retained runs by recency if older runs are needed.
fn source_run(s: &Session, graph_id: &str) -> Result<Option<Snapshot>> {
    let Some(journal) = load_journal(s)? else { return Ok(None) };
    if journal.active_run_id.is_empty() {
        return Ok(None);
    }
    let snap = load_snapshot(s, &journal, &journal.active_run_id)?;
    Ok((snap.graph.id == graph_id && snap.experiment.is_none() && snap.step_test.is_none()).then_some(snap))
}

fn inspect(s: &Session, p: &Value) -> Result<Inspection> {
    let graph = graph_definition::parse(&p["graph"])?;
    let node_id = p["node_id"].as_str().ok_or_else(|| error("invalid_request", "node_id", "Select a step to test"))?.to_owned();
    let target = graph.nodes.iter().find(|node| node.id == node_id).ok_or_else(|| error("invalid_reference", "node_id", "Unknown step"))?;
    if !ALLOWED.contains(&target.node_type.as_str()) {
        return Err(error("unsupported_step_test", "node_id", "Step tests support thumbnails, clips, cut suggestions, export plans and moment picks"));
    }
    let target_type = node_registry::catalog()
        .into_iter()
        .find(|ty| ty.id == target.node_type)
        .ok_or_else(|| error("unsupported_step_test", "node_id", "Unregistered step"))?;
    if target.type_version != target_type.version {
        return Err(error("unsupported_version", "node_id", "Step version is unavailable"));
    }
    target_type.validate_settings(&target.settings).map_err(|message| error("invalid_settings", "node_id", message))?;
    let bound = binding(s)?;
    let run = source_run(s, &graph.id)?;
    let result_states = run.as_ref().map(|run| result_states(s, run)).transpose()?.unwrap_or_default();
    let mut inputs = Vec::new();
    let mut payloads = BTreeMap::new();
    let mut fingerprints = BTreeMap::new();
    for port in &target_type.inputs {
        let Some(edge) = graph.edges.iter().find(|edge| edge.to.node == node_id && edge.to.port == port.name) else {
            if port.required {
                inputs.push(json!({"port":port.name,"from_step":null,"from_port":null,"from_name":null,"status":"missing","reason":"not connected"}));
            }
            continue;
        };
        let producer = graph.nodes.iter().find(|node| node.id == edge.from.node).ok_or_else(|| error("invalid_reference", "edges", "Unknown upstream step"))?;
        let name = type_name(&producer.node_type);
        let row = |status: &str, reason: &str| json!({"port":port.name,"from_step":producer.id,"from_port":edge.from.port,"from_name":name,"status":status,"reason":reason});
        // The project context IS the binding, so the current binding is used rather than a saved copy.
        if producer.node_type == "project.context" {
            fingerprints.insert(port.name.clone(), json!({"from_step":producer.id,"binding":bound}));
            payloads.insert(port.name.clone(), bound.clone());
            inputs.push(row("ready", "current project binding"));
            continue;
        }
        let saved = run.as_ref().and_then(|run| {
            run.run.states.get(&producer.id).filter(|state| state.status == Status::Succeeded).and_then(|state| state.results.get(&edge.from.port))
        });
        let (Some(run), Some(artifact)) = (&run, saved) else {
            inputs.push(row("missing", "no saved result"));
            continue;
        };
        let upstream = ancestors(&graph, &producer.id);
        let reason = if artifact.verify().is_err() || artifact.kind != port.kind {
            Some("saved result failed its integrity check")
        } else if upstream_changed(&graph, &run.graph, &upstream) {
            Some("changed since the saved result")
        } else if upstream.iter().any(|id| result_states.get(id).is_some_and(|state| matches!(state.as_str(), "modified" | "superseded" | "missing"))) {
            Some("published result changed since the run")
        } else if embedded_binding(&artifact.payload).is_some_and(|saved| *saved != bound) {
            Some("project changed since the saved result")
        } else {
            None
        };
        match reason {
            Some(reason) => inputs.push(row("stale", reason)),
            None => {
                fingerprints.insert(port.name.clone(), json!({"from_step":producer.id,"from_port":edge.from.port,"signature":artifact.signature}));
                payloads.insert(port.name.clone(), artifact.payload.clone());
                inputs.push(row("ready", "saved result"));
            }
        }
    }
    let upstream = json!({"binding":bound,"inputs":fingerprints});
    let skills: BTreeMap<_, _> = graph.skills.iter().filter(|(id, _)| target.skills.contains(id)).collect();
    let manifest = json!({"upstream":upstream,"node":{"id":target.id,"type":target.node_type,"type_version":target.type_version,"settings":target.settings,"skills":target.skills},"skills":skills});
    Ok(Inspection {
        upstream_identity: digest(&upstream)?,
        input_identity: digest(&manifest)?,
        source_run_id: run.map(|run| run.run_id),
        graph,
        node_id,
        binding: bound,
        inputs,
        payloads,
        manifest,
    })
}

fn previews(outcome: &Value) -> Vec<Value> {
    outcome["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| item["preview"]["sha256"].is_string())
        .map(|item| json!({"item_id":item["id"],"title":item["title"],"path":item["preview"]["path"],"sha256":item["preview"]["sha256"],"width":item["preview"]["width"],"height":item["preview"]["height"]}))
        .collect()
}

fn status(snap: &Snapshot, node_id: &str) -> Result<&'static str> {
    Ok(match state(snap, node_id)?.status {
        Status::Succeeded => "succeeded",
        Status::Failed => "failed",
        Status::Cancelled => "cancelled",
        _ => "preparing",
    })
}

pub(super) fn summary(snap: &Snapshot) -> Result<Value> {
    let test = snap.step_test.as_ref().ok_or_else(|| error("invalid_journal", "step_test", "Missing step test"))?;
    let node = node(snap, &test.node_id)?;
    Ok(
        json!({"run_id":snap.run_id,"revision":snap.revision,"graph_id":test.authoring_graph.id,"name":test.authoring_graph.name,"kind":"step_test","node_id":test.node_id,"node_type":node.node_type,"settings":node.settings,"status":status(snap,&test.node_id)?,"message":state(snap,&test.node_id)?.message,"source_run_id":test.source_run_id,"input_identity":test.input_identity,"upstream_identity":test.upstream_identity}),
    )
}

/// Retained attempts for one step, newest journal order; `outdated` when given the current upstream identity.
fn attempts(s: &Session, graph_id: &str, node_id: &str, current: Option<&str>) -> Result<Vec<Value>> {
    let Some(journal) = load_journal(s)? else { return Ok(Vec::new()) };
    let mut rows = Vec::new();
    for (id, item) in &journal.runs {
        if !item.experiment || item.graph_id != graph_id {
            continue;
        }
        let snap = load_snapshot(s, &journal, id)?;
        if snap.step_test.as_ref().is_some_and(|test| test.node_id == node_id) {
            let mut row = summary(&snap)?;
            if let Some(current) = current {
                row["outdated"] = json!(row["upstream_identity"] != current);
            }
            rows.push(row);
        }
    }
    Ok(rows)
}

fn inspected(s: &Session, i: &Inspection) -> Result<Value> {
    let missing: Vec<_> =
        i.inputs.iter().filter(|row| row["status"] != "ready").map(|row| row["from_name"].as_str().or(row["port"].as_str()).unwrap_or("input")).collect();
    let node_type = i.graph.nodes.iter().find(|node| node.id == i.node_id).map(|node| node.node_type.clone());
    Ok(
        json!({"ok":true,"contract_version":CONTRACT,"project_revision":s.revision,"node_id":i.node_id,"node_type":node_type,"binding":i.binding,"source_run_id":i.source_run_id,"can_start":i.can_start(),"inputs":i.inputs,"missing":missing,"message":i.message(),"input_identity":i.input_identity,"upstream_identity":i.upstream_identity,"attempts":attempts(s,&i.graph.id,&i.node_id,Some(&i.upstream_identity))?}),
    )
}

fn attempt_view(s: &Session, snap: &Snapshot) -> Result<Value> {
    let test = snap.step_test.as_ref().ok_or_else(|| error("invalid_journal", "step_test", "Missing step test"))?;
    let mut value = encode(snap)?;
    value["status"] = json!(status(snap, &test.node_id)?);
    value["project_revision"] = json!(s.revision);
    value["binding"] = test.input_manifest["upstream"]["binding"].clone();
    value["previews"] = json!(test.outcome.as_ref().map(previews).unwrap_or_default());
    value["owned_root"] = json!(format!("{}.fcgraph-jobs", snap.project_path));
    Ok(value)
}

fn response(s: &Session, snap: &Snapshot) -> Result<Value> {
    let test = snap.step_test.as_ref().ok_or_else(|| error("invalid_journal", "step_test", "Missing step test"))?;
    Ok(
        json!({"ok":true,"contract_version":CONTRACT,"project_revision":s.revision,"snapshot":attempt_view(s,snap)?,"attempts":attempts(s,&test.authoring_graph.id,&test.node_id,None)?}),
    )
}

fn owner(s: &Session, snap: &Snapshot, test: &StepTest) -> Result<Owner> {
    Ok(Owner {
        project_path: snap.project_path.clone(),
        run_id: snap.run_id.clone(),
        node_id: test.node_id.clone(),
        attempt: state(snap, &test.node_id)?.attempt,
        input_hash: test.input_identity.clone(),
        graph_revision: 0,
        project_hash: project_hash(s)?,
    })
}

fn save_attempt(s: &Session, snap: &mut Snapshot) -> Result<()> {
    let test = snap.step_test.as_ref().ok_or_else(|| error("invalid_journal", "step_test", "Missing step test"))?;
    if !valid_plan(snap, test)? {
        return Err(error("invalid_journal", "step_test", "Invalid isolated step test"));
    }
    save_isolated(s, snap)
}

fn load_attempt(s: &Session, id: &str) -> Result<Snapshot> {
    let journal = load_journal(s)?.ok_or_else(|| error("missing_run", "run_id", "No retained attempts"))?;
    let snap = load_snapshot(s, &journal, id)?;
    if snap.step_test.is_none() {
        return Err(error("invalid_reference", "run_id", "Not a step test attempt"));
    }
    Ok(snap)
}

fn running_attempt(s: &Session) -> Result<bool> {
    let Some(journal) = load_journal(s)? else { return Ok(false) };
    for id in journal.runs.iter().filter(|(_, item)| item.experiment).map(|(id, _)| id) {
        let snap = load_snapshot(s, &journal, id)?;
        if snap.step_test.is_some() && snap.run.states.values().any(|state| state.status == Status::Preparing) {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn execute(s: &mut Session, p: &Value, op: &str) -> Result<Value> {
    match op {
        "step_test_inspect" => inspected(s, &inspect(s, p)?),
        "step_test_list" => {
            let i = inspect(s, p)?;
            Ok(
                json!({"ok":true,"contract_version":CONTRACT,"project_revision":s.revision,"upstream_identity":i.upstream_identity,"attempts":attempts(s,&i.graph.id,&i.node_id,Some(&i.upstream_identity))?}),
            )
        }
        "step_test_inspect_run" => {
            let id = p["run_id"].as_str().ok_or_else(|| error("invalid_request", "run_id", "Attempt ID required"))?;
            response(s, &load_attempt(s, id)?)
        }
        "step_test_start" => {
            current_revision(s, p)?;
            let file = path(s, ".fcgraph-workflow.json")?;
            let _guard = lock(&file)?;
            let i = inspect(s, p)?;
            if p["binding"] != i.binding {
                return Err(error("stale_binding", "binding", "Refresh the exact native project and sequence"));
            }
            if !i.can_start() {
                return Err(error("missing_inputs", "inputs", i.message()));
            }
            if p["expected_input_identity"].as_str() != Some(i.input_identity.as_str()) {
                return Err(error("stale_inputs", "expected_input_identity", "Inspect the step inputs again"));
            }
            let run_id: String = decode(p, "run_id")?;
            if load_journal(s)?.as_ref().is_some_and(|j| j.runs.contains_key(&run_id)) {
                return Err(error("run_exists", "run_id", "Attempt IDs are immutable"));
            }
            if running_attempt(s)? {
                return Err(error("attempt_running", "run_id", "Another step test is still running; poll or cancel it first"));
            }
            let target =
                i.graph.nodes.iter().find(|node| node.id == i.node_id).cloned().ok_or_else(|| error("invalid_reference", "node_id", "Unknown step"))?;
            let test = StepTest {
                authoring_graph: i.graph.clone(),
                node_id: i.node_id.clone(),
                source_run_id: i.source_run_id.clone(),
                input_identity: i.input_identity.clone(),
                upstream_identity: i.upstream_identity.clone(),
                input_manifest: i.manifest.clone(),
                outcome: None,
            };
            let step = Step {
                id: i.node_id.clone(),
                capability: OUTCOME.into(),
                capability_version: "1".into(),
                dependencies: Vec::new(),
                inputs: Vec::new(),
                outputs: BTreeMap::from([("result".into(), OUTCOME.into())]),
                instructions: instructions(&test, &target.settings),
                native_apply: false,
            };
            let run = core(Run::new(run_id.clone(), Plan { project_id: project_path(s)?.into(), steps: vec![step] }))?;
            let mut snap = Snapshot {
                version: 1,
                run_id,
                revision: 0,
                project_path: project_path(s)?.into(),
                graph: i.graph.clone(),
                run,
                baseline_hash: project_hash(s)?,
                authorizations: BTreeMap::new(),
                intents: BTreeMap::new(),
                graph_revision: 0,
                jobs: BTreeMap::new(),
                review_drafts: BTreeMap::new(),
                experiment: None,
                step_test: Some(test),
                structure_review: None,
            };
            let token = core(snap.run.start(&i.node_id))?;
            let input = |port: &str| i.payloads.get(port).cloned().ok_or_else(|| error("missing_input", port, "Upstream result unavailable"));
            // Same task construction as preparation_task (derivatives via the shared derivative_task;
            // export.plan is the identical one-line Task); cleanup.suggest is synchronous there too.
            let task = match target.node_type.as_str() {
                "cleanup.suggest" | "moments.pick" => {
                    let outcome = if target.node_type == "moments.pick" {
                        pick_moments(&target, &input("footage_log")?)
                    } else {
                        suggest_cleanup(s, &target, &input("context")?, i.payloads.get("footage_log"), i.payloads.get("history"))
                    };
                    match outcome {
                        Ok(outcome) => {
                            complete(&mut snap, &token, outcome.clone())?;
                            if let Some(test) = &mut snap.step_test {
                                test.outcome = Some(outcome);
                            }
                        }
                        Err(e) => core(snap.run.fail(&token, format!("{} [{}]: {}", e.field, e.code, e.message).chars().take(4000).collect()))?,
                    }
                    save_attempt(s, &mut snap)?;
                    return response(s, &snap);
                }
                "export.plan" => Ok(Task::ExportPlan { binding: input("project")?, settings: target.settings.clone() }),
                "assemble.sequence" => assemble_task(s, &i.graph.id, &target, |port| i.payloads.get(port).cloned().map(Ok)),
                _ => {
                    let root = std::path::PathBuf::from(format!("{}.fcgraph-jobs", project_path(s)?));
                    std::fs::create_dir_all(&root).map_err(|e| error("job_io", "jobs", e.to_string()))?;
                    derivative_task(&target, input("project")?, input("selections")?, root.join(digest(&(snap.run_id.clone(), &i.node_id, "step-test"))?))
                }
            };
            let task = match task {
                Ok(task) => task,
                Err(e) => {
                    core(snap.run.fail(&token, e.message.chars().take(4000).collect()))?;
                    save_attempt(s, &mut snap)?;
                    return response(s, &snap);
                }
            };
            let test = snap.step_test.as_ref().ok_or_else(|| error("invalid_journal", "step_test", "Missing step test"))?;
            let job_owner = owner(s, &snap, test)?;
            snap.jobs.insert(i.node_id.clone(), JobBinding { owner: job_owner.clone(), job_id: None, native_apply: false });
            save_attempt(s, &mut snap)?; // The attempt exists durably before a worker can finish.
            match graph_jobs::global().start(s, job_owner.clone(), task) {
                Ok(job_id) => {
                    snap.jobs.insert(i.node_id.clone(), JobBinding { owner: job_owner, job_id: Some(job_id), native_apply: false });
                    save_attempt(s, &mut snap)?;
                }
                Err(message) => {
                    snap.jobs.clear();
                    core(snap.run.fail(&token, message.chars().take(4000).collect()))?;
                    save_attempt(s, &mut snap)?;
                }
            }
            response(s, &snap)
        }
        "step_test_poll" | "step_test_cancel" => {
            let id = p["run_id"].as_str().ok_or_else(|| error("invalid_request", "run_id", "Attempt ID required"))?;
            let file = path(s, ".fcgraph-workflow.json")?;
            let _guard = lock(&file)?;
            let mut snap = load_attempt(s, id)?;
            let test = snap.step_test.clone().ok_or_else(|| error("invalid_reference", "run_id", "Not a step test attempt"))?;
            if p["expected_run_revision"].as_u64() != Some(snap.revision) {
                return Err(error("revision_conflict", "expected_run_revision", "Refresh the attempt"));
            }
            current_revision(s, p)?;
            let node_id = test.node_id.clone();
            let step = state(&snap, &node_id)?;
            if step.status == Status::Preparing {
                let token = Token { run_id: id.into(), step_id: node_id.clone(), attempt: step.attempt };
                match snap.jobs.get(&node_id).cloned() {
                    Some(job) if op == "step_test_cancel" => {
                        if let Some(job_id) = &job.job_id {
                            graph_jobs::global().discard(job_id, &job.owner).map_err(|e| error("job_state", "jobs", e))?;
                        }
                        snap.jobs.remove(&node_id);
                        snap.run.cancel();
                    }
                    Some(job) if owner(s, &snap, &test)? != job.owner => {
                        if let Some(job_id) = &job.job_id {
                            graph_jobs::global().discard(job_id, &job.owner).map_err(|e| error("job_state", "jobs", e))?;
                        }
                        snap.jobs.remove(&node_id);
                        core(snap.run.fail(&token, "Project changed while testing; inspect and start a new attempt".into()))?;
                    }
                    Some(job) => {
                        let status = job
                            .job_id
                            .as_deref()
                            .map(|job_id| graph_jobs::global().poll(job_id, &job.owner))
                            .transpose()
                            .map_err(|e| error("job_state", "jobs", e))?
                            .flatten();
                        if status.is_none() {
                            snap.jobs.remove(&node_id);
                            core(snap.run.fail(&token, "Worker interrupted; previous attempts remain available".into()))?;
                        } else if !status.as_ref().is_some_and(|status| matches!(status.state, graph_jobs::State::Running | graph_jobs::State::Cancelling)) {
                            let completion = job
                                .job_id
                                .as_deref()
                                .map(|job_id| graph_jobs::global().take(job_id, &job.owner))
                                .transpose()
                                .map_err(|e| error("job_state", "jobs", e))?
                                .flatten();
                            snap.jobs.remove(&node_id);
                            match completion {
                                Some(Completion::Succeeded(JobOutput::Artifact(value))) => {
                                    complete(&mut snap, &token, value.clone())?;
                                    if let Some(test) = &mut snap.step_test {
                                        test.outcome = Some(value);
                                    }
                                }
                                Some(Completion::Failed(message)) => core(snap.run.fail(&token, message.chars().take(4000).collect()))?,
                                Some(Completion::Cancelled) => snap.run.cancel(),
                                _ => core(snap.run.fail(&token, "Step test produced no valid result".into()))?,
                            }
                        }
                    }
                    None => core(snap.run.fail(&token, "Worker interrupted; previous attempts remain available".into()))?,
                }
                save_attempt(s, &mut snap)?;
            }
            response(s, &snap)
        }
        _ => Err(error("unsupported_operation", "op", op)),
    }
}
