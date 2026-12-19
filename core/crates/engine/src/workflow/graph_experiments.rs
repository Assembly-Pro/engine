//! Isolated, retained lecture scene preparations. This module never publishes native edits.
use super::*;
use crate::workflow::execution::{Plan, Step};
use std::sync::atomic::AtomicBool;

pub const OUTCOME: &str = "lecture-scene-experiment/1";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Experiment {
    pub authoring_graph: Graph,
    pub source_node_id: String,
    pub scene_id: String,
    #[serde(default)]
    pub role: Option<String>,
    pub input_identity: String,
    pub dependency_fingerprint: String,
    pub input_manifest: Value,
    pub outcome: Option<Value>,
    pub base_run_id: Option<String>,
}

pub(super) fn valid_plan(snap: &Snapshot, experiment: &Experiment) -> Result<bool> {
    let graph_valid = graph_definition::parse(&encode(&snap.graph)?)? == snap.graph;
    let steps = &snap.run.plan.steps;
    let target = snap.graph.nodes.iter().find(|node| node.id == experiment.source_node_id);
    let expected_instructions = target.map(|node| json!({"input_identity":experiment.input_identity,"settings":node.settings,"scene_id":experiment.scene_id}));
    let state = snap.run.states.get(&experiment.source_node_id);
    let outcome_valid = match (state, &experiment.outcome) {
        (Some(state), Some(outcome)) if state.status == Status::Succeeded => {
            let mut expected_files = experiment.input_manifest["file_bindings"].as_object().cloned().unwrap_or_default();
            if let Some(native_files) = experiment.input_manifest["native_inputs"]["file_bindings"].as_object() {
                expected_files.extend(native_files.clone());
            }
            state.results.len() == 1
                && state.results.get("result").is_some_and(|artifact| artifact.kind == OUTCOME && artifact.payload == *outcome)
                && outcome["contract"] == OUTCOME
                && outcome["scene_id"] == experiment.scene_id
                && outcome["role"] == json!(experiment.role)
                && target.is_some_and(|node| match node.node_type.as_str() {
                    "lecture.scenes.plan" => outcome["settings"] == json!({"text_size_scale":node.settings["text_size_scale"].as_f64().unwrap_or(1.0)}),
                    // band/chapters adapters take no settings; their node settings must stay empty.
                    _ => node.settings == json!({}),
                })
                && outcome["input"]["binding"] == experiment.input_manifest["binding"]
                && outcome["input"]["artifact_sha256"] == experiment.input_manifest["artifact_sha256"]
                && outcome["input"]["file_bindings"] == json!(expected_files)
        }
        (Some(state), None) => state.status != Status::Succeeded && state.results.is_empty(),
        _ => false,
    };
    Ok(graph_valid
        && snap.graph == experiment.authoring_graph
        && target.is_some_and(|node| matches!(node.node_type.as_str(), "lecture.scenes.plan" | "lecture.band.plan" | "lecture.chapters.plan"))
        && target.is_some_and(|node| {
            node.type_version == "1"
                && node_registry::catalog().iter().find(|ty| ty.id == node.node_type).is_some_and(|ty| ty.validate_settings(&node.settings).is_ok())
        })
        && digest(&experiment.input_manifest)? == experiment.input_identity
        && experiment.input_identity == experiment.dependency_fingerprint
        && outcome_valid
        && snap.authorizations.is_empty()
        && snap.intents.is_empty()
        && steps.len() == 1
        && steps.first().is_some_and(|step| {
            step.id == experiment.source_node_id
                && step.capability == OUTCOME
                && step.capability_version == "1"
                && !step.native_apply
                && step.dependencies.is_empty()
                && step.inputs.is_empty()
                && expected_instructions.as_ref() == Some(&step.instructions)
                && step.outputs == BTreeMap::from([("result".into(), OUTCOME.into())])
        }))
}

struct Inspection {
    graph: Graph,
    node_id: String,
    binding: Value,
    artifact: Option<Value>,
    input_manifest: Value,
    input_identity: String,
    prerequisites: Vec<Value>,
    scenes: Vec<Value>,
}

