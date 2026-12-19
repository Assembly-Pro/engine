//! Drop-folder footage analysis (apps/editor/docs/new-workflow-start-spec-20261031.md, path 3).
//! Runs the footage-log helper (see `helper_dir`) as a background graph job: tool install
//! only on an explicit request, analysis offline (`HF_HUB_OFFLINE=1`), progress read from the
//! helper's JSONL. Originals are only read; outputs live under the per-user data folder, never
//! beside the footage. The `footage.log` node reads finished outputs and never reruns analysis.
//! Every finished analysis carries `manifest.json` (written by the helper); a dropped folder is matched
//! against all of them by file fingerprints, so a moved or renamed folder still finds its analysis.
use super::graph_jobs::{self, Completion, JobOutput, Owner, State};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    collections::HashSet,
    fs,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant, UNIX_EPOCH},
};

pub type Result<T> = std::result::Result<T, String>;
/// Analysis of 93 minutes of footage took about 15 minutes on an Apple Silicon Mac.
pub const ANALYSIS_TIMEOUT: Duration = Duration::from_secs(2 * 60 * 60);
/// The install downloads about 6 GB.
pub const INSTALL_TIMEOUT: Duration = Duration::from_secs(2 * 60 * 60);
const CHECK_TIMEOUT: Duration = Duration::from_secs(30);
/// Helper stderr carries library and ffmpeg output; past this the job stops instead of filling the disk.
const MAX_LOG_BYTES: u64 = 256 * 1024 * 1024;
const MAX_READ_BYTES: u64 = 16 * 1024 * 1024;
const PROGRESS: &str = "progress.jsonl";
const MANIFEST: &str = "manifest.json";
const CHUNK: u64 = 1 << 20;
pub const STAGES: [&str; 13] =
    ["transcribe", "sync", "describe", "pauses", "fillers", "laughter", "energy", "text", "people", "search", "faces", "beats", "log"];

/// Trusted host configuration only; never taken from a request.
#[derive(Clone, Debug)]
pub struct Environment {
    pub helper_dir: PathBuf,
    pub venv: PathBuf,
    /// Interpreter for `analyze.py --check` (stdlib only), before the venv exists.
    pub system_python: PathBuf,
    pub data_root: PathBuf,
}
impl Environment {
    /// The analysis helper (`analyze.py`) is part of the Assembly Pro app, not the open engine: say so up front
    /// instead of starting a job that can only fail in its log.
    pub fn require_helper(&self) -> Result<()> {
        if self.helper_dir.join("analyze.py").is_file() {
            return Ok(());
        }
        Err(format!(
            "the footage analysis helper is not installed (no analyze.py in {}); it comes with the Assembly Pro app. Without it: import a transcript with transcript.import, and use footage.log / qc for the rest",
            self.helper_dir.display()
        ))
    }
    pub fn configured() -> Result<Self> {
        let var = |key: &str| std::env::var_os(key).filter(|v| !v.is_empty()).map(PathBuf::from);
        Ok(Self {
            helper_dir: helper_dir(var("APPA_FOOTAGE_LOG_HELPER_DIR"), std::env::current_exe().ok().as_deref(), checkout_or_user_helper_dir()),
            venv: match var("APPA_FOOTAGE_LOG_VENV") {
                Some(v) => v,
                None => crate::autosave::assembly_pro_dir().ok_or("No per-user Assembly Pro folder is available")?.join("helpers/footage-log/venv"),
            },
            system_python: PathBuf::from(if cfg!(windows) { "python" } else { "python3" }),
            data_root: crate::autosave::default_data_dir().ok_or("No per-user data folder is available")?.join("footage-analysis"),
        })
    }
    /// The venv's interpreter (`Scripts\python.exe` on Windows).
    pub(super) fn venv_python(&self) -> PathBuf {
        self.venv.join(if cfg!(windows) { "Scripts/python.exe" } else { "bin/python" })
    }
    pub(super) fn command(&self, program: &Path) -> Command {
        let mut command = Command::new(program);
        // ponytail: a Finder-launched app has PATH=/usr/bin:/bin, so add Homebrew's ffmpeg and uv; bundle them when APPA ships.
        // On Windows, winget and the uv installer change the user PATH only for programs started later: add their folders.
        let path = std::env::var_os("PATH").unwrap_or_default();
        let var = |key: &str| std::env::var_os(key).filter(|v| !v.is_empty()).map(PathBuf::from);
        let extra = tool_dirs(cfg!(windows), var("LOCALAPPDATA"), var("ProgramFiles"), var("USERPROFILE"));
        let dirs = extra.into_iter().chain(std::env::split_paths(&path));
        command
            .env("PATH", std::env::join_paths(dirs).unwrap_or(path))
            .env("APPA_FOOTAGE_LOG_VENV", &self.venv)
            .env("HF_HUB_DISABLE_TELEMETRY", "1")
            .stdin(Stdio::null());
        if cfg!(windows) {
            // Python's default text encoding on Windows is the ANSI code page; the helper's files are UTF-8.
            command.env("PYTHONUTF8", "1");
        }
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        no_console(&mut command);
        command
    }
}

/// Where the helper scripts live: `APPA_FOOTAGE_LOG_HELPER_DIR`, else a copy installed next to the app
/// (`<exe dir>/helpers/footage-log` on Windows, `<App>.app/Contents/Resources/helpers/footage-log` on macOS), else the
/// monorepo checkout the engine was built from (dev builds). A folder counts only when it holds `analyze.py`.
/// The last fallback: the private monorepo checkout the engine was built from (dev builds), when it holds the helper;
/// otherwise (the public engine tree has no helper) the per-user `Assembly Pro/helpers/footage-log` folder.
fn checkout_or_user_helper_dir() -> PathBuf {
    let checkout = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../../helpers/footage-log");
    if !crate::PUBLIC_BUILD && checkout.join("analyze.py").is_file() {
        return checkout;
    }
    // a public build never falls back to its build folder (no per-user folder: one where no helper is)
    let none = if crate::PUBLIC_BUILD { PathBuf::from("/nonexistent/helpers/footage-log") } else { checkout };
    crate::autosave::assembly_pro_dir().map(|d| d.join("helpers/footage-log")).unwrap_or(none)
}
fn helper_dir(var: Option<PathBuf>, exe: Option<&Path>, dev: PathBuf) -> PathBuf {
    if let Some(dir) = var {
        return dir;
    }
    let exe_dir = exe.and_then(Path::parent);
    let mut installed = exe_dir.into_iter().flat_map(|d| [d.join("helpers/footage-log"), d.join("../Resources/helpers/footage-log")]);
    installed.find(|d| d.join("analyze.py").is_file()).unwrap_or(dev)
}

