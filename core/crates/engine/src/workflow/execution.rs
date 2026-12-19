//! Small local workflow state machine. Native changes remain a host responsibility.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{Read, Write},
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

pub type Result<T> = std::result::Result<T, String>;
pub const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_STEPS: usize = 128;
static TEMP: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct InputRef {
    pub step: String,
    pub output: String,
    pub kind: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Step {
    pub id: String,
    pub capability: String,
    pub capability_version: String,
    pub dependencies: Vec<String>,
    pub inputs: Vec<InputRef>,
    pub outputs: BTreeMap<String, String>,
    pub instructions: Value,
    pub native_apply: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Plan {
    pub project_id: String,
    pub steps: Vec<Step>,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Artifact {
    pub kind: String,
    pub payload: Value,
    pub signature: String,
}
impl Artifact {
    pub fn new(kind: String, payload: Value) -> Result<Self> {
        if !valid_id(&kind) {
            return Err("Invalid artifact kind".into());
        }
        let bytes = serde_json::to_vec(&(&kind, &payload)).map_err(|e| e.to_string())?;
        if bytes.len() > MAX_BYTES {
            return Err("Artifact exceeds size limit".into());
        }
        let signature = format!("{:x}", Sha256::digest(&bytes));
        Ok(Self { kind, payload, signature })
    }
    /// Verifies saved JSON integrity; referenced external bytes need host validation too.
    pub fn verify(&self) -> Result<()> {
        let expected = Self::new(self.kind.clone(), self.payload.clone())?;
        if self.signature != expected.signature {
            return Err("Artifact signature does not match its kind and payload".into());
        }
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum Status {
    Pending,
    Preparing,
    AwaitingReview,
    Applying,
    Succeeded,
    Cancelled,
    Failed,
    Uncertain,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct StepState {
    pub status: Status,
    pub attempt: u64,
    pub results: BTreeMap<String, Artifact>,
    pub message: Option<String>,
}
impl Default for StepState {
    fn default() -> Self {
        Self { status: Status::Pending, attempt: 0, results: BTreeMap::new(), message: None }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Token {
    pub run_id: String,
    pub step_id: String,
    pub attempt: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Run {
    pub version: u32,
    pub run_id: String,
    pub plan: Plan,
    pub states: BTreeMap<String, StepState>,
    pub cancelled: bool,
}
fn valid_id(id: &str) -> bool {
    !id.trim().is_empty() && id.len() <= 256
}
impl Plan {
    pub fn validate(&self) -> Result<()> {
        if !valid_id(&self.project_id) || self.steps.is_empty() || self.steps.len() > MAX_STEPS {
            return Err("Invalid project identity or step count".into());
        }
        let mut ids = BTreeMap::new();
        for step in &self.steps {
            if !valid_id(&step.capability) || !valid_id(&step.capability_version) {
                return Err("Missing capability identity/version".into());
            }
            if !valid_id(&step.id) || ids.insert(step.id.clone(), step).is_some() {
                return Err("Invalid or duplicate step identity".into());
            }
            if step.dependencies.len() > MAX_STEPS || step.inputs.len() > MAX_STEPS || step.outputs.len() > MAX_STEPS {
                return Err("Step exceeds port/dependency limit".into());
            }
            if step.outputs.iter().any(|(name, kind)| !valid_id(name) || !valid_id(kind)) {
                return Err("Invalid output port".into());
            }
        }
        for step in &self.steps {
            let mut seen = BTreeSet::new();
            for dep in &step.dependencies {
                if dep == &step.id || !ids.contains_key(dep) || !seen.insert(dep) {
                    return Err("Unknown, duplicate or self dependency".into());
                }
            }
            for input in &step.inputs {
                let source = ids.get(&input.step).ok_or("Unknown input source")?;
                if !step.dependencies.contains(&input.step) || source.outputs.get(&input.output) != Some(&input.kind) {
                    return Err("Input dependency or port type mismatch".into());
                }
            }
        }
        let mut resolved = BTreeSet::new();
        loop {
            let before = resolved.len();
            for step in &self.steps {
                if step.dependencies.iter().all(|d| resolved.contains(d)) {
                    resolved.insert(step.id.clone());
                }
            }
            if resolved.len() == self.steps.len() {
                return Ok(());
            }
            if resolved.len() == before {
                return Err("Workflow contains a cycle".into());
            }
        }
    }
}
impl Run {
    pub fn new(run_id: String, plan: Plan) -> Result<Self> {
        plan.validate()?;
        if !valid_id(&run_id) {
            return Err("Invalid run identity".into());
        }
        let states = plan.steps.iter().map(|s| (s.id.clone(), StepState::default())).collect();
        Ok(Self { version: 1, run_id, plan, states, cancelled: false })
    }
    pub fn validate(&self, project_id: &str) -> Result<()> {
        self.plan.validate()?;
        if self.version != 1 || self.plan.project_id != project_id || !valid_id(&self.run_id) || self.states.len() != self.plan.steps.len() {
            return Err("Run version, project identity or state mismatch".into());
        }
        if self.states.values().filter(|s| matches!(s.status, Status::Preparing | Status::Applying)).count() > 1 {
            return Err("Multiple active operations in sequential run".into());
        }
        for step in &self.plan.steps {
            let state = self.states.get(&step.id).ok_or("Missing step state")?;
            if state.message.as_ref().is_some_and(|message| message.len() > 4096) {
                return Err("Saved message exceeds limit".into());
            }
            if !matches!(state.status, Status::Pending | Status::Cancelled) && state.attempt == 0 {
                return Err("Active/result state has no attempt identity".into());
            }
            if matches!(state.status, Status::Pending | Status::Preparing | Status::Cancelled) && !state.results.is_empty() {
                return Err("Unprepared state contains results".into());
            }
            if matches!(state.status, Status::Preparing | Status::AwaitingReview | Status::Applying | Status::Uncertain | Status::Succeeded)
                && !step.dependencies.iter().all(|dep| self.states.get(dep).is_some_and(|s| s.status == Status::Succeeded))
            {
                return Err("Step state has unsatisfied dependencies".into());
            }
            for (port, artifact) in &state.results {
                artifact.verify()?;
                if step.outputs.get(port) != Some(&artifact.kind) || !valid_id(&artifact.signature) {
                    return Err("Invalid saved output type/signature".into());
                }
            }
            if matches!(state.status, Status::Succeeded | Status::AwaitingReview | Status::Applying | Status::Uncertain)
                && state.results.len() != step.outputs.len()
            {
                return Err("Incomplete saved result".into());
            }
            if !step.native_apply && matches!(state.status, Status::AwaitingReview | Status::Applying | Status::Uncertain) {
                return Err("Non-native step has native apply state".into());
            }
        }
        Ok(())
    }
    pub fn ready(&self) -> Vec<&Step> {
        if self.cancelled || self.states.values().any(|s| matches!(s.status, Status::Preparing | Status::Applying | Status::Uncertain)) {
            return Vec::new();
        }
        self.plan
            .steps
            .iter()
            .filter(|step| {
                self.states.get(&step.id).is_some_and(|s| s.status == Status::Pending)
                    && step.dependencies.iter().all(|dep| self.states.get(dep).is_some_and(|s| s.status == Status::Succeeded))
            })
            .collect()
    }
    pub fn start(&mut self, step_id: &str) -> Result<Token> {
        if !self.ready().iter().any(|s| s.id == step_id) {
            return Err("Step is not ready".into());
        }
        let state = self.states.get_mut(step_id).ok_or("Unknown step")?;
        state.attempt = state.attempt.checked_add(1).ok_or("Attempt counter exhausted")?;
        state.status = Status::Preparing;
        state.message = None;
        Ok(Token { run_id: self.run_id.clone(), step_id: step_id.into(), attempt: state.attempt })
    }
    fn check(&self, token: &Token, status: Status) -> Result<()> {
        if self.cancelled || token.run_id != self.run_id || !self.states.get(&token.step_id).is_some_and(|s| s.attempt == token.attempt && s.status == status) {
            return Err("Stale, cancelled or unexpected attempt".into());
        }
        Ok(())
    }
    pub fn complete(&mut self, token: &Token, results: BTreeMap<String, Artifact>) -> Result<()> {
        self.check(token, Status::Preparing)?;
        let step = self.plan.steps.iter().find(|s| s.id == token.step_id).ok_or("Unknown step")?;
        if results.len() != step.outputs.len() || results.iter().any(|(port, value)| step.outputs.get(port) != Some(&value.kind) || !valid_id(&value.signature))
        {
            return Err("Output type/signature mismatch".into());
        }
        for artifact in results.values() {
            artifact.verify()?;
        }
        if serde_json::to_vec(&results).map_err(|e| e.to_string())?.len() > MAX_BYTES {
            return Err("Output exceeds size limit".into());
        }
        let state = self.states.get_mut(&token.step_id).ok_or("Unknown step")?;
        state.results = results;
        state.status = if step.native_apply { Status::AwaitingReview } else { Status::Succeeded };
        Ok(())
    }
    pub fn fail(&mut self, token: &Token, message: String) -> Result<()> {
        self.check(token, Status::Preparing)?;
        if message.len() > 4096 {
            return Err("Failure message exceeds limit".into());
        }
        let state = self.states.get_mut(&token.step_id).ok_or("Unknown step")?;
        state.status = Status::Failed;
        state.message = Some(message);
        Ok(())
    }
    /// Host must first obtain fresh native preview and explicit user approval.
    /// This state transition itself grants no command authority.
    pub fn begin_apply(&mut self, token: &Token) -> Result<()> {
        self.check(token, Status::AwaitingReview)?;
        if self.states.values().any(|s| matches!(s.status, Status::Preparing | Status::Applying | Status::Uncertain)) {
            return Err("Another operation needs completion/reconciliation".into());
        }
        self.states.get_mut(&token.step_id).ok_or("Unknown step")?.status = Status::Applying;
        Ok(())
    }
    pub fn finish_apply(&mut self, token: &Token) -> Result<()> {
        self.check(token, Status::Applying)?;
        self.states.get_mut(&token.step_id).ok_or("Unknown step")?.status = Status::Succeeded;
        Ok(())
    }
    /// Explicit host reconciliation only: true means native evidence proves applied.
    /// False returns to review, never directly to replay.
    pub fn reconcile_apply(&mut self, step_id: &str, applied: bool) -> Result<()> {
        let state = self.states.get_mut(step_id).ok_or("Unknown step")?;
        if state.status != Status::Uncertain {
            return Err("Step is not uncertain".into());
        }
        state.status = if applied { Status::Succeeded } else { Status::AwaitingReview };
        state.message = None;
        Ok(())
    }
    pub fn cancel(&mut self) {
        self.cancelled = true;
        for state in self.states.values_mut() {
            state.status = match state.status {
                Status::Applying => Status::Uncertain,
                Status::Preparing | Status::Pending => Status::Cancelled,
                ref other => other.clone(),
            };
        }
    }
    /// Restart clears interrupted preparation, but never replays uncertain native changes.
    pub fn resume(&mut self) {
        self.cancelled = false;
        for state in self.states.values_mut() {
            match state.status {
                Status::Preparing | Status::Cancelled => {
                    state.status = Status::Pending;
                    state.results.clear();
                }
                Status::Applying => {
                    state.status = Status::Uncertain;
                    state.message = Some("Native apply interrupted; reconcile before continuing".into());
                }
                _ => {}
            }
        }
    }
    /// Explicit invalidation/rerun of a node and its dependent closure.
    /// Independent results survive; native results always require fresh preparation/review.
    pub fn rerun(&mut self, step_id: &str) -> Result<Vec<String>> {
        if !self.states.contains_key(step_id) {
            return Err("Unknown step".into());
        }
        if self.states.values().any(|s| matches!(s.status, Status::Applying | Status::Uncertain)) {
            return Err("Reconcile native apply before rerun".into());
        }
        let mut changed = BTreeSet::from([step_id.to_owned()]);
        loop {
            let before = changed.len();
            for step in &self.plan.steps {
                if step.dependencies.iter().any(|d| changed.contains(d)) {
                    changed.insert(step.id.clone());
                }
            }
            if before == changed.len() {
                break;
            }
        }
        for id in &changed {
            let state = self.states.get_mut(id).ok_or("Unknown dependent step")?;
            // The next start receives a new token; pending state already rejects old completions.
            state.status = Status::Pending;
            state.results.clear();
            state.message = Some("Inputs or native state invalidated; fresh preparation/review required".into());
        }
        Ok(changed.into_iter().collect())
    }
    /// Manual deletion/Undo is invalidation, never permission to recreate native content.
    pub fn invalidate_native(&mut self, step_id: &str) -> Result<Vec<String>> {
        if !self.plan.steps.iter().any(|s| s.id == step_id && s.native_apply) {
            return Err("Not a native step".into());
        }
        let changed = self.rerun(step_id)?;
        // Leave deletion awaiting an explicit rerun, rather than in the automatic ready list.
        self.states.get_mut(step_id).ok_or("Unknown step")?.status = Status::Failed;
        Ok(changed)
    }
    pub fn save(&self, path: &Path) -> Result<()> {
        self.validate(&self.plan.project_id)?;
        let bytes = serde_json::to_vec(self).map_err(|e| e.to_string())?;
        if bytes.len() > MAX_BYTES {
            return Err("Workflow journal exceeds size limit".into());
        }
        let parent = path.parent().ok_or("Journal has no parent")?;
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        let temp = path.with_extension(format!("{}-{}.tmp", std::process::id(), TEMP.fetch_add(1, Ordering::Relaxed)));
        let result = (|| -> std::io::Result<()> {
            let mut file = fs::OpenOptions::new().write(true).create_new(true).open(&temp)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            fs::rename(&temp, path)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        result.map_err(|e| format!("Cannot save workflow journal: {e}"))
    }
    pub fn load(path: &Path, project_id: &str) -> Result<Self> {
        let file = fs::File::open(path).map_err(|e| e.to_string())?;
        let mut bytes = Vec::new();
        file.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        if bytes.len() > MAX_BYTES {
            return Err("Workflow journal exceeds size limit".into());
        }
        let mut run: Self = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        run.validate(project_id)?;
        run.resume();
        Ok(run)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn step(id: &str, deps: &[&str], native: bool) -> Step {
        Step {
            id: id.into(),
            capability: "test.prepare".into(),
            capability_version: "1".into(),
            dependencies: deps.iter().map(|v| (*v).into()).collect(),
            inputs: vec![],
            outputs: BTreeMap::from([("out".into(), "text".into())]),
            instructions: Value::Null,
            native_apply: native,
        }
    }
    fn run() -> Run {
        Run::new(
            "run-1".into(),
            Plan {
                project_id: "project-1".into(),
                steps: vec![step("source", &[], false), step("left", &["source"], true), step("right", &["source"], false)],
            },
        )
        .unwrap()
    }
    fn results() -> BTreeMap<String, Artifact> {
        BTreeMap::from([("out".into(), Artifact::new("text".into(), Value::String("saved".into())).unwrap())])
    }
    fn done(run: &mut Run, id: &str) -> Token {
        let t = run.start(id).unwrap();
        run.complete(&t, results()).unwrap();
        t
    }
    #[test]
    fn rejects_cycles_and_bad_port_types() {
        let mut r = run();
        r.plan.steps[0].dependencies.push("left".into());
        assert!(r.plan.validate().is_err());
        let mut r = run();
        r.plan.steps[1].inputs.push(InputRef { step: "source".into(), output: "out".into(), kind: "image".into() });
        assert!(r.plan.validate().is_err());
        r.plan.steps[1].inputs[0].kind = "text".into();
        assert!(r.plan.validate().is_ok());
    }
    #[test]
    fn branch_rerun_preserves_independent_results_and_needs_review() {
        let mut r = run();
        done(&mut r, "source");
        done(&mut r, "right");
        let t = done(&mut r, "left");
        r.begin_apply(&t).unwrap();
        r.finish_apply(&t).unwrap();
        assert_eq!(r.rerun("left").unwrap(), vec!["left"]);
        assert_eq!(r.states["right"].status, Status::Succeeded);
        let t = done(&mut r, "left");
        assert_eq!(r.states["left"].status, Status::AwaitingReview);
        assert!(r.finish_apply(&t).is_err());
    }
    #[test]
    fn interrupted_preparation_retries_with_new_token() {
        let mut r = run();
        let old = r.start("source").unwrap();
        r.resume();
        assert_eq!(r.states["source"].status, Status::Pending);
        let fresh = r.start("source").unwrap();
        assert!(r.complete(&old, results()).is_err());
        r.complete(&fresh, results()).unwrap();
    }
    #[test]
    fn unknown_dependency_and_wrong_results_fail_before_publication() {
        let mut r = run();
        r.plan.steps[1].dependencies.push("missing".into());
        assert!(r.plan.validate().is_err());
        let mut r = run();
        let t = r.start("source").unwrap();
        let mut wrong = results();
        wrong.get_mut("out").unwrap().kind = "image".into();
        assert!(r.complete(&t, wrong).is_err());
        assert!(r.states["source"].results.is_empty());
    }
    #[test]
    fn cancellation_and_old_tokens_cannot_publish() {
        let mut r = run();
        let old = r.start("source").unwrap();
        r.cancel();
        assert!(r.complete(&old, results()).is_err());
        r.resume();
        let fresh = r.start("source").unwrap();
        assert_ne!(old.attempt, fresh.attempt);
        assert!(r.complete(&old, results()).is_err());
        r.complete(&fresh, results()).unwrap();
    }
    #[test]
    fn interrupted_apply_requires_explicit_reconciliation() {
        let mut r = run();
        done(&mut r, "source");
        let t = done(&mut r, "left");
        r.begin_apply(&t).unwrap();
        r.resume();
        assert_eq!(r.states["left"].status, Status::Uncertain);
        assert!(r.ready().is_empty());
        assert!(r.rerun("left").is_err());
        r.reconcile_apply("left", false).unwrap();
        assert_eq!(r.states["left"].status, Status::AwaitingReview);
    }
    #[test]
    fn manual_deletion_never_automatically_recreates() {
        let mut r = run();
        done(&mut r, "source");
        let t = done(&mut r, "left");
        r.begin_apply(&t).unwrap();
        r.finish_apply(&t).unwrap();
        r.invalidate_native("left").unwrap();
        assert!(!r.ready().iter().any(|s| s.id == "left"));
        assert_eq!(r.states["source"].status, Status::Succeeded);
    }
    #[test]
    fn tampered_payload_is_rejected_and_cannot_replace_checkpoint() {
        let mut r = run();
        let token = r.start("source").unwrap();
        let mut corrupt = results();
        corrupt.get_mut("out").unwrap().payload = Value::String("changed".into());
        assert!(r.complete(&token, corrupt).is_err());
        r.complete(&token, results()).unwrap();
        let path = std::env::temp_dir().join(format!("workflow-integrity-{}-{}.json", std::process::id(), TEMP.fetch_add(1, Ordering::Relaxed)));
        r.save(&path).unwrap();
        let before = fs::read(&path).unwrap();
        r.states.get_mut("source").unwrap().results.get_mut("out").unwrap().payload = Value::String("tampered".into());
        assert!(r.save(&path).is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
        // Parsing a manually damaged journal also rejects the mismatched signature.
        fs::write(&path, serde_json::to_vec(&r).unwrap()).unwrap();
        assert!(Run::load(&path, "project-1").is_err());
        fs::remove_file(path).unwrap();
    }
    #[test]
    fn rejects_overlapping_workers_and_oversized_saved_messages() {
        let mut r = run();
        done(&mut r, "source");
        for id in ["left", "right"] {
            let state = r.states.get_mut(id).unwrap();
            state.status = Status::Preparing;
            state.attempt = 1;
        }
        assert!(r.validate("project-1").is_err());
        let mut r = run();
        r.states.get_mut("source").unwrap().message = Some("x".repeat(4097));
        assert!(r.validate("project-1").is_err());
    }
    #[test]
    fn journal_reopens_valid_results_and_rejects_other_project() {
        let mut r = run();
        done(&mut r, "source");
        let t = done(&mut r, "left");
        r.begin_apply(&t).unwrap();
        let path = std::env::temp_dir().join(format!("workflow-execution-{}-{}.json", std::process::id(), TEMP.fetch_add(1, Ordering::Relaxed)));
        r.save(&path).unwrap();
        let reopened = Run::load(&path, "project-1").unwrap();
        assert_eq!(reopened.states["source"].results, results());
        assert_eq!(reopened.states["left"].status, Status::Uncertain);
        assert!(Run::load(&path, "other").is_err());
        let before = fs::read(&path).unwrap();
        r.plan.project_id = String::new();
        assert!(r.save(&path).is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
        fs::remove_file(path).unwrap();
    }
}