fn predecessor<'a>(graph: &'a Graph, node: &str, port: &str, from_port: &str) -> Option<&'a super::super::graph_definition::Node> {
    let edge = graph.edges.iter().find(|edge| edge.to.node == node && edge.to.port == port)?;
    if edge.from.port != from_port {
        return None;
    }
    graph.nodes.iter().find(|candidate| candidate.id == edge.from.node)
}

fn inspect(s: &Session, p: &Value) -> Result<Inspection> {
    let graph = graph_definition::parse(&p["graph"])?;
    let node_id = p["node_id"].as_str().ok_or_else(|| error("invalid_request", "node_id", "Select a scene construction step"))?.to_owned();
    let target = graph.nodes.iter().find(|node| node.id == node_id).ok_or_else(|| error("invalid_reference", "node_id", "Unknown step"))?;
    if !matches!(target.node_type.as_str(), "lecture.scenes.plan" | "lecture.band.plan" | "lecture.chapters.plan") {
        return Err(error("unsupported_experiment", "node_id", "This experiment supports one lecture scene, band or chapter construction step"));
    }
    let target_type = node_registry::catalog()
        .into_iter()
        .find(|ty| ty.id == target.node_type)
        .ok_or_else(|| error("unsupported_experiment", "node_id", "No scene constructor"))?;
    if target.type_version != target_type.version {
        return Err(error("unsupported_version", "node_id", "Scene constructor version is unavailable"));
    }
    target_type.validate_settings(&target.settings).map_err(|message| error("invalid_settings", "node_id", message))?;
    let bound = binding(s)?;
    if p["binding"] != bound {
        return Err(error("stale_binding", "binding", "Refresh the exact native project and sequence"));
    }
    let mut prerequisites = Vec::new();
    let reviewed_node = predecessor(&graph, &node_id, "authored", "approved");
    let source_node = reviewed_node.and_then(|review| predecessor(&graph, &review.id, "artifact", "artifact"));
    let project_node = predecessor(&graph, &node_id, "project", "project");
    let registry = node_registry::catalog();
    for candidate in [reviewed_node, source_node, project_node].into_iter().flatten() {
        let validation = registry.iter().find(|ty| ty.id == candidate.node_type).ok_or_else(|| "Unregistered step".to_owned()).and_then(|ty| {
            if ty.version == candidate.type_version { ty.validate_settings(&candidate.settings) } else { Err("Unsupported step version".into()) }
        });
        if let Err(reason) = validation {
            prerequisites.push(json!({"node_id":candidate.id,"status":"unsupported","reason":reason}));
        }
    }
    for (name, candidate, expected) in [("authored", reviewed_node, "review.artifact"), ("artifact", source_node, "artifact.supplied")] {
        if candidate.is_none_or(|node| node.node_type != expected) {
            prerequisites.push(json!({"node_id":candidate.map(|node|node.id.as_str()).unwrap_or(name),"status":"missing","reason":format!("Connect {expected} to the scene construction path")}));
        }
    }
    if !project_node.is_some_and(|node| matches!(node.node_type.as_str(), "project.context" | "cuts.result_context" | "native.result_context")) {
        prerequisites.push(json!({"node_id":project_node.map(|node|node.id.as_str()).unwrap_or("project"),"status":"missing","reason":"Connect the current native project context"}));
    }
    if let Some(source) = source_node
        && source.settings["contract"] != "scene-bundle"
    {
        prerequisites.push(json!({"node_id":source.id,"status":"unsupported","reason":"Select a source-clock scene bundle"}));
    }
    if project_node.is_some_and(|node| matches!(node.node_type.as_str(), "cuts.result_context" | "native.result_context")) {
        prerequisites.push(json!({"node_id":project_node.map(|node|node.id.as_str()).unwrap_or("project"),"status":"boundary","reason":"Using the current saved native sequence as the boundary; this experiment does not execute or claim prior cuts"}));
    }
    if let Some(project) = project_node.filter(|node| node.node_type != "project.context") {
        let predecessor = predecessor(&graph, &project.id, "result", "result");
        let required = if project.node_type == "cuts.result_context" { "cuts.apply" } else { "native.apply" };
        if predecessor.is_none_or(|node| node.node_type != required) {
            prerequisites.push(json!({"node_id":project.id,"status":"missing","reason":format!("Connect {required} to the current native boundary")}));
        }
    }
    let allowed: BTreeSet<_> = [Some(target), reviewed_node, source_node, project_node].into_iter().flatten().map(|node| node.id.as_str()).collect();
    for edge in graph.edges.iter().filter(|edge| allowed.contains(edge.to.node.as_str())) {
        if edge.to.node == node_id && ["authored", "project"].contains(&edge.to.port.as_str())
            || reviewed_node.is_some_and(|node| edge.to.node == node.id && edge.to.port == "artifact")
            || project_node.is_some_and(|node| {
                edge.to.node == node.id
                    && matches!(node.node_type.as_str(), "cuts.result_context" | "native.result_context")
                    && edge.to.port == "result"
                    && edge.from.port == "result"
            })
        {
            continue;
        }
        prerequisites.push(json!({"node_id":edge.from.node,"status":"unsupported","reason":"This connected upstream step needs a refreshed result before a section experiment"}));
    }
    if super::super::graph_lecture::handoff_context(s).is_null() {
        prerequisites.push(json!({"node_id":project_node.map(|node|node.id.as_str()).unwrap_or("project"),"status":"missing","reason":"Open a saved supported native lecture episode sequence"}));
    }
    let native_inputs = match super::super::graph_lecture::experiment_inputs(s, &bound, &AtomicBool::new(false)) {
        Ok(value) => value,
        Err(reason) => {
            prerequisites.push(json!({"node_id":project_node.map(|node|node.id.as_str()).unwrap_or("project"),"status":"missing","reason":reason}));
            Value::Null
        }
    };
    let mut artifact = None;
    let mut scenes = Vec::new();
    if let Some(source) = source_node.filter(|node| node.node_type == "artifact.supplied") {
        let file = source.settings["path"].as_str().map(Path::new);
        if let Some(file) = file {
            match super::super::graph_artifacts::load(s, file, "scene-bundle", &BTreeMap::new(), &AtomicBool::new(false)) {
                Ok(value) => {
                    for scene in value["payload"]["scenes"].as_array().into_iter().flatten() {
                        scenes.push(json!({"id":scene["id"],"title":scene["scene"]["title"].as_str().or_else(||scene["title"].as_str()).unwrap_or("Scene"),"start":scene["start"],"end":scene["end"],"source":scene}));
                    }
                    artifact = Some(value);
                }
                Err(reason) => prerequisites.push(json!({"node_id":source.id,"status":"stale","reason":reason})),
            }
        } else {
            prerequisites.push(json!({"node_id":source.id,"status":"missing","reason":"Choose a saved scene bundle"}));
        }
    }
    let mut ancestor_ids: BTreeSet<&str> = [reviewed_node, source_node, project_node].into_iter().flatten().map(|node| node.id.as_str()).collect();
    for _ in 0..64 {
        let before = ancestor_ids.len();
        for edge in &graph.edges {
            if ancestor_ids.contains(edge.to.node.as_str()) {
                ancestor_ids.insert(edge.from.node.as_str());
            }
        }
        if ancestor_ids.len() == before {
            break;
        }
    }
    let ancestors: BTreeMap<_, _> = graph
        .nodes
        .iter()
        .filter(|node| ancestor_ids.contains(node.id.as_str()))
        .map(|node| (node.id.as_str(), json!({"type":node.node_type,"type_version":node.type_version,"settings":node.settings,"skills":node.skills})))
        .collect();
    let source_identity = source_node.map(|node| json!({"id":node.id,"type":node.node_type,"settings":node.settings,"skills":node.skills}));
    let review_identity = reviewed_node.map(|node| json!({"id":node.id,"type":node.node_type,"settings":node.settings,"skills":node.skills}));
    let project_identity = project_node.map(|node| json!({"id":node.id,"type":node.node_type}));
    let relevant_edges: BTreeSet<_> = graph
        .edges
        .iter()
        .filter(|edge| ancestor_ids.contains(edge.to.node.as_str()) || edge.to.node == node_id)
        .map(|edge| (&edge.from.node, &edge.from.port, &edge.to.node, &edge.to.port))
        .collect();
    let referenced_skills: BTreeSet<_> =
        graph.nodes.iter().filter(|node| ancestor_ids.contains(node.id.as_str())).flat_map(|node| node.skills.iter().map(String::as_str)).collect();
    let skills: BTreeMap<_, _> = graph.skills.iter().filter(|(id, _)| referenced_skills.contains(id.as_str())).collect();
    let clock = super::super::graph_lecture::handoff_context(s);
    let clock_identity = json!({"sequence":clock["sequence"],"width":clock["width"],"height":clock["height"],"fps":clock["fps"],"speed":clock["speed"]});
    let manifest = json!({"binding":bound,"project_hash":project_hash(s)?,"source":source_identity,"review":review_identity,"project_boundary":project_identity,"ancestors":ancestors,"edges":relevant_edges,"skills":skills,"artifact_sha256":artifact.as_ref().map(|value|value["sha256"].clone()),"file_bindings":artifact.as_ref().map(|value|value["file_bindings"].clone()),"clock":clock_identity,"native_inputs":native_inputs});
    let identity = digest(&manifest)?;
    if let Some(base_id) = p["base_run_id"].as_str() {
        let journal = load_journal(s)?.ok_or_else(|| error("missing_run", "base_run_id", "Unknown base attempt"))?;
        let base = load_snapshot(s, &journal, base_id)?;
        let prior = base.experiment.ok_or_else(|| error("invalid_reference", "base_run_id", "Base run is not an experiment"))?;
        if prior.authoring_graph.id != graph.id || prior.source_node_id != node_id {
            return Err(error("invalid_reference", "base_run_id", "Base attempt belongs to another graph or construction step"));
        }
        if prior.input_identity != identity {
            prerequisites.push(json!({"node_id":source_node.map(|node|node.id.as_str()).unwrap_or("artifact"),"status":"stale","reason":"Upstream source, guidance, connections or native clock changed; refresh before reusing this attempt"}));
        }
    }
    Ok(Inspection { graph, node_id, binding: bound, artifact, input_manifest: manifest, input_identity: identity, prerequisites, scenes })
}