/// Extra PATH folders for ffmpeg and uv: Homebrew on macOS; winget's links and uv's `~\.local\bin` on Windows.
fn tool_dirs(windows: bool, local_app_data: Option<PathBuf>, program_files: Option<PathBuf>, profile: Option<PathBuf>) -> Vec<PathBuf> {
    if !windows {
        return ["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from).into();
    }
    [
        local_app_data.map(|d| d.join("Microsoft").join("WinGet").join("Links")),
        program_files.map(|d| d.join("WinGet").join("Links")),
        profile.map(|d| d.join(".local").join("bin")),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// The installer for this OS: `install.ps1` through Windows PowerShell, `install.sh` through bash.
fn installer(windows: bool, helper_dir: &Path) -> (PathBuf, Vec<std::ffi::OsString>) {
    if windows {
        let args = ["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"].map(std::ffi::OsString::from);
        (PathBuf::from("powershell"), args.into_iter().chain([helper_dir.join("install.ps1").into_os_string()]).collect())
    } else {
        (PathBuf::from("/bin/bash"), vec![helper_dir.join("install.sh").into_os_string()])
    }
}

/// The Windows release app has no console: stop each console child (python, taskkill) from opening one.
fn no_console(command: &mut Command) {
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(command, 0x0800_0000); // CREATE_NO_WINDOW
    #[cfg(not(windows))]
    let _ = command;
}

fn kill(child: &mut std::process::Child) {
    // The helper starts ffmpeg and confirm.py; stop the whole process group, not just Python.
    #[cfg(unix)]
    let _ = Command::new("kill").arg("-KILL").arg(format!("-{}", child.id())).stderr(Stdio::null()).status();
    #[cfg(windows)]
    {
        let mut taskkill = Command::new("taskkill");
        taskkill.args(["/T", "/F", "/PID", &child.id().to_string()]).stdout(Stdio::null()).stderr(Stdio::null());
        no_console(&mut taskkill);
        let _ = taskkill.status();
    }
    let _ = child.kill();
    let _ = child.wait();
}
/// Wait for the helper with cancel, timeout and log-size limits. Returns the exit code.
pub(super) fn supervise(mut command: Command, logs: &[&Path], timeout: Duration, cancel: &AtomicBool, what: &str) -> Result<i32> {
    let mut child = command.spawn().map_err(|e| format!("Cannot start the {what}: {e}"))?;
    let began = Instant::now();
    loop {
        let oversized = logs.iter().any(|path| fs::metadata(path).is_ok_and(|m| m.len() > MAX_LOG_BYTES));
        if cancel.load(Ordering::Acquire) || began.elapsed() > timeout || oversized {
            kill(&mut child);
            return Err(if cancel.load(Ordering::Acquire) {
                format!("{what} cancelled")
            } else if oversized {
                format!("{what} stopped: its log exceeded 256 MB")
            } else {
                format!("{what} timed out after {} minutes", timeout.as_secs() / 60)
            });
        }
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status.code().unwrap_or(-1)),
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => {
                kill(&mut child);
                return Err(e.to_string());
            }
        }
    }
}
fn read_bounded(path: &Path) -> Result<String> {
    let mut bytes = Vec::new();
    fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?.take(MAX_READ_BYTES + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_READ_BYTES {
        return Err(format!("{} exceeds 16 MB", path.display()));
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// The latest progress line per stage plus the last line overall. Lines that are not JSON objects are skipped.
pub fn progress(jsonl: &str) -> Value {
    let mut stages = serde_json::Map::new();
    let mut last = Value::Null;
    for line in jsonl.lines() {
        let Ok(event) = serde_json::from_str::<Value>(line) else { continue };
        let Some(stage) = event["stage"].as_str() else { continue };
        if STAGES.contains(&stage) {
            stages.insert(stage.into(), json!({"message":event["message"],"done":event["done"],"total":event["total"],"unit":event["unit"]}));
        }
        last = event;
    }
    json!({"stages":stages,"last":last})
}

/// `analyze.py --check`: readiness, what is missing and the remaining download size.
pub fn check(env: &Environment) -> Result<Value> {
    fs::create_dir_all(&env.data_root).map_err(|e| e.to_string())?;
    let out = env.data_root.join("check.json");
    // Windows often has no system Python before the install (uv brings its own): use the venv's once it exists, and
    // report "not installed" instead of an error when there is no interpreter at all.
    let venv_ready = cfg!(windows) && env.venv_python().is_file();
    let python = if venv_ready { env.venv_python() } else { env.system_python.clone() };
    let mut command = env.command(&python);
    command.arg("-I").arg(env.helper_dir.join("analyze.py")).arg("--check").stderr(Stdio::null());
    command.stdout(fs::File::create(&out).map_err(|e| e.to_string())?);
    let code = match supervise(command, &[&out], CHECK_TIMEOUT, &AtomicBool::new(false), "analysis tools check") {
        Err(e) if cfg!(windows) && e.starts_with("Cannot start") => return Ok(no_python()),
        other => other?,
    };
    let value: Value = match serde_json::from_str(&read_bounded(&out)?) {
        Ok(value) => value,
        // The Microsoft Store "python" stub starts, prints nothing and exits 9009.
        Err(_) if cfg!(windows) && !venv_ready => return Ok(no_python()),
        Err(_) => return Err(format!("Analysis tools check failed (exit {code})")),
    };
    if !value["ready"].is_boolean() {
        return Err("Analysis tools check returned no readiness".into());
    }
    Ok(value)
}

/// `--check`'s answer when no Python can start (a Windows PC before the install): nothing is installed yet; the
/// installer prints the download size before anything moves.
fn no_python() -> Value {
    json!({"ready":false,"apple_silicon":false,"backend":"portable","ffmpeg":null,"venv":{"installed":false},"models":[],"install_bytes":null,
        "missing":["Python tools"],"message":"Missing: Python tools. Install analysis tools (the installer shows the download size first)"})
}

/// Explicit one-time install (`install.sh` on macOS, `install.ps1` on Windows), streaming its output to `install.log`.
pub fn install(env: &Environment, cancel: &AtomicBool) -> Result<Value> {
    fs::create_dir_all(&env.data_root).map_err(|e| e.to_string())?;
    let log = env.data_root.join("install.log");
    let file = fs::File::create(&log).map_err(|e| e.to_string())?;
    let (program, args) = installer(cfg!(windows), &env.helper_dir);
    let mut command = env.command(&program);
    command.args(args).stderr(file.try_clone().map_err(|e| e.to_string())?).stdout(file);
    let code = supervise(command, &[&log], INSTALL_TIMEOUT, cancel, "Install")?;
    if code != 0 {
        let tail = read_bounded(&log).ok().and_then(|text| text.lines().rev().find(|l| !l.trim().is_empty()).map(str::to_owned));
        return Err(format!("Install failed (exit {code}){}", tail.map(|t| format!(": {t}")).unwrap_or_default()));
    }
    check(env)
}

/// Run `analyze.py <folder> <work_dir>` with the venv interpreter. A rerun on the same
/// work folder redoes only unfinished or changed pieces (the helper diffs against its manifest);
/// `fresh` discards every earlier output first; `quick` runs only transcribe + sync with explicit partial coverage.
pub fn analyze(env: &Environment, folder: &Path, work_dir: &Path, fresh: bool, quick: bool, cancel: &AtomicBool) -> Result<Value> {
    validate_work_dir(folder, work_dir)?;
    fs::create_dir_all(work_dir).map_err(|e| e.to_string())?;
    let progress_path = work_dir.join(PROGRESS);
    let log = work_dir.join("analysis.log");
    let python = env.venv_python();
    if !python.is_file() {
        return Err("Analysis tools are not installed. Install them first; nothing was downloaded.".into());
    }
    let mut command = env.command(&python);
    command
        .arg(env.helper_dir.join("analyze.py"))
        .arg(folder)
        .arg(work_dir)
        .args(fresh.then_some("--fresh"))
        .args(quick.then_some("--quick"))
        .env("HF_HUB_OFFLINE", "1")
        .stdout(fs::File::create(&progress_path).map_err(|e| e.to_string())?)
        .stderr(fs::File::create(&log).map_err(|e| e.to_string())?);
    let code = supervise(command, &[&progress_path, &log], ANALYSIS_TIMEOUT, cancel, "Analysis")?;
    let last = progress(&read_bounded(&progress_path)?)["last"].clone();
    match code {
        0 if last["stage"] == "complete" => Ok(json!({"folder":folder,"analysis_dir":work_dir,"outputs":last["outputs"]})),
        2 => Err(format!("Analysis tools are not installed. {}", last["message"].as_str().unwrap_or("Install them first."))),
        _ => Err(last["message"]
            .as_str()
            .filter(|_| last["stage"] == "error")
            .map(str::to_owned)
            .unwrap_or_else(|| format!("Analysis failed (exit {code}); see {}", log.display()))),
    }
}

fn validate_plugins(value: &Value) -> Result<()> {
    let plugins = value.as_array().filter(|p| !p.is_empty()).ok_or("Select one or more analysis plug-ins")?;
    let mut seen = HashSet::new();
    if plugins.len() > super::footage_analyze::PLUGINS.len()
        || plugins.iter().any(|p| p.as_str().is_none_or(|p| !super::footage_analyze::PLUGINS.contains(&p) || !seen.insert(p)))
    {
        return Err("Choose only supported analysis plug-ins".into());
    }
    Ok(())
}

/// Explicit selection uses the same helper, job manager and progress envelope as the legacy full pass.
fn analyze_selected(env: &Environment, folder: &Path, work_dir: &Path, settings: &Value, cancel: &AtomicBool) -> Result<Value> {
    validate_plugins(&settings["plugins"])?;
    validate_work_dir(folder, work_dir)?;
    fs::create_dir_all(work_dir).map_err(|e| e.to_string())?;
    let python = env.venv_python();
    if !python.is_file() {
        return Err("Analysis tools are not installed. Install them first; nothing was downloaded.".into());
    }
    let request = work_dir.join("selected-request.json");
    fs::write(
        &request,
        serde_json::to_vec_pretty(&json!({
            "footage":folder,"work":work_dir,"plugins":settings["plugins"],"fresh":settings["fresh"] == true,
            "force":settings["force"] == true
        }))
        .map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    let (progress_path, log) = (work_dir.join(PROGRESS), work_dir.join("analysis.log"));
    let mut command = env.command(&python);
    command
        .arg(env.helper_dir.join("analyze.py"))
        .arg("--scoped")
        .arg(&request)
        .env("HF_HUB_OFFLINE", "1")
        .stdout(fs::File::create(&progress_path).map_err(|e| e.to_string())?)
        .stderr(fs::File::create(&log).map_err(|e| e.to_string())?);
    let code = supervise(command, &[&progress_path, &log], ANALYSIS_TIMEOUT, cancel, "Analysis")?;
    let last = progress(&read_bounded(&progress_path)?)["last"].clone();
    if code != 0 || last["stage"] != "complete" {
        return Err(last["message"]
            .as_str()
            .filter(|_| last["stage"] == "error")
            .map(str::to_owned)
            .unwrap_or_else(|| format!("Analysis failed (exit {code}); see {}", log.display())));
    }
    Ok(json!({"folder":folder,"analysis_dir":work_dir,"outputs":last["outputs"]}))
}

/// Read-only, bounded file-list recommendation. No probes, helper execution, model work or guessed estimates.
pub fn recommend(folder: &Path) -> Result<Value> {
    let names = inputs(folder)?;
    let video = |name: &str| [".mov", ".mp4"].iter().any(|e| name.to_ascii_lowercase().ends_with(e));
    let (has_video, has_audio) = (names.iter().any(|n| video(n)), names.iter().any(|n| n.to_ascii_lowercase().ends_with(".wav")));
    let speech = has_video || has_audio;
    let mut stems = HashSet::new();
    let ambiguous = names.iter().any(|n| !stems.insert(Path::new(n).file_stem().map(|s| s.to_owned())));
    let descriptions = [
        ("transcribe", "Speech transcript", "Read what is said in each recording", speech, speech, vec![]),
        ("sync", "Align recordings", "Match microphone recordings to camera audio", has_video && has_audio, has_video && has_audio, vec![]),
        ("pauses", "Pauses", "Find quiet gaps in speech", speech && !ambiguous, speech && !ambiguous, vec!["transcribe"]),
        ("fillers", "Filler words", "Find filler words and repeated phrases", speech && !ambiguous, speech && !ambiguous, vec!["transcribe"]),
        ("describe", "Shot descriptions", "Describe sampled camera frames", false, has_video, vec![]),
        ("laughter", "Laughter and sound", "Find laughter, applause and music", false, speech && !ambiguous, vec![]),
        ("energy", "Vocal energy", "Find changes in vocal emphasis", false, speech && !ambiguous, vec!["transcribe"]),
        ("text", "Text in picture", "Read text visible in sampled frames", false, has_video, vec!["describe"]),
        ("people", "People in picture", "Group faces across sampled frames", false, has_video, vec!["describe"]),
        ("search", "Picture search", "Index sampled frames for visual search", false, has_video, vec!["describe"]),
        ("faces", "Face positions", "Locate faces in camera frames", false, has_video, vec![]),
        ("beats", "Music beats", "Available through scoped music analysis", false, false, vec![]),
    ];
    let plugins: Vec<Value> = descriptions
        .into_iter()
        .map(|(id, label, description, recommended, available, requires)| {
            json!({"id":id,"label":label,"description":description,"recommended":recommended,"available":available,
            "requires":requires,"estimated_seconds":null,"cost_usd":null})
        })
        .collect();
    let recommended: Vec<Value> = plugins.iter().filter(|p| p["recommended"] == true).map(|p| p["id"].clone()).collect();
    let sources: Vec<Value> = names.iter().map(|n| json!({"path":folder.join(n),"name":n,"kind":if video(n) { "video" } else { "audio" }})).collect();
    let mut findings = Vec::new();
    if names.is_empty() {
        findings.push(json!({"code":"no_media","message":"No supported media in this folder"}));
    }
    if ambiguous {
        findings.push(json!({"code":"shared_stems","message":"Some audio and video files share a name. Transcript and sync are supported; audio tags require unique names."}));
    }
    Ok(json!({"folder":folder,"sources":sources,"plugins":plugins,"recommended_plugins":recommended,"findings":findings}))
}

/// `<data>/footage-analysis/<folder name>-<12 hex of the folder path>`: one per folder, shared by every
/// library project. Analyses made before manifests sit one level down, under `<library project id>/`; they
/// stay there (saved `footage.log` steps point at them) and `lookup` finds both levels.
pub fn work_dir(env: &Environment, folder: &Path) -> PathBuf {
    let name: String = folder
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("folder")
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '-' })
        .take(64)
        .collect();
    let hash = format!("{:x}", Sha256::digest(folder.to_string_lossy().as_bytes()));
    env.data_root.join(format!("{}-{}", name.trim_matches('-'), hash.get(..12).unwrap_or(&hash)))
}

/// sha256 of the size, the first 1 MiB and the last 1 MiB: the same bytes as analyze.py `fingerprint`.
// ponytail: head + tail only, so it is fast on 6K video; a same-size edit to the middle goes unseen. Hash the
// whole file if that ever matters.
pub(super) fn fingerprint(path: &Path, size: u64) -> Result<String> {
    let mut file = fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    hasher.update(format!("{size}\n"));
    let mut chunk = Vec::new();
    (&mut file).take(CHUNK).read_to_end(&mut chunk).map_err(|e| e.to_string())?;
    hasher.update(&chunk);
    chunk.clear();
    file.seek(SeekFrom::Start(size.saturating_sub(CHUNK))).map_err(|e| e.to_string())?;
    file.take(CHUNK).read_to_end(&mut chunk).map_err(|e| e.to_string())?;
    hasher.update(&chunk);
    Ok(format!("{:x}", hasher.finalize()))
}

/// The input file names, as analyze.py `scan` lists them: top-level, not hidden, `.mov`/`.mp4`/`.wav`, sorted.
pub fn inputs(folder: &Path) -> Result<Vec<String>> {
    let entries =
        fs::read_dir(folder).map_err(|e| format!("{}: {e}", folder.display()))?.take(4097).collect::<std::io::Result<Vec<_>>>().map_err(|e| e.to_string())?;
    if entries.len() > 4096 {
        return Err("This folder has more than 4,096 entries; choose a smaller episode folder".into());
    }
    let mut names: Vec<String> = entries
        .into_iter()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| {
            folder.join(name).is_file() && !name.starts_with('.') && [".mov", ".mp4", ".wav"].iter().any(|ext| name.to_ascii_lowercase().ends_with(ext))
        })
        .collect();
    if names.len() > 64 {
        return Err("This folder has more than 64 media sources; choose a smaller episode folder".into());
    }
    names.sort();
    Ok(names)
}
fn scan(folder: &Path) -> Result<Vec<Value>> {
    let mut files = Vec::new();
    for name in inputs(folder)? {
        let path = folder.join(&name);
        let Ok(meta) = fs::metadata(&path) else { continue };
        if !meta.is_file() {
            continue;
        }
        let mtime = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
        files.push(json!({"path":name,"size":meta.len(),"mtime":mtime,"fingerprint":fingerprint(&path, meta.len())?}));
    }
    Ok(files)
}

/// Change counts between a manifest's files and the folder now. Same rules as analyze.py `diff`: unchanged
/// (same path and fingerprint), renamed (an old fingerprint at a new path), modified (same path, new
/// fingerprint), new, removed (old files nothing above claimed).
fn diff(old: &[Value], cur: &[Value]) -> Value {
    let pair = |f: &Value| (f["path"].as_str().unwrap_or("").to_owned(), f["fingerprint"].as_str().unwrap_or("").to_owned());
    let (old, cur): (Vec<_>, Vec<_>) = (old.iter().map(pair).collect(), cur.iter().map(pair).collect());
    let old_at: HashMap<&str, &str> = old.iter().map(|(p, f)| (p.as_str(), f.as_str())).collect();
    let mut used: HashSet<&str> = HashSet::new();
    let (mut unchanged, mut renamed, mut modified, mut new) = (0, 0, 0, 0);
    let mut rest = Vec::new();
    for (path, print) in &cur {
        if old_at.get(path.as_str()) == Some(&print.as_str()) {
            unchanged += 1;
            used.insert(path.as_str());
        } else {
            rest.push((path, print));
        }
    }
    let mut later = Vec::new();
    for (path, print) in rest {
        match old.iter().find(|(p, f)| f == print && !used.contains(p.as_str())) {
            Some((source, _)) => {
                renamed += 1;
                used.insert(source.as_str());
            }
            None => later.push(path),
        }
    }
    for path in later {
        if old_at.contains_key(path.as_str()) && used.insert(path.as_str()) {
            modified += 1;
        } else {
            new += 1;
        }
    }
    json!({"unchanged":unchanged,"new":new,"renamed":renamed,"modified":modified,"removed":old.len() - used.len()})
}

/// An analysis made before manifests existed has no file list. Its folder path matched (the path hash is in
/// the directory name), so the manifest is backfilled from the folder as it is now: this assumes the folder
/// has not changed since that analysis finished. `analyzed_at` = when its footage log was written.
fn backfill(dir: &Path, folder: &Path, files: &[Value]) -> Result<()> {
    validate_work_dir(folder, dir)?;
    let at =
        fs::metadata(dir.join("footage-log.md")).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
    let manifest = json!({"version":1,"folder":folder,"analyzed_at":at,"files":files,"backfilled":true});
    let part = dir.join("manifest.json.part");
    fs::write(&part, serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    fs::rename(&part, dir.join(MANIFEST)).map_err(|e| e.to_string())
}

/// The earlier analysis this folder matches, from every analysis on this Mac (both storage levels): the one
/// whose files the folder holds most of by fingerprint, at least half of them; ties go to the newest.
/// Returns `{analysis_dir, analyzed_at, folder (at analysis time), diff}` or null.
// ponytail: reads 2 MiB per file on the calling thread (about 120 MB for a 59-file shoot); move it off the
// UI thread if drops from slow drives stall.
pub fn lookup(env: &Environment, folder: &Path) -> Result<Value> {
    let files = scan(folder)?;
    let legacy_name = work_dir(env, folder).file_name().map(|n| n.to_owned());
    let subdirs = |dir: &Path| -> Vec<PathBuf> {
        fs::read_dir(dir).map(|entries| entries.filter_map(|e| Some(e.ok()?.path())).filter(|p| p.is_dir()).collect()).unwrap_or_default()
    };
    let mut best: Option<(usize, u64, PathBuf, Value, Value)> = None;
    for dir in subdirs(&env.data_root).into_iter().flat_map(|d| [subdirs(&d), vec![d]].concat()) {
        if !dir.join(MANIFEST).exists() && dir.file_name().map(|n| n.to_owned()) == legacy_name && dir.join("footage-log.md").is_file() {
            backfill(&dir, folder, &files)?;
        }
        let Ok(manifest) = read_bounded(&dir.join(MANIFEST)).and_then(|t| serde_json::from_str::<Value>(&t).map_err(|e| e.to_string())) else { continue };
        let Some(old) = manifest["files"].as_array().filter(|_| manifest["version"] == 1) else { continue };
        let changes = diff(old, &files);
        let overlap = (changes["unchanged"].as_u64().unwrap_or(0) + changes["renamed"].as_u64().unwrap_or(0)) as usize;
        let at = manifest["analyzed_at"].as_u64().unwrap_or(0);
        if overlap > 0 && overlap * 2 >= old.len() && best.as_ref().is_none_or(|b| (overlap, at) > (b.0, b.1)) {
            best = Some((overlap, at, dir, manifest, changes));
        }
    }
    Ok(best.map_or(Value::Null, |(_, at, dir, manifest, changes)| json!({"analysis_dir":dir,"analyzed_at":at,"folder":manifest["folder"],"diff":changes})))
}

/// `footage.log` node outputs: the full log and the sync map of a finished analysis, hashed.
pub fn node_outputs(settings: &Value) -> Result<Value> {
    let folder = settings["folder"].as_str().filter(|s| !s.is_empty()).ok_or("Set the footage folder")?;
    let dir = PathBuf::from(settings["analysis_dir"].as_str().ok_or("Set the analysis folder")?);
    if !dir.is_absolute() {
        return Err("The analysis folder must be an absolute path".into());
    }
    let cancel = AtomicBool::new(false);
    let file = |name: &str| -> Result<Value> {
        let path = dir.join(name);
        if !path.is_file() {
            return Err(format!(
                "Footage analysis output is missing: {}. Analyze the folder from New workflow > Drop folder first; this step reads that analysis and never reruns it.",
                path.display()
            ));
        }
        let bytes = fs::metadata(&path).map_err(|e| e.to_string())?.len();
        Ok(json!({"path":path,"sha256":super::graph_content::hash_file(&path, &cancel)?,"bytes":bytes}))
    };
    let (skim, full, map) = (file("footage-log.md")?, file("footage-log-full.md")?, file("sync-map.csv")?);
    Ok(json!({
        "footage_log":{"folder":folder,"analysis_dir":dir,"full":full,"skim":skim},
        "sync_map":{"folder":folder,"analysis_dir":dir,"file":map}
    }))
}

/// `moments.pick` node output (footage-to-rough-cut spec, step 1): the AI-written paper edit at `path`, checked by
/// `roughcut.py --check` against the connected analysis. Never calls AI; an empty path asks for Pick moments.
pub fn pick_outputs(env: &Environment, settings: &Value, footage_log: &Value) -> Result<Value> {
    let path = PathBuf::from(settings["path"].as_str().unwrap_or(""));
    if path.as_os_str().is_empty() {
        return Err("Press Pick moments. The AI picks the moments once; this step then checks them and never calls AI itself.".into());
    }
    if !path.is_absolute() || !path.is_file() {
        return Err(format!("The paper edit is missing: {}. Press Pick again.", path.display()));
    }
    if fs::metadata(&path).map_err(|e| e.to_string())?.len() > 1 << 20 {
        return Err("The paper edit exceeds 1 MB".into());
    }
    let bytes = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let paper_edit: Value = serde_json::from_slice(&bytes).map_err(|e| format!("The paper edit is not JSON: {e}"))?;
    let sha256 = format!("{:x}", Sha256::digest(&bytes));
    let (folder, dir) = (footage_log["folder"].as_str().unwrap_or(""), footage_log["analysis_dir"].as_str().unwrap_or(""));
    fs::create_dir_all(&env.data_root).map_err(|e| e.to_string())?;
    let out = env.data_root.join(format!("paper-edit-check-{}-{}.json", std::process::id(), sha256.get(..12).unwrap_or("edit")));
    let mut command = env.command(&env.system_python);
    command.arg("-I").arg(env.helper_dir.join("roughcut.py")).arg("--check").arg(&path).arg(folder).arg(dir).stderr(Stdio::null());
    command.stdout(fs::File::create(&out).map_err(|e| e.to_string())?);
    let code = supervise(command, &[&out], CHECK_TIMEOUT, &AtomicBool::new(false), "paper edit check");
    let report = read_bounded(&out);
    let _ = fs::remove_file(&out);
    let code = code?;
    let check: Value = serde_json::from_str(&report?).map_err(|_| format!("The paper edit check returned no report (exit {code})"))?;
    if check["valid"] != true {
        let reasons: Vec<_> = check["errors"].as_array().into_iter().flatten().filter_map(Value::as_str).map(|e| format!("- {e}")).collect();
        return Err(format!("The paper edit is invalid. Press Pick again to send these reasons:\n{}", reasons.join("\n")));
    }
    Ok(
        json!({"contract":"paper-edit","path":path,"sha256":sha256,"format":settings["format"],"target_seconds":settings["target_seconds"],"paper_edit":paper_edit,"check":check}),
    )
}

/// `footage_log_full`: the full footage log of an analysis folder, the bytes the Pick moments prompt carries.
pub fn full_log(args: &Value) -> Result<Value> {
    let dir = PathBuf::from(args["analysis_dir"].as_str().ok_or("Set the analysis folder")?);
    if !dir.is_absolute() {
        return Err("The analysis folder must be an absolute path".into());
    }
    let markdown = read_bounded(&dir.join("footage-log-full.md"))?;
    Ok(json!({"sha256":format!("{:x}", Sha256::digest(markdown.as_bytes())),"markdown":markdown}))
}

struct Current {
    kind: &'static str,
    project_path: Option<String>,
    folder: Option<PathBuf>,
    work_dir: Option<PathBuf>,
    job_id: String,
    owner: Owner,
    outcome: Option<(State, Value)>,
}
static CURRENT: Mutex<Option<Current>> = Mutex::new(None);

/// Run on the job's worker after a successful run; its error fails the job.
pub type Then = Box<dyn FnOnce() -> Result<()> + Send>;
fn start(env: &Environment, kind: &'static str, folder: Option<PathBuf>, work_dir: Option<PathBuf>, settings: Value, then: Option<Then>) -> Result<Value> {
    if let (Some(folder), Some(dir)) = (&folder, &work_dir) {
        validate_work_dir(folder, dir)?;
    }
    let mut slot = CURRENT.lock().unwrap_or_else(PoisonError::into_inner);
    if slot.as_ref().is_some_and(|c| c.outcome.is_none()) {
        drop(slot);
        refresh();
        slot = CURRENT.lock().unwrap_or_else(PoisonError::into_inner);
        if slot.as_ref().is_some_and(|c| c.outcome.is_none()) {
            return Err("Folder analysis or tool install is already running".into());
        }
    }
    static ATTEMPT: AtomicU64 = AtomicU64::new(1);
    let identity = |text: &str| format!("{:x}", Sha256::digest(text.as_bytes()));
    let place = work_dir.clone().unwrap_or_else(|| env.data_root.clone());
    let owner = Owner {
        project_path: place.to_string_lossy().into_owned(),
        run_id: format!("footage-{kind}"),
        node_id: kind.into(),
        attempt: ATTEMPT.fetch_add(1, Ordering::Relaxed),
        input_hash: identity(&folder.as_ref().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default()),
        graph_revision: 0,
        project_hash: identity(&place.to_string_lossy()),
    };
    let project_path = settings["project_path"].as_str().map(str::to_owned);
    let (worker_env, worker_folder, worker_dir) = (env.clone(), folder.clone(), work_dir.clone());
    // The first poll must never show the previous attempt's completed progress.
    if let Some(dir) = &work_dir {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        fs::write(dir.join(PROGRESS), "").map_err(|e| e.to_string())?;
    }
    let job_id = graph_jobs::global().start_detached(
        owner.clone(),
        if kind == "install" { "installing_analysis_tools" } else { "analyzing_footage" },
        work_dir.clone(),
        move |cancel: Arc<AtomicBool>| {
            let value = match (&worker_folder, &worker_dir) {
                (Some(folder), Some(dir)) if settings.get("plugins").is_some() => analyze_selected(&worker_env, folder, dir, &settings, &cancel),
                (Some(folder), Some(dir)) => analyze(&worker_env, folder, dir, settings["fresh"] == true, kind == "quick", &cancel),
                _ => install(&worker_env, &cancel),
            }?;
            then.map_or(Ok(()), |then| then())?;
            Ok(JobOutput::Artifact(value))
        },
    )?;
    *slot = Some(Current { kind, project_path, folder, work_dir, job_id, owner, outcome: None });
    drop(slot);
    status(env)
}
/// Move a finished job's completion into the slot so reopening the chooser still shows it.
fn refresh() {
    let mut slot = CURRENT.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(current) = slot.as_mut().filter(|c| c.outcome.is_none()) else { return };
    let jobs = graph_jobs::global();
    match jobs.poll(&current.job_id, &current.owner) {
        Ok(Some(status)) if matches!(status.state, State::Running | State::Cancelling) => {}
        _ => {
            current.outcome = Some(match jobs.take(&current.job_id, &current.owner) {
                Ok(Some(Completion::Succeeded(JobOutput::Artifact(value)))) => (State::Succeeded, value),
                Ok(Some(Completion::Failed(message))) => (State::Failed, json!(message)),
                Ok(Some(Completion::Cancelled)) => (State::Cancelled, Value::Null),
                Ok(_) => (State::Failed, json!("The job ended without a result; start it again")),
                Err(message) => (State::Failed, json!(message)),
            })
        }
    }
}
fn status(env: &Environment) -> Result<Value> {
    scoped_status(env, &Value::Null)
}
fn matches_scope(current: &Current, args: &Value) -> bool {
    args["folder"].as_str().is_none_or(|folder| current.folder.as_deref() == Some(Path::new(folder)))
        && args["project_path"].as_str().is_none_or(|path| current.project_path.as_deref() == Some(path))
}
fn scoped_status(env: &Environment, args: &Value) -> Result<Value> {
    refresh();
    let slot = CURRENT.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(current) = slot.as_ref().filter(|c| matches_scope(c, args)) else { return Ok(json!({"job":null})) };
    let state = match &current.outcome {
        Some((state, _)) => state.clone(),
        None => graph_jobs::global().poll(&current.job_id, &current.owner)?.map(|s| s.state).unwrap_or(State::Running),
    };
    let (error, result) = match (&state, &current.outcome) {
        (State::Failed, Some((_, message))) => (message.clone(), Value::Null),
        (State::Succeeded, Some((_, value))) => (Value::Null, value.clone()),
        _ => (Value::Null, Value::Null),
    };
    let mut job = json!({"kind":current.kind,"project_path":current.project_path,"state":state,"folder":current.folder,"analysis_dir":current.work_dir,"error":error,"result":result});
    if let Some(dir) = &current.work_dir {
        job["progress"] = read_bounded(&dir.join(PROGRESS)).map(|text| progress(&text)).unwrap_or(json!({"stages":{},"last":null}));
    } else {
        let text = read_bounded(&env.data_root.join("install.log")).unwrap_or_default();
        let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
        job["log"] = json!(lines[lines.len().saturating_sub(40)..].join("\n"));
    }
    Ok(json!({"job":job}))
}

/// Where an analysis of `folder` runs: the matching earlier analysis (`previous` from `lookup`), else a new one.
pub fn analysis_dir(env: &Environment, folder: &Path, previous: &Value) -> Result<PathBuf> {
    let dir = previous["analysis_dir"].as_str().map(PathBuf::from).unwrap_or_else(|| work_dir(env, folder));
    validate_work_dir(folder, &dir)?;
    Ok(dir)
}

/// Resolve existing ancestors before creating any output, including when the data root is a symlink.
pub(super) fn validate_work_dir(folder: &Path, dir: &Path) -> Result<()> {
    if !folder.is_absolute() || !dir.is_absolute() || dir.components().any(|c| c == std::path::Component::ParentDir) {
        return Err("Analysis paths must be absolute and cannot contain parent traversal".into());
    }
    let source = fs::canonicalize(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let mut ancestor = dir;
    let mut tail = Vec::new();
    while matches!(fs::symlink_metadata(ancestor), Err(e) if e.kind() == std::io::ErrorKind::NotFound) {
        tail.push(ancestor.file_name().ok_or("The analysis folder has no existing ancestor")?.to_owned());
        ancestor = ancestor.parent().ok_or("The analysis folder has no existing ancestor")?;
    }
    let mut resolved = fs::canonicalize(ancestor).map_err(|e| format!("{}: {e}", ancestor.display()))?;
    for component in tail.into_iter().rev() {
        resolved.push(component);
    }
    if resolved.starts_with(&source) || source.starts_with(&resolved) {
        return Err("The analysis folder and footage folder cannot contain one another".into());
    }
    Ok(())
}
/// The assistant's quick pass (footage-offer spec): transcribe + sync into `dir` as the shared footage job, then `then`.
pub fn start_quick(env: &Environment, folder: PathBuf, dir: PathBuf, then: Then, project_path: Option<&str>) -> Result<Value> {
    start(env, "quick", Some(folder), Some(dir), json!({"project_path":project_path}), Some(then))
}

/// The Workflows view's drop-folder operations. Paths come from the native folder picker or a drop.
pub fn request(env: &Environment, args: &Value) -> Result<Value> {
    let chosen = || -> Result<PathBuf> {
        let folder = PathBuf::from(args["folder"].as_str().ok_or("Choose a footage folder")?);
        if !folder.is_absolute() || !folder.is_dir() {
            return Err(format!("Not a folder: {}", folder.display()));
        }
        Ok(folder)
    };
    match args["op"].as_str().unwrap_or("") {
        "footage_check" => check(env),
        "footage_install" => start(env, "install", None, None, args.clone(), None),
        "footage_lookup" => Ok(json!({"previous":lookup(env, &chosen()?)?})),
        "footage_recommend" => recommend(&chosen()?),
        // Into the matching earlier analysis when there is one (the helper updates it in place), else a new one.
        "footage_analyze" => {
            let folder = chosen()?;
            let dir = analysis_dir(env, &folder, &lookup(env, &folder)?)?;
            if let Some(plugins) = args.get("plugins") {
                validate_plugins(plugins)?;
            }
            start(env, "analyze", Some(folder), Some(dir), args.clone(), None)
        }
        // Show an earlier analysis as the finished result, without running anything.
        "footage_open" => {
            let folder = chosen()?;
            let dir = PathBuf::from(lookup(env, &folder)?["analysis_dir"].as_str().ok_or("No earlier analysis of this folder")?);
            refresh();
            let mut slot = CURRENT.lock().unwrap_or_else(PoisonError::into_inner);
            if slot.as_ref().is_some_and(|c| c.outcome.is_none()) {
                return Err("Folder analysis or tool install is already running".into());
            }
            let owner = Owner {
                project_path: dir.to_string_lossy().into_owned(),
                run_id: "footage-open".into(),
                node_id: "open".into(),
                attempt: 0,
                input_hash: String::new(),
                graph_revision: 0,
                project_hash: String::new(),
            };
            let result = json!({"folder":folder,"analysis_dir":dir});
            *slot = Some(Current {
                kind: "analyze",
                project_path: args["project_path"].as_str().map(str::to_owned),
                folder: Some(folder),
                work_dir: Some(dir),
                job_id: String::new(),
                owner,
                outcome: Some((State::Succeeded, result)),
            });
            drop(slot);
            status(env)
        }
        "footage_status" => scoped_status(env, args),
        "footage_log_full" => full_log(args),
        // Analysis on demand: which kinds and ranges an analysis folder holds (footage_analyze::coverage).
        "footage_coverage" => super::footage_analyze::coverage(Path::new(
            args["analysis_dir"].as_str().filter(|d| Path::new(d).is_absolute()).ok_or("Set an absolute analysis folder")?,
        )),
        "footage_cancel" => {
            let slot = CURRENT.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(current) = slot.as_ref().filter(|c| c.outcome.is_none() && matches_scope(c, args)) {
                graph_jobs::global().cancel(&current.job_id, &current.owner)?;
            }
            drop(slot);
            scoped_status(env, args)
        }
        "footage_log" => {
            refresh();
            let slot = CURRENT.lock().unwrap_or_else(PoisonError::into_inner);
            let current = slot
                .as_ref()
                .filter(|c| matches_scope(c, args) && matches!(c.outcome, Some((State::Succeeded, _))) && c.work_dir.is_some())
                .ok_or("No finished footage analysis")?;
            let dir = current.work_dir.as_ref().ok_or("No finished footage analysis")?;
            Ok(json!({"markdown":read_bounded(&dir.join("footage-log.md"))?,"folder":current.folder,"analysis_dir":dir}))
        }
        _ => Err("Unknown footage analysis operation".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    /// A throwaway environment whose "venv python" is a shell script standing in for analyze.py.
    fn fake(name: &str, helper: &str) -> (PathBuf, Environment) {
        let root = std::env::temp_dir().join(format!("appa footage {name} {}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let venv = root.join("venv with spaces");
        fs::create_dir_all(venv.join("bin")).unwrap();
        fs::create_dir_all(root.join("helper")).unwrap();
        let python = venv.join("bin/python");
        fs::write(&python, format!("#!/bin/sh\n{helper}\n")).unwrap();
        #[cfg(unix)]
        fs::set_permissions(&python, fs::Permissions::from_mode(0o755)).unwrap();
        fs::create_dir_all(root.join("Footage folder")).unwrap();
        let env = Environment { helper_dir: root.join("helper"), venv, system_python: python, data_root: root.join("data") };
        (root, env)
    }
    // $1 = analyze.py, $2 = folder, $3 = work dir: the helper's real argument order.
    const OK: &str = r#"[ -d "$2" ] || exit 9
echo '{"stage":"transcribe","message":"Transcribed A","done":1,"total":2,"unit":"files","progress":0.5}'
echo 'not json from a stray print'
echo '{"stage":"transcribe","message":"Transcribed B","done":2,"total":2,"unit":"files","progress":1.0}'
echo '{"stage":"describe","message":"Describing shots: A","done":3,"total":7,"unit":"shots","progress":0.43}'
printf '# Footage log\n' > "$3/footage-log.md"; printf 'full\n' > "$3/footage-log-full.md"; printf 'mic,camera\n' > "$3/sync-map.csv"
echo "{\"stage\":\"complete\",\"message\":\"Footage log ready\",\"status\":\"complete\",\"outputs\":{\"footage_log\":\"$3/footage-log.md\"}}""#;

    #[test]
    fn a_missing_helper_is_said_up_front() {
        let dir = std::env::temp_dir().join(format!("appa-no-helper-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let env = Environment { helper_dir: dir.clone(), venv: dir.join("venv"), system_python: "python3".into(), data_root: dir.join("data") };
        let e = env.require_helper().unwrap_err();
        assert!(e.contains("not installed") && e.contains("transcript.import"), "{e}");
        std::fs::write(dir.join("analyze.py"), "").unwrap();
        assert!(env.require_helper().is_ok());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn progress_keeps_the_latest_line_per_stage_and_skips_noise() {
        let p = progress(
            "{\"stage\":\"transcribe\",\"done\":1,\"total\":4,\"unit\":\"files\",\"message\":\"a\"}\nnoise\n{\"stage\":\"transcribe\",\"done\":3,\"total\":4,\"unit\":\"files\",\"message\":\"b\"}\n{\"stage\":\"sync\",\"done\":0,\"total\":1,\"unit\":\"steps\",\"message\":\"c\"}\n[1]\n",
        );
        assert_eq!(p["stages"]["transcribe"], json!({"message":"b","done":3,"total":4,"unit":"files"}));
        assert_eq!(p["stages"]["sync"]["unit"], "steps");
        assert!(p["stages"].get("describe").is_none());
        assert_eq!(p["last"]["stage"], "sync");
        assert_eq!(progress("")["last"], Value::Null);
        assert_eq!(progress("{\"stage\":\"fillers\",\"done\":1,\"total\":1}")["stages"]["fillers"]["done"], 1);
    }

    #[test]
    fn recommendations_are_read_only_and_do_not_confuse_same_stem_sources() {
        let (root, env) = fake("recommend", OK);
        let folder = root.join("Footage folder");
        fs::write(folder.join("Host.MP4"), "camera").unwrap();
        fs::write(folder.join("Host.WAV"), "microphone").unwrap();
        fs::write(folder.join("music.mp3"), "music is outside the first-loop scope").unwrap();
        let recommendation = request(&env, &json!({"op":"footage_recommend","folder":folder})).unwrap();
        assert_eq!(recommendation["sources"].as_array().unwrap().len(), 2);
        assert_eq!(recommendation["recommended_plugins"], json!(["transcribe", "sync"]));
        assert_eq!(recommendation["findings"][0]["code"], "shared_stems");
        assert!(!env.data_root.exists(), "recommendation starts no job or analysis output");
        assert!(validate_plugins(&json!([])).is_err());
        assert!(validate_plugins(&json!(["transcribe", "transcribe"])).is_err());
        assert!(validate_plugins(&json!([1])).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn selected_job_keeps_progress_and_rejects_other_project_or_folder_scope() {
        let _turn = SLOT.lock().unwrap_or_else(PoisonError::into_inner);
        let (root, env) = fake("selected", "exec python3 \"$@\"");
        fs::write(
            env.helper_dir.join("analyze.py"),
            r#"import json, sys, time
assert sys.argv[1] == '--scoped'
request = json.load(open(sys.argv[2]))
assert request['plugins'] == ['transcribe', 'fillers']
print(json.dumps({'stage':'fillers','done':1,'total':1}), flush=True)
time.sleep(0.2)
print(json.dumps({'stage':'complete','outputs':{'results':[{'plugin':'fillers','status':'analyzed'}]}}))
"#,
        )
        .unwrap();
        let folder = root.join("Footage folder");
        fs::write(folder.join("Host.wav"), "speech").unwrap();
        let args = json!({"op":"footage_analyze","folder":folder,"project_path":"/show/one.assembly","plugins":["transcribe","fillers"]});
        request(&env, &args).unwrap();
        let wrong_project = json!({"op":"footage_cancel","folder":folder,"project_path":"/show/two.assembly"});
        assert_eq!(request(&env, &wrong_project).unwrap(), json!({"job":null}));
        assert_eq!(request(&env, &json!({"op":"footage_status","folder":root.join("elsewhere")})).unwrap(), json!({"job":null}));
        let done = finish(&env);
        assert_eq!(done["job"]["state"], "succeeded", "the wrong project never cancelled the actual job");
        assert_eq!(done["job"]["project_path"], "/show/one.assembly");
        assert_eq!(done["job"]["progress"]["stages"]["fillers"]["done"], 1);
        assert_eq!(done["job"]["result"]["outputs"]["results"][0]["plugin"], "fillers");
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn symlink_analysis_path_cannot_touch_originals_before_helper_validation() {
        let (root, mut env) = fake("output symlink", OK);
        let folder = root.join("Footage folder");
        fs::write(folder.join(PROGRESS), "original progress file").unwrap();
        let alias = root.join("alias");
        std::os::unix::fs::symlink(&folder, &alias).unwrap();
        env.data_root = alias.clone();
        assert!(analysis_dir(&env, &folder, &json!({"analysis_dir":alias})).is_err());
        assert!(analyze(&env, &folder, &alias, false, false, &AtomicBool::new(false)).is_err());
        assert_eq!(fs::read_to_string(folder.join(PROGRESS)).unwrap(), "original progress file");
        assert!(validate_work_dir(&folder, &root.join("alias/new/output")).is_err());
        assert!(validate_work_dir(&folder, &root).is_err(), "fresh output cleanup must never contain originals");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn fake_helper_streams_progress_and_writes_outputs_in_paths_with_spaces() {
        let (root, env) = fake("ok", OK);
        let folder = root.join("Footage folder");
        let dir = work_dir(&env, &folder);
        assert!(dir.starts_with(&env.data_root) && !dir.starts_with(&folder), "outputs never sit beside the footage");
        let done = analyze(&env, &folder, &dir, false, false, &AtomicBool::new(false)).unwrap();
        assert_eq!(done["analysis_dir"], json!(dir));
        let p = progress(&fs::read_to_string(dir.join(PROGRESS)).unwrap());
        assert_eq!(p["stages"]["transcribe"]["done"], 2);
        assert_eq!(p["stages"]["describe"]["total"], 7);
        assert_eq!(p["last"]["stage"], "complete");
        let outputs = node_outputs(&json!({"folder":folder,"analysis_dir":dir})).unwrap();
        assert_eq!(outputs["footage_log"]["full"]["bytes"], 5);
        assert_eq!(outputs["sync_map"]["file"]["sha256"].as_str().unwrap().len(), 64);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn not_installed_exit_two_and_missing_venv_fail_clearly() {
        let (root, env) = fake(
            "missing",
            r#"echo '{"stage":"error","message":"Analysis tools are not installed (Python tools). Run install.sh first.","status":"error","code":"not_installed"}'; exit 2"#,
        );
        let folder = root.join("Footage folder");
        let error = analyze(&env, &folder, &root.join("work"), false, false, &AtomicBool::new(false)).unwrap_err();
        assert!(error.starts_with("Analysis tools are not installed."), "{error}");
        let failing = analyze(&Environment { venv: root.join("nowhere"), ..env.clone() }, &folder, &root.join("work"), false, false, &AtomicBool::new(false))
            .unwrap_err();
        assert!(failing.contains("not installed") && failing.contains("nothing was downloaded"), "{failing}");
        let (root2, env2) = fake("failed", r#"echo '{"stage":"error","message":"ValueError: bad clip","status":"error","code":"failed"}'; exit 1"#);
        assert_eq!(
            analyze(&env2, &root2.join("Footage folder"), &root2.join("work"), false, false, &AtomicBool::new(false)).unwrap_err(),
            "ValueError: bad clip"
        );
        fs::remove_dir_all(root).unwrap();
        fs::remove_dir_all(root2).unwrap();
    }

    #[test]
    fn cancel_kills_the_helper_promptly() {
        let (root, env) = fake("cancel", r#"echo '{"stage":"transcribe","message":"x","done":0,"total":9,"unit":"files"}'; sleep 30"#);
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let stopper = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            flag.store(true, Ordering::Release);
        });
        let began = Instant::now();
        let error = analyze(&env, &root.join("Footage folder"), &root.join("work"), false, false, &cancel).unwrap_err();
        stopper.join().unwrap();
        assert_eq!(error, "Analysis cancelled");
        assert!(began.elapsed() < Duration::from_secs(5));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn install_streams_its_log_then_checks() {
        let (root, env) = fake("install", r#"echo '{"ready":true,"missing":[],"install_bytes":0,"message":"Analysis tools are installed"}'"#);
        fs::write(env.helper_dir.join("install.sh"), "echo 'Installing Python tools (about 1.3 GB)'\necho 'Models ready'\n").unwrap();
        let ready = install(&env, &AtomicBool::new(false)).unwrap();
        assert_eq!(ready["ready"], true);
        assert!(fs::read_to_string(env.data_root.join("install.log")).unwrap().contains("Models ready"));
        fs::write(env.helper_dir.join("install.sh"), "echo 'uv not found. Install it first: brew install uv' >&2; exit 2\n").unwrap();
        assert_eq!(install(&env, &AtomicBool::new(false)).unwrap_err(), "Install failed (exit 2): uv not found. Install it first: brew install uv");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn helper_dir_prefers_the_variable_then_a_copy_beside_the_app_then_the_checkout() {
        let root = std::env::temp_dir().join(format!("appa footage helper dir {}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let dev = root.join("checkout/helpers/footage-log");
        // Windows layout: <install dir>\Assembly Pro.exe + <install dir>\helpers\footage-log
        let win_exe = root.join("Assembly Pro/Assembly Pro.exe");
        // macOS bundle: Contents/MacOS/<exe> + Contents/Resources/helpers/footage-log
        let mac_exe = root.join("Assembly Pro.app/Contents/MacOS/assembly-pro");
        assert_eq!(helper_dir(None, Some(&win_exe), dev.clone()), dev, "no copy installed: the dev checkout");
        assert_eq!(helper_dir(None, None, dev.clone()), dev);
        let win = root.join("Assembly Pro/helpers/footage-log");
        fs::create_dir_all(&win).unwrap();
        assert_eq!(helper_dir(None, Some(&win_exe), dev.clone()), dev, "a folder without analyze.py does not count");
        fs::write(win.join("analyze.py"), "").unwrap();
        assert_eq!(helper_dir(None, Some(&win_exe), dev.clone()), win);
        let mac = root.join("Assembly Pro.app/Contents/Resources/helpers/footage-log");
        fs::create_dir_all(&mac).unwrap();
        fs::create_dir_all(root.join("Assembly Pro.app/Contents/MacOS")).unwrap();
        fs::write(mac.join("analyze.py"), "").unwrap();
        assert_eq!(helper_dir(None, Some(&mac_exe), dev.clone()).canonicalize().unwrap(), mac.canonicalize().unwrap());
        assert_eq!(helper_dir(Some(root.join("set")), Some(&win_exe), dev), root.join("set"), "the variable wins");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn installer_and_tool_folders_per_os() {
        let (program, args) = installer(true, Path::new("helpers/footage-log"));
        assert_eq!(program, PathBuf::from("powershell"));
        let args: Vec<_> = args.iter().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(args[..5], ["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-File"]);
        assert_eq!(PathBuf::from(&args[5]), Path::new("helpers/footage-log").join("install.ps1"));
        let (program, args) = installer(false, Path::new("h"));
        assert_eq!((program, args), (PathBuf::from("/bin/bash"), vec![Path::new("h").join("install.sh").into_os_string()]));
        let dirs = tool_dirs(true, Some("L".into()), Some("P".into()), Some("U".into()));
        assert_eq!(
            dirs,
            [Path::new("L/Microsoft/WinGet/Links"), Path::new("P/WinGet/Links"), Path::new("U/.local/bin")].map(|p| p.components().collect::<PathBuf>())
        );
        assert_eq!(tool_dirs(true, None, None, Some("U".into())).len(), 1, "a missing variable adds nothing");
        assert_eq!(tool_dirs(false, None, None, None), [PathBuf::from("/opt/homebrew/bin"), PathBuf::from("/usr/local/bin")]);
        assert_eq!(no_python()["ready"], false);
        assert!(no_python()["install_bytes"].is_null(), "no guessed size; the installer prints it");
    }

    /// The footage job slot is process-wide; tests that start jobs take turns.
    static SLOT: Mutex<()> = Mutex::new(());
    fn finish(env: &Environment) -> Value {
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            let status = request(env, &json!({"op":"footage_status"})).unwrap();
            if status["job"]["state"] != "running" {
                return status;
            }
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn quick_pass_runs_transcribe_and_sync_then_offers_deep_analysis() {
        let _turn = SLOT.lock().unwrap_or_else(PoisonError::into_inner);
        let (root, env) = fake(
            "quick",
            r#"[ "$4" = "--quick" ] || exit 9
mkdir -p "$3/transcripts"; printf '{}' > "$3/transcripts/M1.json"; printf 'mic,camera
' > "$3/sync-map.csv"
echo "{\"stage\":\"complete\",\"message\":\"Quick pass done\",\"status\":\"complete\",\"outputs\":{\"work_dir\":\"$3\"}}""#,
        );
        let folder = root.join("Footage folder");
        fs::write(folder.join("A.MOV"), "clip").unwrap();
        let store = root.join("project/assistant/offers.json");
        let args = json!({"folder":folder,"videoSeconds":5580.0,"audioSeconds":37140.0});
        assert!(super::super::footage_offer::quick(&env, store.clone(), &json!({"folder":"relative"})).is_err());
        let started = super::super::footage_offer::quick(&env, store.clone(), &args).unwrap();
        assert_eq!(started["job"]["kind"], "quick");
        let done = finish(&env);
        assert_eq!(done["job"]["state"], "succeeded", "{done}");
        let dir = work_dir(&env, &folder);
        assert!(dir.join("transcripts/M1.json").is_file(), "where the full analysis expects transcripts");
        let doc: Value = serde_json::from_slice(&fs::read(&store).unwrap()).unwrap();
        let offer = &doc["offers"][0];
        assert_eq!((offer["kind"].as_str(), offer["status"].as_str()), (Some("footage.deep_analysis"), Some("open")));
        assert_eq!(offer["title"], "Quick pass done: Footage folder");
        assert_eq!(offer["actions"][0], json!({"label":"Run it","op":"footage.deepAnalysis","args":{"folder":folder}}));
        // An unchanged full analysis already exists: the quick pass runs, no deep-analysis offer.
        fs::remove_file(&store).unwrap();
        fs::write(dir.join(MANIFEST), json!({"version":1,"folder":folder,"analyzed_at":7,"files":scan(&folder).unwrap()}).to_string()).unwrap();
        super::super::footage_offer::quick(&env, store.clone(), &args).unwrap();
        assert_eq!(finish(&env)["job"]["state"], "succeeded");
        assert!(store.exists(), "a legacy manifest alone does not suppress deeper analysis");
        fs::remove_file(&store).unwrap();
        // Tools missing: the job fails with the install message and writes no offer.
        let missing = Environment { venv: root.join("nowhere"), ..env.clone() };
        fs::remove_file(dir.join(MANIFEST)).unwrap();
        super::super::footage_offer::quick(&missing, store.clone(), &args).unwrap();
        let failed = finish(&missing);
        assert_eq!(failed["job"]["state"], "failed");
        assert!(failed["job"]["error"].as_str().unwrap().contains("not installed"), "{failed}");
        assert!(!store.exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn requests_run_one_job_through_the_job_manager_and_keep_its_result() {
        let _turn = SLOT.lock().unwrap_or_else(PoisonError::into_inner);
        let (root, env) = fake("request", OK);
        let folder = root.join("Footage folder");
        assert!(request(&env, &json!({"op":"footage_analyze","folder":"relative"})).is_err());
        assert_eq!(request(&env, &json!({"op":"footage_lookup","folder":folder})).unwrap(), json!({"previous":null}), "first time");
        assert!(request(&env, &json!({"op":"footage_open","folder":folder})).is_err(), "nothing to open yet");
        let started = request(&env, &json!({"op":"footage_analyze","folder":folder})).unwrap();
        assert_eq!(started["job"]["kind"], "analyze");
        let until = Instant::now() + Duration::from_secs(10);
        let finished = loop {
            let status = request(&env, &json!({"op":"footage_status"})).unwrap();
            if status["job"]["state"] != "running" {
                break status;
            }
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(20));
        };
        assert_eq!(finished["job"]["state"], "succeeded", "{finished}");
        assert_eq!(finished["job"]["progress"]["stages"]["describe"]["done"], 3);
        assert_eq!(request(&env, &json!({"op":"footage_status"})).unwrap()["job"]["state"], "succeeded", "the result survives later polls");
        let log = request(&env, &json!({"op":"footage_log"})).unwrap();
        assert_eq!(log["markdown"], "# Footage log\n");
        assert!(request(&env, &json!({"op":"unknown"})).is_err());
        // An earlier analysis with a manifest (the real helper writes it; the fake one does not) opens without a run.
        let dir = work_dir(&env, &folder);
        fs::write(folder.join("A.MOV"), "clip").unwrap();
        fs::write(dir.join(MANIFEST), json!({"version":1,"folder":folder,"analyzed_at":7,"files":scan(&folder).unwrap()}).to_string()).unwrap();
        let elsewhere = root.join("Moved footage");
        fs::rename(&folder, &elsewhere).unwrap();
        let opened = request(&env, &json!({"op":"footage_open","folder":elsewhere})).unwrap();
        assert_eq!(opened["job"]["state"], "succeeded");
        assert_eq!(opened["job"]["analysis_dir"], json!(dir), "a moved folder opens its earlier analysis");
        assert_eq!(request(&env, &json!({"op":"footage_log"})).unwrap()["analysis_dir"], json!(dir));
        request(&env, &json!({"op":"footage_analyze","folder":elsewhere,"fresh":true})).unwrap();
        assert_eq!(request(&env, &json!({"op":"footage_status"})).unwrap()["job"]["analysis_dir"], json!(dir), "updates run into the matched analysis");
        while request(&env, &json!({"op":"footage_status"})).unwrap()["job"]["state"] == "running" {
            std::thread::sleep(Duration::from_millis(20));
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn moments_pick_stops_without_a_pick_and_reports_the_checker_verdict() {
        // The fake checker answers by the edit's file name; $1 = -I, $2 = roughcut.py, $3 = --check, $4 = paper edit.
        let (root, env) = fake(
            "pick",
            r#"[ "$3" = "--check" ] || exit 9
case "$4" in *bad*) echo '{"valid":false,"errors":["clip 2: quote \"we win\" is not spoken"],"warnings":[]}'; exit 1;;
*) echo '{"valid":true,"errors":[],"warnings":["total 70 s is outside target 60 s +-25 %"],"clips":[{"index":1,"quote_ok":true}],"total_seconds":70}';; esac"#,
        );
        let log = json!({"folder":root.join("Footage folder"),"analysis_dir":root.join("analysis")});
        let settings = |path: &Path| json!({"format":"hype","brief":"Fast","target_seconds":60,"path":path});
        assert!(pick_outputs(&env, &settings(Path::new("")), &log).unwrap_err().starts_with("Press Pick moments"));
        assert!(pick_outputs(&env, &settings(&root.join("gone.json")), &log).unwrap_err().contains("Press Pick again"));
        let edit = br#"{"title":"T","format":"hype","clips":[{"cam":"A","in":1,"out":3,"note":"n","quote":"go"}]}"#;
        let good = root.join("good.json");
        fs::write(&good, edit).unwrap();
        let out = pick_outputs(&env, &settings(&good), &log).unwrap();
        assert_eq!(out["sha256"], format!("{:x}", Sha256::digest(edit)));
        assert_eq!(out["paper_edit"]["clips"][0]["quote"], "go");
        assert_eq!(out["check"]["total_seconds"], 70);
        assert_eq!(out["contract"], "paper-edit");
        let bad = root.join("bad.json");
        fs::write(&bad, edit).unwrap();
        let error = pick_outputs(&env, &settings(&bad), &log).unwrap_err();
        assert!(error.contains("invalid") && error.contains("- clip 2: quote \"we win\" is not spoken"), "{error}");
        fs::write(&bad, "not json").unwrap();
        assert!(pick_outputs(&env, &settings(&bad), &log).unwrap_err().contains("not JSON"));
        fs::create_dir_all(root.join("analysis")).unwrap();
        fs::write(root.join("analysis/footage-log-full.md"), "full\n").unwrap();
        assert_eq!(full_log(&json!({"analysis_dir":root.join("analysis")})).unwrap()["markdown"], "full\n");
        assert!(full_log(&json!({"analysis_dir":"relative"})).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn fingerprints_match_the_helper_and_skip_the_middle() {
        let root = std::env::temp_dir().join(format!("appa footage prints {}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("A.MOV"), "a".repeat(10)).unwrap();
        // Golden vector shared with analyze.py's selftest: "10\n" + ten "a" (head) + ten "a" (tail).
        assert_eq!(fingerprint(&root.join("A.MOV"), 10).unwrap(), format!("{:x}", Sha256::digest(format!("10\n{}", "a".repeat(20)))));
        let mut big = vec![b'b'; 3 * CHUNK as usize];
        fs::write(root.join("B.mp4"), &big).unwrap();
        let before = fingerprint(&root.join("B.mp4"), big.len() as u64).unwrap();
        big[CHUNK as usize + 5] = b'X';
        fs::write(root.join("B.mp4"), &big).unwrap();
        assert_eq!(fingerprint(&root.join("B.mp4"), big.len() as u64).unwrap(), before);
        for name in ["._A.MOV", "notes.txt", "M1.WAV"] {
            fs::write(root.join(name), "x").unwrap();
        }
        let names: Vec<_> = scan(&root).unwrap().iter().map(|f| f["path"].as_str().unwrap().to_owned()).collect();
        assert_eq!(names, ["A.MOV", "B.mp4", "M1.WAV"]);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn diff_classes_follow_the_helper_rules() {
        let f = |path: &str, print: &str| json!({"path":path,"fingerprint":print});
        let old = [f("A.MOV", "a"), f("B.MOV", "b"), f("M1.wav", "m1"), f("M2.wav", "m2"), f("gone.wav", "g")];
        let cur = [f("A renamed.MOV", "a"), f("B.MOV", "b2"), f("C.mp4", "c"), f("M1.wav", "m2"), f("M2.wav", "m1")];
        assert_eq!(diff(&old, &cur), json!({"unchanged":0,"new":1,"renamed":3,"modified":1,"removed":1}));
        assert_eq!(diff(&old, &old), json!({"unchanged":5,"new":0,"renamed":0,"modified":0,"removed":0}));
        let copy = [f("A.MOV", "a"), f("A copy.MOV", "a")];
        assert_eq!(diff(&old[..1], &copy), json!({"unchanged":1,"new":1,"renamed":0,"modified":0,"removed":0}), "a copy is new");
    }

    #[test]
    fn lookup_backfills_a_legacy_analysis_then_matches_by_fingerprint() {
        let (root, env) = fake("lookup", OK);
        let folder = root.join("Footage folder");
        for (name, body) in [("A.MOV", "a"), ("B.MOV", "b"), ("M1.wav", "m1"), ("M2.wav", "m2")] {
            fs::write(folder.join(name), body).unwrap();
        }
        assert_eq!(lookup(&env, &folder).unwrap(), Value::Null, "no analyses yet");
        // A finished analysis from before manifests: per-project level, named after the folder path.
        let legacy = env.data_root.join("constructive").join(work_dir(&env, &folder).file_name().unwrap());
        fs::create_dir_all(legacy.join("transcripts")).unwrap();
        let unfinished = env.data_root.join("other").join(work_dir(&env, &folder).file_name().unwrap());
        fs::create_dir_all(&unfinished).unwrap();
        assert_eq!(lookup(&env, &folder).unwrap(), Value::Null, "no footage log, not finished, not backfilled");
        fs::write(legacy.join("footage-log.md"), "# Footage log\n").unwrap();
        let found = lookup(&env, &folder).unwrap();
        assert_eq!(found["analysis_dir"], json!(legacy), "found where it is; nothing moves");
        assert_eq!(found["diff"], json!({"unchanged":4,"new":0,"renamed":0,"modified":0,"removed":0}));
        assert!(found["analyzed_at"].as_u64().unwrap() > 0);
        let manifest: Value = serde_json::from_str(&fs::read_to_string(legacy.join(MANIFEST)).unwrap()).unwrap();
        assert_eq!((manifest["version"].clone(), manifest["backfilled"].clone(), manifest["folder"].clone()), (json!(1), json!(true), json!(folder)));
        assert_eq!(manifest["files"].as_array().unwrap().len(), 4);
        assert!(!unfinished.join(MANIFEST).exists());
        // Moved and renamed: the path no longer matches, the fingerprints do.
        let moved = root.join("Episode 1 final");
        fs::rename(&folder, &moved).unwrap();
        fs::rename(moved.join("A.MOV"), moved.join("A1.MOV")).unwrap();
        fs::write(moved.join("B.MOV"), "edited").unwrap();
        fs::write(moved.join("C.MOV"), "c").unwrap();
        fs::remove_file(moved.join("M2.wav")).unwrap();
        let found = lookup(&env, &moved).unwrap();
        assert_eq!(found["analysis_dir"], json!(legacy));
        assert_eq!(found["folder"], json!(folder), "the folder path at analysis time");
        assert_eq!(found["diff"], json!({"unchanged":1,"new":1,"renamed":1,"modified":1,"removed":1}));
        // The best overlap wins: a newer analysis of the changed folder beats the older one.
        let newer = work_dir(&env, &moved);
        fs::create_dir_all(&newer).unwrap();
        fs::write(newer.join(MANIFEST), json!({"version":1,"folder":moved,"analyzed_at":9,"files":scan(&moved).unwrap()}).to_string()).unwrap();
        assert_eq!(lookup(&env, &moved).unwrap()["analysis_dir"], json!(newer));
        // Under half of an analysis's files present: not a match.
        fs::remove_dir_all(&newer).unwrap();
        fs::remove_file(moved.join("A1.MOV")).unwrap();
        assert_eq!(lookup(&env, &moved).unwrap(), Value::Null, "1 of 4 files is not enough overlap");
        fs::remove_dir_all(root).unwrap();
    }

    /// Device check against a real analysis: `APPA_REAL_FOOTAGE=<folder> APPA_REAL_ANALYSIS_ROOT=<data>/footage-analysis
    /// cargo test -p assembly-engine --lib real_folder_lookup -- --ignored --nocapture`. Reads the footage only;
    /// writes nothing but a backfilled manifest into a legacy analysis.
    #[test]
    #[ignore]
    fn real_folder_lookup() {
        let var = |key| PathBuf::from(std::env::var_os(key).unwrap_or_else(|| panic!("{key:?} is not set")));
        let env = Environment { helper_dir: PathBuf::new(), venv: PathBuf::new(), system_python: PathBuf::new(), data_root: var("APPA_REAL_ANALYSIS_ROOT") };
        let began = Instant::now();
        let found = lookup(&env, &var("APPA_REAL_FOOTAGE")).unwrap();
        println!("{found:#} in {:?}", began.elapsed());
    }
}
