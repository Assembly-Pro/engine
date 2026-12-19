//! Process-local, bounded preparation workers. Completion never publishes native edits.
use super::graph_content::{self, MediaArtifact};
use crate::{EditorState, Services, Session};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    panic::{AssertUnwindSafe, catch_unwind},
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

/// Default worker slots; `APPA_MAX_PREP_JOBS` overrides it (clamped 1..=16).
/// Jobs beyond the slots wait in a FIFO queue (reported as Running, stage "queued").
/// Queued jobs are process-local like running ones: after a restart their IDs are
/// missing and the runtime fails the step with "resume with a fresh attempt".
pub const DEFAULT_MAX_ACTIVE: usize = 6;
pub const MAX_ENTRIES: usize = 64;
pub fn max_active_from(value: Option<&str>) -> usize {
    value.and_then(|v| v.trim().parse::<usize>().ok()).map_or(DEFAULT_MAX_ACTIVE, |n| n.clamp(1, 16))
}
pub type Result<T> = std::result::Result<T, String>;

/// All fields must match when polling, cancelling or consuming a completion.
/// The host must compare them with its current persisted run before accepting output.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Owner {
    pub project_path: String,
    pub run_id: String,
    pub node_id: String,
    pub attempt: u64,
    pub input_hash: String,
    pub graph_revision: u64,
    pub project_hash: String,
}
/// Fixed preparation operations. This enum is deliberately not deserializable.
#[derive(Clone, Debug)]
pub enum Task {
    MediaFile {
        path: PathBuf,
    },
    SuppliedArtifact {
        path: PathBuf,
        contract: String,
        dependencies: BTreeMap<String, Value>,
    },
    ScenePlan {
        reviewed: Value,
        binding: Value,
    },
    ReviewArtifact {
        artifact: Value,
        decision: Value,
    },
    NativeContent {
        proposal: Value,
    },
    ExportPlan {
        binding: Value,
        settings: Value,
    },
    SoundLevel {
        binding: Value,
        settings: Value,
    },
    EditCheck {
        binding: Value,
        settings: Value,
    },
    LayoutReview {
        binding: Value,
        footage_log: Option<Value>,
        settings: Value,
    },
    MulticamSwitch {
        binding: Value,
        settings: Value,
        step: String,
    },
    SubjectCutout {
        binding: Value,
        settings: Value,
        root: PathBuf,
        environment: super::graph_picture::CutoutEnvironment,
    },
    Map {
        binding: Value,
        settings: Value,
        output_dir: PathBuf,
    },
    LectureScenes {
        binding: Value,
        reviewed: Value,
        scene_role: Option<String>,
        settings: Value,
    },
    LectureSceneExperiment {
        binding: Value,
        reviewed: Value,
        settings: Value,
        scene_id: String,
        role: Option<String>,
        output_dir: PathBuf,
    },
    HumanSelections {
        binding: Value,
        decision: Value,
        output_dir: PathBuf,
    },
    LectureSelections {
        path: PathBuf,
        transcript: PathBuf,
    },
    ReviewDerivatives {
        collection: Value,
        decision: Value,
    },
    Derivatives {
        binding: Value,
        selections: Value,
        kind: super::graph_derivatives::Kind,
        settings: Value,
        output_dir: PathBuf,
        environment: super::graph_derivatives::Environment,
    },
    /// `assemble.sequence`: optional inputs are absent when their port is not connected.
    Assemble {
        binding: Value,
        paper_edit: Option<Value>,
        sync_map: Option<Value>,
        media: Option<Value>,
        settings: Value,
        identity: String,
    },
    Export {
        proposal: Value,
        context: super::graph_export::ExportContext,
    },
    FootageAnalyze {
        footage_log: Value,
        settings: Value,
        output_dir: PathBuf,
        environment: super::footage_log::Environment,
    },
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum JobOutput {
    Media(MediaArtifact),
    Artifact(Value),
    Candidate { project: Box<assembly_project::Project>, state: Box<EditorState>, result: Value },
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Running,
    Cancelling,
    Succeeded,
    Failed,
    Cancelled,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct JobStatus {
    pub job_id: String,
    pub owner: Owner,
    pub state: State,
    pub stage: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<f64>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "state", content = "value", rename_all = "snake_case")]
pub enum Completion {
    Succeeded(JobOutput),
    Failed(String),
    Cancelled,
}
type Work = Box<dyn FnOnce(Arc<AtomicBool>) -> Result<JobOutput> + Send>;
struct Entry {
    seq: u64,
    queued: Option<Work>,
    owner: Owner,
    stage: String,
    cancel: Arc<AtomicBool>,
    active: bool,
    completion: Option<Completion>,
    output_dir: Option<PathBuf>,
    discard_when_done: bool,
    progress: Arc<Mutex<Option<(f64, String)>>>,
}
#[derive(Default)]
struct Inner {
    entries: BTreeMap<String, Entry>,
}
#[derive(Clone)]
pub struct JobManager {
    inner: Arc<Mutex<Inner>>,
    max_active: usize,
}
impl Default for JobManager {
    fn default() -> Self {
        Self { inner: Arc::default(), max_active: max_active_from(std::env::var("APPA_MAX_PREP_JOBS").ok().as_deref()) }
    }
}
/// Start queued jobs in FIFO order while slots are free. A thread that cannot be
/// spawned becomes a consumable failure instead of a stuck queue entry.
fn launch(shared: &Arc<Mutex<Inner>>, inner: &mut Inner, max_active: usize) {
    while inner.entries.values().filter(|e| e.active).count() < max_active {
        let Some((id, entry)) = inner.entries.iter_mut().filter(|(_, e)| e.queued.is_some()).min_by_key(|(_, e)| e.seq) else { return };
        let Some(work) = entry.queued.take() else { return };
        entry.active = true;
        let (id, cancel, shared_for_worker) = (id.clone(), entry.cancel.clone(), shared.clone());
        let worker_id = id.clone();
        let spawned = std::thread::Builder::new().name("appa-graph-prepare".into()).spawn(move || {
            let completion = guarded(|| work(cancel.clone()));
            let mut inner = shared_for_worker.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(entry) = inner.entries.get_mut(&worker_id) {
                entry.active = false;
                entry.completion = Some(if entry.cancel.load(Ordering::Acquire) { Completion::Cancelled } else { completion });
                if entry.discard_when_done {
                    inner.entries.remove(&worker_id);
                }
            }
            launch(&shared_for_worker, &mut inner, max_active);
        });
        if let Err(e) = spawned
            && let Some(entry) = inner.entries.get_mut(&id)
        {
            entry.active = false;
            entry.completion = Some(Completion::Failed(format!("Cannot start preparation worker: {e}")));
        }
    }
}

// Transfer only the fields preparation reads. Constructing Session inside the worker
// avoids moving unrelated frontend jobs or persistence into a background thread.
/// Captured native data for bounded workflow workers; never the live UI session.
#[doc(hidden)]
pub struct WorkerSession {
    project: Arc<assembly_project::Project>,
    state: EditorState,
    path: Option<String>,
    revision: u64,
    media: Arc<crate::media_pool::MediaPool>,
    services: Arc<dyn Services>,
    prefs: crate::autosave::Preferences,
    data_dir: Option<std::path::PathBuf>,
    markers_enabled: bool,
    assistant_session_id: String,
    assistant_project_epoch: u64,
    export_presets: crate::export_tools::ExportPresetLibrary,
}
impl WorkerSession {
    pub fn capture(s: &Session) -> Self {
        Self {
            project: s.project.clone(),
            state: s.state.clone(),
            path: s.path.clone(),
            revision: s.revision,
            // media of its own: preparation decodes footage (analysis, stills, exports) while
            // the user plays (docs/perf-lanes/decoders.md)
            media: s.media.private_pool(),
            services: s.services.clone(),
            prefs: s.prefs.clone(),
            data_dir: s.data_dir.clone(),
            markers_enabled: s.markers_enabled,
            assistant_session_id: s.assistant_session_id.clone(),
            assistant_project_epoch: s.assistant_project_epoch,
            export_presets: s.export_presets.clone(),
        }
    }
    pub fn session(self) -> Session {
        let mut s = Session::new(self.services);
        s.project = self.project;
        s.state = self.state;
        s.path = self.path;
        s.revision = self.revision;
        s.media = self.media;
        s.prefs = self.prefs;
        s.data_dir = self.data_dir;
        s.markers_enabled = self.markers_enabled;
        s.assistant_session_id = self.assistant_session_id;
        s.assistant_project_epoch = self.assistant_project_epoch;
        s.export_presets = self.export_presets;
        s
    }
}
fn project_hash(s: &Session) -> Result<String> {
    let mut p = (*s.project).clone();
    p.last_active_sequence = None;
    let bytes = serde_json::to_vec(&p).map_err(|e| e.to_string())?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}
fn hash_identity(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|c| c.is_ascii_hexdigit())
}
fn validate_owner(s: &Session, owner: &Owner) -> Result<()> {
    if s.path.as_deref() != Some(owner.project_path.as_str())
        || !PathBuf::from(&owner.project_path).is_absolute()
        || owner.run_id.trim().is_empty()
        || owner.run_id.len() > 256
        || owner.node_id.trim().is_empty()
        || owner.node_id.len() > 128
        || owner.attempt == 0
        || !hash_identity(&owner.input_hash)
        || !hash_identity(&owner.project_hash)
        || project_hash(s)? != owner.project_hash
    {
        return Err("Preparation owner does not match the captured project, attempt or input identity".into());
    }
    Ok(())
}
fn stage(task: &Task) -> &'static str {
    match task {
        Task::MediaFile { .. } => "inspecting_media",
        Task::SuppliedArtifact { .. } => "validating_supplied_artifact",
        Task::ScenePlan { .. } => "preparing_scene_preview",
        Task::ReviewArtifact { .. } => "checking_reviewed_artifact",
        Task::NativeContent { .. } => "preparing_native_candidate",
        Task::ExportPlan { .. } => "preparing_export_review",
        Task::SoundLevel { .. } => "measuring_track_loudness",
        Task::EditCheck { .. } => "checking_edit",
        Task::LayoutReview { .. } => "reviewing_layout",
        Task::MulticamSwitch { .. } => "measuring_speaker_mics",
        Task::SubjectCutout { .. } => "cutting_out_subject",
        Task::Map { .. } => "preparing_map_scene",
        Task::LectureScenes { .. } => "mapping_lecture_source_scenes",
        Task::LectureSceneExperiment { .. } => "rendering_lecture_scene_experiment",
        Task::HumanSelections { .. } => "validating_human_excerpts",
        Task::ReviewDerivatives { .. } => "checking_derivative_review",
        Task::LectureSelections { .. } => "validating_lecture_selections",
        Task::Derivatives { .. } => "preparing_editable_derivatives",
        Task::Assemble { .. } => "assembling_sequence",
        Task::FootageAnalyze { .. } => "analyzing_footage",
        Task::Export { .. } => "exporting_native_media",
    }
}
fn guarded(work: impl FnOnce() -> Result<JobOutput>) -> Completion {
    match catch_unwind(AssertUnwindSafe(work)) {
        Ok(Ok(output)) => Completion::Succeeded(output),
        Ok(Err(message)) => Completion::Failed(message),
        Err(_) => Completion::Failed("Preparation worker panicked; no native changes were published".into()),
    }
}
impl JobManager {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn start(&self, s: &Session, owner: Owner, task: Task) -> Result<String> {
        validate_owner(s, &owner)?;
        let output_dir = match &task {
            Task::Export { context, .. } => Some(context.output_dir.clone()),
            Task::Map { output_dir, .. }
            | Task::Derivatives { output_dir, .. }
            | Task::HumanSelections { output_dir, .. }
            | Task::LectureSceneExperiment { output_dir, .. }
            | Task::FootageAnalyze { output_dir, .. } => Some(output_dir.clone()),
            _ => None,
        };
        let label = stage(&task).to_owned();
        let captured = WorkerSession::capture(s);
        let progress = Arc::new(Mutex::new(None));
        let worker_progress = progress.clone();
        self.spawn_progress(owner, label, output_dir, progress, move |cancel| {
            let mut session = captured.session();
            match task {
                Task::MediaFile { path } => graph_content::read_media(&session, &path, &cancel).map(JobOutput::Media),
                Task::SuppliedArtifact { path, contract, dependencies } => {
                    let mut artifact = super::graph_artifacts::load(&session, &path, &contract, &dependencies, &cancel)?;
                    artifact["summary"] = Value::String(format!("Validated supplied {contract}; explicit human review required"));
                    Ok(JobOutput::Artifact(artifact))
                }
                Task::ReviewArtifact { artifact, decision } => {
                    let mut reviewed = super::graph_artifacts::review(&artifact, &decision, &cancel)?;
                    reviewed["summary"] = Value::String("Explicit human artifact approval verified against current file and dependency bytes".into());
                    Ok(JobOutput::Artifact(reviewed))
                }
                Task::ScenePlan { reviewed, binding } => {
                    let mut proposal = super::graph_artifacts::scene_proposal(&mut session, &reviewed, &binding, &cancel)?;
                    proposal["summary"] = Value::String("Native scene preview validated; explicit review and Apply required".into());
                    Ok(JobOutput::Artifact(proposal))
                }
                Task::ExportPlan { binding, settings } => {
                    super::graph_export::plan_with_cancel(&session, &binding, &settings, &cancel).map(JobOutput::Artifact)
                }
                Task::SoundLevel { binding, settings } => super::graph_sound::plan(&session, &binding, &settings, &cancel).map(JobOutput::Artifact),
                Task::EditCheck { binding, settings } => super::graph_check::plan(&session, &binding, &settings, &cancel).map(JobOutput::Artifact),
                Task::LayoutReview { binding, footage_log, settings } => {
                    super::graph_layout_review::plan(&session, &binding, footage_log.as_ref(), &settings, &cancel).map(JobOutput::Artifact)
                }
                Task::MulticamSwitch { binding, settings, step } => {
                    super::graph_multicam::plan_switch(&session, &binding, &settings, &step, &cancel).map(JobOutput::Artifact)
                }
                Task::SubjectCutout { binding, settings, root, environment } => {
                    super::graph_picture::prepare_cutout(&session, &binding, &settings, &root, &environment, &cancel).map(JobOutput::Artifact)
                }
                Task::Map { binding, settings, output_dir } => {
                    super::graph_map::prepare(&mut session, &binding, &settings, &output_dir, &cancel).map(JobOutput::Artifact)
                }
                Task::HumanSelections { binding, decision, output_dir } => {
                    super::graph_derivative_forms::decide(&session, &binding, &decision, &output_dir, &cancel).map(JobOutput::Artifact)
                }
                Task::ReviewDerivatives { collection, decision } => super::graph_derivatives::review(&collection, &decision, &cancel).map(JobOutput::Artifact),
                Task::LectureSelections { path, transcript } => super::graph_derivatives::load_selections(&path, &transcript, &cancel).map(JobOutput::Artifact),
                Task::Derivatives { binding, selections, kind, settings, output_dir, environment } => {
                    super::graph_derivatives::prepare(&session, &binding, &selections, kind, &settings, &output_dir, &environment, &cancel)
                        .map(JobOutput::Artifact)
                }
                Task::LectureScenes { binding, reviewed, scene_role, settings } => {
                    let proposal = match scene_role {
                        Some(role) => super::graph_lecture::plan_navigation(&mut session, &binding, &reviewed, &role, &cancel),
                        None => super::graph_lecture::plan_with_settings(&mut session, &binding, &reviewed, &settings, &cancel),
                    };
                    proposal.map(JobOutput::Artifact)
                }
                Task::LectureSceneExperiment { binding, reviewed, settings, scene_id, role, output_dir } => {
                    super::graph_lecture_experiment::prepare(&mut session, &binding, &reviewed, &settings, &scene_id, role.as_deref(), &output_dir, &cancel)
                        .map(JobOutput::Artifact)
                }
                Task::Assemble { binding, paper_edit, sync_map, media, settings, identity } => {
                    super::graph_assemble::plan(&session, &binding, paper_edit.as_ref(), sync_map.as_ref(), media.as_ref(), &settings, &identity, &cancel)
                        .map(JobOutput::Artifact)
                }
                Task::FootageAnalyze { footage_log, settings, output_dir, environment } => {
                    super::footage_analyze::run(&environment, &footage_log, &settings, &output_dir, &cancel).map(JobOutput::Artifact)
                }
                Task::Export { proposal, context } => super::graph_export::run(&mut session, &proposal, &context, cancel, &|fraction, status| {
                    if fraction.is_finite() {
                        *worker_progress.lock().unwrap_or_else(PoisonError::into_inner) = Some((fraction.clamp(0.0, 1.0), status.chars().take(1024).collect()));
                    }
                })
                .map(JobOutput::Artifact),
                Task::NativeContent { proposal } => {
                    if cancel.load(Ordering::Acquire) {
                        return Err("Preparation cancelled".into());
                    }
                    if session.path.is_none() {
                        return Err("Native candidate requires its captured saved-project path".into());
                    }
                    let result = if proposal["kind"] == "lecture-scenes" {
                        super::graph_lecture::apply_candidate(&mut session, &proposal, &cancel)?
                    } else if proposal["kind"] == "assemble-sequence" {
                        super::graph_assemble::apply(&mut session, &proposal, &cancel)?
                    } else if proposal["kind"] == "multicam_build" {
                        super::graph_multicam::apply_build(&mut session, &proposal)?
                    } else if proposal["kind"] == "media_import" {
                        super::graph_media::apply(&mut session, &proposal)?
                    } else if proposal["kind"].as_str().is_some_and(|k| k.starts_with("picture_")) {
                        super::graph_picture::apply(&mut session, &proposal)?
                    } else if proposal["kind"] == "multicam_switch" {
                        super::graph_multicam::apply_switch(&mut session, &proposal)?
                    } else if proposal["kind"] == "import-scenes" {
                        super::graph_artifacts::apply_scene_candidate(&mut session, &proposal, &cancel)?
                    } else {
                        return Err("Unknown native proposal kind".into());
                    };
                    if cancel.load(Ordering::Acquire) {
                        return Err("Preparation cancelled".into());
                    }
                    Ok(JobOutput::Candidate { project: Box::new((*session.project).clone()), state: Box::new(session.state.clone()), result })
                }
            }
        })
    }
    /// Work with no native project (drop-folder analysis, tool install): the same slots and
    /// owner-matched poll, cancel and take as preparation. Only fixed in-crate work reaches it.
    pub(crate) fn start_detached(
        &self,
        owner: Owner,
        stage: &str,
        output_dir: Option<PathBuf>,
        work: impl FnOnce(Arc<AtomicBool>) -> Result<JobOutput> + Send + 'static,
    ) -> Result<String> {
        self.spawn_progress(owner, stage.into(), output_dir, Arc::new(Mutex::new(None)), work)
    }
    #[cfg(test)]
    fn spawn(
        &self,
        owner: Owner,
        stage: String,
        output_dir: Option<PathBuf>,
        work: impl FnOnce(Arc<AtomicBool>) -> Result<JobOutput> + Send + 'static,
    ) -> Result<String> {
        self.spawn_progress(owner, stage, output_dir, Arc::new(Mutex::new(None)), work)
    }
    fn spawn_progress(
        &self,
        owner: Owner,
        stage: String,
        output_dir: Option<PathBuf>,
        progress: Arc<Mutex<Option<(f64, String)>>>,
        work: impl FnOnce(Arc<AtomicBool>) -> Result<JobOutput> + Send + 'static,
    ) -> Result<String> {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if inner.entries.len() >= MAX_ENTRIES {
            return Err("Preparation job table is full; consume completed jobs first".into());
        }
        if inner.entries.values().any(|e| e.owner == owner) {
            return Err("This preparation attempt already has a job".into());
        }
        if output_dir.as_ref().is_some_and(|path| inner.entries.values().any(|e| e.output_dir.as_ref() == Some(path))) {
            return Err("Output folder is already reserved by another preparation attempt".into());
        }
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        let number = NEXT_ID.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1)).map_err(|_| "Preparation job IDs exhausted")?;
        let id = format!("graph-job-{}-{}", std::process::id(), number);
        let cancel = Arc::new(AtomicBool::new(false));
        let entry = Entry {
            seq: number,
            queued: Some(Box::new(work)),
            owner,
            stage,
            cancel,
            active: false,
            completion: None,
            output_dir,
            discard_when_done: false,
            progress,
        };
        inner.entries.insert(id.clone(), entry);
        launch(&self.inner, &mut inner, self.max_active);
        Ok(id)
    }
    /// Read-only status. A missing ID includes jobs lost across a process restart.
    pub fn poll(&self, id: &str, owner: &Owner) -> Result<Option<JobStatus>> {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(entry) = inner.entries.get(id) else { return Ok(None) };
        if &entry.owner != owner {
            return Err("Preparation job owner/attempt mismatch".into());
        }
        let state = match &entry.completion {
            Some(Completion::Succeeded(_)) => State::Succeeded,
            Some(Completion::Failed(_)) => State::Failed,
            Some(Completion::Cancelled) => State::Cancelled,
            None if entry.cancel.load(Ordering::Acquire) => State::Cancelling,
            None => State::Running, // ponytail: queued reports Running (stage "queued") so every in-flight check holds
        };
        let progress = entry.progress.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let stage = if entry.queued.is_some() {
            "queued".into()
        } else if entry.active {
            progress.as_ref().map(|(_, stage)| stage.clone()).filter(|s| !s.is_empty()).unwrap_or_else(|| entry.stage.clone())
        } else {
            match state {
                State::Succeeded => "completed",
                State::Failed => "failed",
                State::Cancelled => "cancelled",
                _ => "waiting",
            }
            .into()
        };
        Ok(Some(JobStatus { job_id: id.into(), owner: entry.owner.clone(), state, stage, progress: progress.map(|(fraction, _)| fraction) }))
    }
    /// Consume a terminal completion once. A wrong owner cannot remove it.
    pub fn take(&self, id: &str, owner: &Owner) -> Result<Option<Completion>> {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(entry) = inner.entries.get(id) else { return Ok(None) };
        if &entry.owner != owner {
            return Err("Preparation job owner/attempt mismatch".into());
        }
        if entry.active || entry.queued.is_some() {
            return Ok(None);
        }
        Ok(inner.entries.remove(id).and_then(|e| e.completion))
    }
    /// Abandon an obsolete attempt without leaking a retained output. A live
    /// worker still occupies its slot until exit, then removes its own entry.
    pub fn discard(&self, id: &str, owner: &Owner) -> Result<()> {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(entry) = inner.entries.get_mut(id) else { return Ok(()) };
        if &entry.owner != owner {
            return Err("Preparation job owner/attempt mismatch".into());
        }
        entry.cancel.store(true, Ordering::Release);
        if entry.active {
            entry.discard_when_done = true;
        } else {
            inner.entries.remove(id);
        }
        Ok(())
    }
    /// Cancellation revokes even a completed but unconsumed output. Active workers
    /// retain their concurrency slot until they actually exit.
    pub fn cancel(&self, id: &str, owner: &Owner) -> Result<()> {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(entry) = inner.entries.get_mut(id) else { return Ok(()) };
        if &entry.owner != owner {
            return Err("Preparation job owner/attempt mismatch".into());
        }
        entry.cancel.store(true, Ordering::Release);
        entry.queued = None;
        if !entry.active {
            entry.completion = Some(Completion::Cancelled)
        }
        Ok(())
    }
}
pub fn global() -> &'static JobManager {
    static MANAGER: OnceLock<JobManager> = OnceLock::new();
    MANAGER.get_or_init(JobManager::new)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::mpsc,
        time::{Duration, Instant},
    };
    fn owner(attempt: u64) -> Owner {
        Owner {
            project_path: "/synthetic/test.assembly".into(),
            run_id: "run".into(),
            node_id: "node".into(),
            attempt,
            input_hash: "a".repeat(64),
            graph_revision: 1,
            project_hash: "b".repeat(64),
        }
    }
    fn wait(manager: &JobManager, id: &str, owner: &Owner) {
        let until = Instant::now() + Duration::from_secs(2);
        loop {
            if manager.poll(id, owner).unwrap().is_some_and(|s| !matches!(s.state, State::Running | State::Cancelling)) {
                return;
            }
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    #[test]
    fn worker_panic_becomes_a_consumable_failure() {
        let manager = JobManager::new();
        let own = owner(1);
        let id = manager.spawn(own.clone(), "test".into(), None, |_| panic!("injected worker panic")).unwrap();
        wait(&manager, &id, &own);
        assert!(matches!(manager.take(&id,&own).unwrap(),Some(Completion::Failed(message)) if message.contains("panicked")));
    }
    #[test]
    fn cancelled_workers_keep_slots_until_exit_and_wrong_attempt_cannot_consume() {
        let manager = JobManager { inner: Arc::default(), max_active: 2 };
        let (send1, recv1) = mpsc::channel();
        let (send2, recv2) = mpsc::channel();
        let one = owner(1);
        let two = owner(2);
        let id1 = manager
            .spawn(one.clone(), "blocked".into(), None, move |_| {
                recv1.recv().unwrap();
                Err("released".into())
            })
            .unwrap();
        let id2 = manager
            .spawn(two.clone(), "blocked".into(), None, move |_| {
                recv2.recv().unwrap();
                Err("released".into())
            })
            .unwrap();
        let (ran_send, ran) = mpsc::channel();
        let id3 = manager
            .spawn(owner(3), "excess".into(), None, move |_| {
                ran_send.send(()).unwrap();
                Err("unused".into())
            })
            .unwrap();
        assert_eq!(manager.poll(&id3, &owner(3)).unwrap().unwrap().stage, "queued");
        manager.cancel(&id1, &one).unwrap();
        assert_eq!(manager.poll(&id1, &one).unwrap().unwrap().state, State::Cancelling);
        assert!(manager.take(&id1, &two).is_err());
        assert_eq!(manager.poll(&id3, &owner(3)).unwrap().unwrap().stage, "queued");
        manager.cancel(&id3, &owner(3)).unwrap();
        assert!(matches!(manager.take(&id3, &owner(3)).unwrap(), Some(Completion::Cancelled)));
        send1.send(()).unwrap();
        send2.send(()).unwrap();
        wait(&manager, &id1, &one);
        wait(&manager, &id2, &two);
        assert!(matches!(manager.take(&id1, &one).unwrap(), Some(Completion::Cancelled)));
        assert!(matches!(manager.take(&id2, &two).unwrap(), Some(Completion::Failed(_))));
        assert!(ran.try_recv().is_err(), "a cancelled queued job never runs");
    }
    #[test]
    fn five_jobs_queue_behind_two_slots_and_all_complete() {
        use std::sync::atomic::AtomicUsize;
        let manager = JobManager { inner: Arc::default(), max_active: 2 };
        let live = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let order = Arc::new(Mutex::new(vec![]));
        let ids: Vec<_> = (1..=5)
            .map(|attempt| {
                let (live, peak, order) = (live.clone(), peak.clone(), order.clone());
                let id = manager
                    .spawn(owner(attempt), "stub".into(), None, move |_| {
                        let now = live.fetch_add(1, Ordering::SeqCst) + 1;
                        peak.fetch_max(now, Ordering::SeqCst);
                        order.lock().unwrap().push(attempt);
                        std::thread::sleep(Duration::from_millis(20));
                        live.fetch_sub(1, Ordering::SeqCst);
                        Ok(JobOutput::Artifact(Value::from(attempt)))
                    })
                    .unwrap();
                (id, owner(attempt))
            })
            .collect();
        for (id, own) in &ids {
            wait(&manager, id, own);
            assert!(matches!(manager.take(id, own).unwrap(), Some(Completion::Succeeded(_))));
        }
        assert!(peak.load(Ordering::SeqCst) <= 2);
        assert_eq!(order.lock().unwrap().len(), 5);
    }
    #[test]
    fn env_override_is_clamped() {
        assert_eq!(max_active_from(None), DEFAULT_MAX_ACTIVE);
        assert_eq!(max_active_from(Some("3")), 3);
        assert_eq!(max_active_from(Some("0")), 1);
        assert_eq!(max_active_from(Some("99")), 16);
        assert_eq!(max_active_from(Some("lots")), DEFAULT_MAX_ACTIVE);
    }
}