fn inspected(s: &Session, i: Inspection) -> Result<Value> {
    let journal = load_journal(s)?;
    let can_start = i.prerequisites.iter().all(|item| item["status"] == "boundary");
    Ok(
        json!({"ok":true,"contract_version":CONTRACT,"project_revision":s.revision,"input_identity":i.input_identity,"input_manifest":i.input_manifest,"approved_artifact_sha256":i.artifact.as_ref().map(|value|value["sha256"].clone()),"scenes":i.scenes,"prerequisites":i.prerequisites,"can_start":can_start,"manual_authoring":true,"runs":journal.as_ref().map(|j|run_summaries(s,j)).transpose()?.unwrap_or_default()}),
    )
}

fn fresh_files(s: &Session, experiment: &Experiment) -> bool {
    let current_clock = super::super::graph_lecture::experiment_inputs(s, &experiment.input_manifest["binding"], &AtomicBool::new(false));
    if !current_clock.is_ok_and(|value| value == experiment.input_manifest["native_inputs"]) {
        return false;
    }
    for field in [&experiment.input_manifest["file_bindings"], &experiment.input_manifest["native_inputs"]["file_bindings"]] {
        let Some(files) = field.as_object() else { return false };
        for (path, expected) in files {
            let actual = super::super::graph_content::hash_file(Path::new(path), &AtomicBool::new(false));
            if !actual.is_ok_and(|hash| expected.as_str() == Some(hash.as_str())) {
                return false;
            }
        }
    }
    true
}

fn native_receipt_matches(experiment: &Experiment, outcome: &Value) -> bool {
    let Some(expected) = experiment.input_manifest["native_inputs"]["file_bindings"].as_object() else { return false };
    let Some(actual) = outcome["input"]["file_bindings"].as_object() else { return false };
    expected.iter().all(|(path, hash)| actual.get(path) == Some(hash))
}

fn owner(s: &Session, snap: &Snapshot, experiment: &Experiment) -> Result<Owner> {
    Ok(Owner {
        project_path: snap.project_path.clone(),
        run_id: snap.run_id.clone(),
        node_id: experiment.source_node_id.clone(),
        attempt: state(snap, &experiment.source_node_id)?.attempt,
        input_hash: experiment.input_identity.clone(),
        graph_revision: 0,
        project_hash: project_hash(s)?,
    })
}

fn save_attempt(s: &Session, snap: &mut Snapshot) -> Result<()> {
    if snap.experiment.is_none() || !valid_plan(snap, snap.experiment.as_ref().ok_or_else(|| error("invalid_journal", "experiment", "Missing experiment"))?)? {
        return Err(error("invalid_journal", "experiment", "Invalid isolated attempt"));
    }
    save_isolated(s, snap)
}

pub(super) fn summary(_s: &Session, snap: &Snapshot) -> Result<Value> {
    let exp = snap.experiment.as_ref().ok_or_else(|| error("invalid_journal", "experiment", "Missing experiment"))?;
    let step = state(snap, &exp.source_node_id)?;
    Ok(
        json!({"run_id":snap.run_id,"revision":snap.revision,"graph_id":exp.authoring_graph.id,"name":exp.authoring_graph.name,"kind":"experiment","node_id":exp.source_node_id,"scene_id":exp.scene_id,"status":match step.status { Status::Succeeded=>"succeeded",Status::Failed=>"failed",Status::Cancelled=>"cancelled",_=>"preparing" },"input_identity":exp.input_identity}),
    )
}

fn attempt_view(s: &Session, snap: &Snapshot) -> Result<Value> {
    let exp = snap.experiment.as_ref().ok_or_else(|| error("invalid_journal", "experiment", "Missing experiment"))?;
    let step = state(snap, &exp.source_node_id)?;
    let mut value = encode(snap)?;
    value["status"] = json!(match step.status {
        Status::Succeeded => "succeeded",
        Status::Failed => "failed",
        Status::Cancelled => "cancelled",
        _ => "preparing",
    });
    value["project_revision"] = json!(s.revision);
    value["binding"] = exp.input_manifest["binding"].clone();
    value["experiment"]["node_id"] = json!(exp.source_node_id);
    Ok(value)
}

fn response(s: &Session, snap: &Snapshot) -> Result<Value> {
    let journal = load_journal(s)?.ok_or_else(|| error("missing_run", "run_id", "Attempt index missing"))?;
    Ok(json!({"ok":true,"contract_version":CONTRACT,"project_revision":s.revision,"snapshot":attempt_view(s,snap)?,"runs":run_summaries(s,&journal)?}))
}

pub(super) fn execute(s: &mut Session, p: &Value, op: &str) -> Result<Value> {
    match op {
        "experiment_inspect" => inspected(s, inspect(s, p)?),
        "experiment_list" => {
            let journal = load_journal(s)?;
            let graph_id = p["graph_id"].as_str().ok_or_else(|| error("invalid_request", "graph_id", "Graph ID required"))?;
            let runs = journal
                .as_ref()
                .map(|j| run_summaries(s, j))
                .transpose()?
                .unwrap_or_default()
                .into_iter()
                .filter(|run| run["kind"] == "experiment" && run["graph_id"] == graph_id)
                .collect::<Vec<_>>();
            Ok(json!({"ok":true,"contract_version":CONTRACT,"project_revision":s.revision,"runs":runs}))
        }
        "experiment_inspect_run" => {
            let id = p["run_id"].as_str().ok_or_else(|| error("invalid_request", "run_id", "Attempt ID required"))?;
            let journal = load_journal(s)?.ok_or_else(|| error("missing_run", "run_id", "No retained attempts"))?;
            let snap = load_snapshot(s, &journal, id)?;
            if snap.experiment.is_none() {
                return Err(error("invalid_reference", "run_id", "Use production inspection for this run"));
            }
            response(s, &snap)
        }
        "experiment_start" => {
            current_revision(s, p)?;
            let file = path(s, ".fcgraph-workflow.json")?;
            let _guard = lock(&file)?;
            let inspection = inspect(s, p)?;
            if inspection.prerequisites.iter().any(|item| item["status"] != "boundary") {
                return Err(error(
                    "stale_prerequisites",
                    "prerequisites",
                    serde_json::to_string(&inspection.prerequisites).unwrap_or_else(|_| "Refresh upstream inputs".into()),
                ));
            }
            if p["expected_input_identity"].as_str() != Some(inspection.input_identity.as_str()) {
                return Err(error("stale_inputs", "expected_input_identity", "Inspect current section inputs again"));
            }
            let artifact = inspection.artifact.ok_or_else(|| error("missing_input", "artifact", "Scene bundle unavailable"))?;
            if p["approved_artifact_sha256"] != artifact["sha256"] {
                return Err(error("review_required", "approved_artifact_sha256", "Approve the exact source bundle digest"));
            }
            let scene_id = p["scene_id"]
                .as_str()
                .filter(|id| inspection.scenes.iter().any(|scene| scene["id"] == *id))
                .ok_or_else(|| error("invalid_reference", "scene_id", "Choose a scene from the inspected bundle"))?
                .to_owned();
            let run_id: String = decode(p, "run_id")?;
            if load_journal(s)?.as_ref().is_some_and(|j| j.runs.contains_key(&run_id)) {
                return Err(error("run_exists", "run_id", "Attempt IDs are immutable"));
            }
            let target = inspection
                .graph
                .nodes
                .iter()
                .find(|node| node.id == inspection.node_id)
                .ok_or_else(|| error("invalid_reference", "node_id", "Unknown step"))?;
            let settings = target.settings.clone();
            // Same node-type to scene-role mapping as preparation_task.
            let scene_role = match target.node_type.as_str() {
                "lecture.band.plan" => Some("lecture-band".to_owned()),
                "lecture.chapters.plan" => Some("chapter-card".to_owned()),
                _ => None,
            };
            let step = Step {
                id: inspection.node_id.clone(),
                capability: OUTCOME.into(),
                capability_version: "1".into(),
                dependencies: Vec::new(),
                inputs: Vec::new(),
                outputs: BTreeMap::from([("result".into(), OUTCOME.into())]),
                instructions: json!({"input_identity":inspection.input_identity,"settings":settings,"scene_id":scene_id}),
                native_apply: false,
            };
            let run = core(Run::new(run_id.clone(), Plan { project_id: project_path(s)?.into(), steps: vec![step] }))?;
            let mut snap = Snapshot {
                version: 1,
                run_id,
                revision: 0,
                project_path: project_path(s)?.into(),
                graph: inspection.graph.clone(),
                run,
                baseline_hash: project_hash(s)?,
                authorizations: BTreeMap::new(),
                intents: BTreeMap::new(),
                graph_revision: 0,
                jobs: BTreeMap::new(),
                review_drafts: BTreeMap::new(),
                step_test: None,
                experiment: Some(Experiment {
                    authoring_graph: inspection.graph,
                    source_node_id: inspection.node_id.clone(),
                    scene_id: scene_id.clone(),
                    role: scene_role.clone(),
                    input_identity: inspection.input_identity.clone(),
                    dependency_fingerprint: inspection.input_identity,
                    input_manifest: inspection.input_manifest,
                    outcome: None,
                    base_run_id: p["base_run_id"].as_str().map(str::to_owned),
                }),
                structure_review: None,
            };
            let token = core(snap.run.start(&inspection.node_id))?;
            let exp = snap.experiment.as_ref().ok_or_else(|| error("invalid_journal", "experiment", "Missing experiment"))?;
            let job_owner = owner(s, &snap, exp)?;
            snap.jobs.insert(inspection.node_id.clone(), JobBinding { owner: job_owner.clone(), job_id: None, native_apply: false });
            save_attempt(s, &mut snap)?;
            let output_dir = std::path::PathBuf::from(format!("{}.fcgraph-jobs", project_path(s)?)).join(digest(&(snap.run_id.clone(), scene_id.clone()))?);
            std::fs::create_dir_all(output_dir.parent().ok_or_else(|| error("job_io", "output_dir", "Missing experiment output root"))?)
                .map_err(|e| error("job_io", "output_dir", e.to_string()))?;
            let reviewed =
                super::super::graph_artifacts::review(&artifact, &json!({"approved":true,"artifact_sha256":artifact["sha256"]}), &AtomicBool::new(false))
                    .map_err(|e| error("stale_inputs", "artifact", e))?;
            let task = Task::LectureSceneExperiment { binding: inspection.binding, reviewed, settings, scene_id, role: scene_role, output_dir };
            match graph_jobs::global().start(s, job_owner.clone(), task) {
                Ok(job_id) => {
                    snap.jobs.insert(inspection.node_id, JobBinding { owner: job_owner, job_id: Some(job_id), native_apply: false });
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
        "experiment_poll" | "experiment_cancel" => {
            let id = p["run_id"].as_str().ok_or_else(|| error("invalid_request", "run_id", "Attempt ID required"))?;
            let file = path(s, ".fcgraph-workflow.json")?;
            let _guard = lock(&file)?;
            let journal = load_journal(s)?.ok_or_else(|| error("missing_run", "run_id", "No retained attempts"))?;
            let mut snap = load_snapshot(s, &journal, id)?;
            let exp = snap.experiment.clone().ok_or_else(|| error("invalid_reference", "run_id", "Not an experiment"))?;
            if p["expected_run_revision"].as_u64() != Some(snap.revision) {
                return Err(error("revision_conflict", "expected_run_revision", "Refresh the attempt"));
            }
            current_revision(s, p)?;
            let node_id = exp.source_node_id.clone();
            let step = state(&snap, &node_id)?;
            if step.status == Status::Preparing {
                let token = Token { run_id: id.into(), step_id: node_id.clone(), attempt: step.attempt };
                let binding = snap.jobs.get(&node_id).cloned();
                if let Some(job) = binding {
                    if op == "experiment_cancel" {
                        if let Some(job_id) = &job.job_id {
                            graph_jobs::global().discard(job_id, &job.owner).map_err(|e| error("job_state", "jobs", e))?;
                        }
                        snap.jobs.remove(&node_id);
                        snap.run.cancel();
                    } else if owner(s, &snap, &exp)? != job.owner {
                        if let Some(job_id) = &job.job_id {
                            graph_jobs::global().discard(job_id, &job.owner).map_err(|e| error("job_state", "jobs", e))?;
                        }
                        snap.jobs.remove(&node_id);
                        core(snap.run.fail(&token, "Experiment inputs changed; inspect and start a new attempt".into()))?;
                    } else {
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
                                Some(Completion::Succeeded(JobOutput::Artifact(value))) if value["contract"] == OUTCOME => {
                                    if !native_receipt_matches(&exp, &value) || !fresh_files(s, &exp) {
                                        core(snap.run.fail(&token, "Experiment source bytes changed; previous attempts remain available".into()))?;
                                    } else {
                                        complete(&mut snap, &token, value.clone())?;
                                        if let Some(exp) = &mut snap.experiment {
                                            exp.outcome = Some(value);
                                        }
                                    }
                                }
                                Some(Completion::Failed(message)) => core(snap.run.fail(&token, message.chars().take(4000).collect()))?,
                                Some(Completion::Cancelled) => snap.run.cancel(),
                                _ => core(snap.run.fail(&token, "Experiment produced no valid preview".into()))?,
                            }
                        }
                    }
                } else {
                    core(snap.run.fail(&token, "Worker interrupted; previous attempts remain available".into()))?;
                }
                save_attempt(s, &mut snap)?;
            }
            response(s, &snap)
        }
        _ => Err(error("unsupported_operation", "op", op)),
    }
}
