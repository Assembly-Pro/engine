//! `workflow.stages`: stage workflows (`appa.workflow` version 2, kind "stages") shown as named stages in the
//! Workflows tab. A run folder (one episode) keeps `workflow/workflow.json`; its `tools_dir` holds the workflow's
//! own runner, `stagerun.py`, which does the work and prints one JSON object per call. This command only checks
//! the folder, runs the runner and hands its JSON back. Contract: apps/editor/docs/workflow-tab-stages-20261124.md.
//!
//! Ops: find, status, set, reset, run (started in the background; poll status), export, import (unpacked here,
//! no code runs), image (a still under `workflow/stills/` as a data URL).

use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::commands::{CommandSpec, bad};
use crate::{Result, Session};

const CMD: &str = "workflow.stages";
const TIMEOUT: Duration = Duration::from_secs(60);
const MAX_IMAGE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_IMPORT_BYTES: u64 = 64 * 1024 * 1024;

/// Ops Chat may run (assistant_risk.rs): reading, and one reversible rule change. Running, exporting, importing and
/// stills stay with the Workflows tab's buttons.
pub const CHAT_READ_OPS: &[&str] = &["find", "status"];
pub const CHAT_CHANGE_OPS: &[&str] = &["set", "reset"];
pub const CHAT_REFUSED: &str = "Re-run from the Workflows tab: stages run only when you press Re-run.";

pub fn commands() -> Vec<CommandSpec> {
    vec![CommandSpec {
        id: "workflow.stages",
        label: "Stage workflow",
        menu: &[],
        shortcut: None,
        params: r#"{"op":"find|status|set|reset|run|export|import|image","project_path":str?,"run_dir":str?,"rule":str?,"value":any?,"stage":str?,"shorts":[n]?,"port":n?,"path":str?,"with_show":bool?,"dest":str?}"#,
        enabled: crate::commands::always,
        run: execute,
        journal: false,
    }]
}

fn execute(s: &mut Session, p: &Value) -> Result<Value> {
    let op = p["op"].as_str().ok_or_else(|| bad(CMD, "op is required"))?;
    match op {
        "find" => find(s, p),
        "status" => runner(&RunDir::open(s, p)?, &["status"]),
        "set" => {
            let run = RunDir::open(s, p)?;
            let rule = id(p, "rule")?;
            let value = p.get("value").ok_or_else(|| bad(CMD, "set needs a value"))?.to_string();
            runner(&run, &["set", &rule, &value])
        }
        "reset" => {
            let run = RunDir::open(s, p)?;
            runner(&run, &["reset", &id(p, "rule")?])
        }
        "run" => start(&RunDir::open(s, p)?, p),
        "export" => {
            let run = RunDir::open(s, p)?;
            let path = absolute(p, "path")?;
            let path = path.to_string_lossy();
            let mut args = vec!["export", &*path];
            if p["with_show"] == true {
                args.push("--with-show");
            }
            runner(&run, &args)
        }
        "import" => import(&absolute(p, "path")?, &absolute(p, "dest")?),
        "image" => image(&RunDir::open(s, p)?, p),
        other => Err(bad(CMD, format!("unknown op `{other}`"))),
    }
}

/// A run folder whose `workflow/workflow.json` is a stage workflow, with the folder holding its runner.
struct RunDir {
    dir: PathBuf,
    tools: PathBuf,
}

/// Where stage runners may run from: the folders in `ASSEMBLY_STAGE_TOOLS` (a path list the user or the app sets)
/// and `<engine data folder>/stage-workflows`. A run folder's `tools_dir` only picks a workflow package inside one of
/// them, so a run folder from someone else never names code to run.
pub const STAGE_TOOLS_ENV: &str = "ASSEMBLY_STAGE_TOOLS";

fn tool_roots(s: &Session) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = std::env::var_os(STAGE_TOOLS_ENV).map(|v| std::env::split_paths(&v).collect()).unwrap_or_default();
    roots.extend(s.data_dir.clone().or_else(crate::autosave::default_data_dir).map(|d| d.join("stage-workflows")));
    #[cfg(test)]
    roots.push(std::env::temp_dir());
    roots
}

/// `<tools>/stagerun.py` (real path, links resolved) when it lies inside one of `roots`.
fn trusted_runner(tools: &Path, roots: &[PathBuf]) -> std::result::Result<PathBuf, String> {
    let runner = tools.join("stagerun.py");
    let real = std::fs::canonicalize(&runner).map_err(|_| format!("no stagerun.py in {}", tools.display()))?;
    if roots.iter().filter(|r| r.is_absolute()).filter_map(|r| std::fs::canonicalize(r).ok()).any(|r| real.starts_with(r)) {
        return Ok(real);
    }
    Err(format!(
        "the workflow's tools ({}) are not in a folder allowed to run stage tools: put the workflow package in <engine data folder>/stage-workflows, or set {STAGE_TOOLS_ENV} to the folder that holds it",
        tools.display()
    ))
}

impl RunDir {
    fn open(s: &Session, p: &Value) -> Result<Self> {
        let dir = absolute(p, "run_dir")?;
        if !dir.is_dir() {
            return Err(bad(CMD, format!("run_dir {} is not a folder", dir.display())));
        }
        let workflow = read_workflow(&dir).map_err(|e| bad(CMD, e))?;
        let tools = workflow["tools_dir"].as_str().map(PathBuf::from).filter(|t| t.is_absolute()).ok_or_else(|| bad(CMD, "the workflow names no tools_dir"))?;
        let runner = trusted_runner(&tools, &tool_roots(s)).map_err(|e| bad(CMD, e))?;
        let tools = runner.parent().map(Path::to_path_buf).unwrap_or(tools);
        Ok(Self { dir, tools })
    }
    fn runner(&self, args: &[&str]) -> Command {
        let mut command = Command::new(if cfg!(windows) { "python" } else { "/usr/bin/python3" });
        command.arg(self.tools.join("stagerun.py")).arg(args[0]).arg(&self.dir).args(&args[1..]).stdin(Stdio::null());
        // A Finder-launched app has PATH=/usr/bin:/bin; the tools call ffmpeg.
        let path = std::env::var_os("PATH").unwrap_or_default();
        let dirs = ["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from).into_iter().chain(std::env::split_paths(&path));
        command.env("PATH", std::env::join_paths(dirs).unwrap_or(path));
        command
    }
}

/// `<dir>/workflow/workflow.json`, only when it is an `appa.workflow` version 2 of kind "stages".
fn read_workflow(dir: &Path) -> std::result::Result<Value, String> {
    let file = dir.join("workflow/workflow.json");
    let text = std::fs::read_to_string(&file).map_err(|e| format!("no stage workflow at {}: {e}", file.display()))?;
    let workflow: Value = serde_json::from_str(&text).map_err(|e| format!("{} is not JSON: {e}", file.display()))?;
    if workflow["format"] != "appa.workflow" || workflow["version"] != 2 || workflow["kind"] != "stages" {
        return Err(format!("{} is not a stage workflow (appa.workflow version 2, kind stages)", file.display()));
    }
    Ok(workflow)
}

fn absolute(p: &Value, key: &str) -> Result<PathBuf> {
    let path = p[key].as_str().filter(|s| !s.is_empty()).map(PathBuf::from).ok_or_else(|| bad(CMD, format!("{key} is required")))?;
    if !path.is_absolute() {
        return Err(bad(CMD, format!("{key} must be an absolute path")));
    }
    Ok(path)
}

/// A stage or rule id: plain letters, digits, `_`, `-` and `.`.
fn id(p: &Value, key: &str) -> Result<String> {
    p[key]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 128 && !s.starts_with('-') && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')))
        .map(str::to_owned)
        .ok_or_else(|| bad(CMD, format!("{key} must be a stage or rule id")))
}

/// `find`: the open project's folder (or `project_path`'s) holds `workflow/workflow.json`.
fn find(s: &Session, p: &Value) -> Result<Value> {
    let project = match p["project_path"].as_str() {
        Some(path) => PathBuf::from(path),
        None => match s.path.as_deref() {
            Some(path) => PathBuf::from(path),
            None => return Ok(json!({"ok":true,"found":false,"run_dir":null,"name":null})),
        },
    };
    if !project.is_absolute() {
        return Err(bad(CMD, "project_path must be an absolute path"));
    }
    let Some(dir) = project.parent() else { return Ok(json!({"ok":true,"found":false,"run_dir":null,"name":null})) };
    Ok(match read_workflow(dir) {
        Ok(workflow) => json!({"ok":true,"found":true,"run_dir":dir,"name":workflow["name"]}),
        Err(_) => json!({"ok":true,"found":false,"run_dir":null,"name":null}),
    })
}

/// Runs the runner and waits (up to a minute). Its answer is the last JSON line it printed (stdout, or the
/// `SystemExit(json)` it raises on stderr).
fn runner(run: &RunDir, args: &[&str]) -> Result<Value> {
    let mut command = run.runner(args);
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|e| crate::EngineError::Other(format!("cannot start the stage runner: {e}")))?;
    let pipe = |r: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut text = String::new();
            if let Some(mut r) = r {
                let _ = r.read_to_string(&mut text);
            }
            text
        })
    };
    let out = pipe(child.stdout.take().map(|r| Box::new(r) as Box<dyn Read + Send>));
    let err = pipe(child.stderr.take().map(|r| Box::new(r) as Box<dyn Read + Send>));
    let began = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if began.elapsed() > TIMEOUT => {
                let _ = child.kill();
                let _ = child.wait();
                return Ok(json!({"ok":false,"error":"the stage runner did not answer within 60 seconds"}));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => return Err(crate::EngineError::Other(e.to_string())),
        }
    }
    let (out, err) = (out.join().unwrap_or_default(), err.join().unwrap_or_default());
    Ok(last_json(&out).or_else(|| last_json(&err)).unwrap_or_else(|| {
        let tail: String = err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("no answer").chars().take(500).collect();
        json!({"ok":false,"error":format!("the stage runner failed: {tail}")})
    }))
}

fn last_json(text: &str) -> Option<Value> {
    text.lines().rev().find(|l| !l.trim().is_empty()).and_then(|l| serde_json::from_str::<Value>(l.trim()).ok()).filter(Value::is_object)
}

/// `run`: start the runner in the background (its output goes to `workflow/run-launch.log`); the tab polls status.
fn start(run: &RunDir, p: &Value) -> Result<Value> {
    let state: Value = std::fs::read_to_string(run.dir.join("workflow/state.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
    if !state["running"].is_null() {
        return Ok(json!({"ok":false,"error":format!("already running {}", state["running"]["stage"].as_str().unwrap_or("a stage"))}));
    }
    let stage = id(p, "stage")?;
    let mut args = vec!["run".to_owned(), stage];
    if let Some(port) = p.get("port").filter(|v| !v.is_null()) {
        let port = port.as_u64().filter(|n| (1..=65535).contains(n)).ok_or_else(|| bad(CMD, "port must be a port number"))?;
        args.extend(["--port".to_owned(), port.to_string()]);
    }
    if let Some(shorts) = p.get("shorts").filter(|v| !v.is_null()) {
        let list: Option<Vec<String>> = shorts.as_array().and_then(|a| a.iter().map(|n| n.as_u64().filter(|n| *n <= 999).map(|n| n.to_string())).collect());
        let list = list.filter(|l| !l.is_empty()).ok_or_else(|| bad(CMD, "shorts must be a list of short numbers"))?;
        args.extend(["--shorts".to_owned(), list.join(",")]);
    }
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(run.dir.join("workflow/run-launch.log"))
        .map_err(|e| crate::EngineError::Other(format!("cannot open run-launch.log: {e}")))?;
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut command = run.runner(&args);
    command.stdout(log.try_clone().map_err(|e| crate::EngineError::Other(e.to_string()))?).stderr(log);
    // Its own process group, so it is not stopped with the app's; a thread reaps it when it ends.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = command.spawn().map_err(|e| crate::EngineError::Other(format!("cannot start the stage runner: {e}")))?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(json!({"ok":true,"started":true}))
}

/// `image`: a still the runner made, only from `<run_dir>/workflow/stills/`.
fn image(run: &RunDir, p: &Value) -> Result<Value> {
    let path = PathBuf::from(p["path"].as_str().filter(|s| !s.is_empty()).ok_or_else(|| bad(CMD, "path is required"))?);
    let stills = run.dir.join("workflow/stills").canonicalize().map_err(|_| bad(CMD, "this run has no stills folder"))?;
    let file = (if path.is_absolute() { path } else { stills.join(path) }).canonicalize().map_err(|_| bad(CMD, "no such still"))?;
    if !file.starts_with(&stills) || !file.is_file() {
        return Err(bad(CMD, "only stills inside the run's workflow/stills folder can be shown"));
    }
    let mime = match file.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("png") => "image/png",
        _ => return Err(bad(CMD, "stills are JPEG or PNG files")),
    };
    if std::fs::metadata(&file).map_or(0, |m| m.len()) > MAX_IMAGE_BYTES {
        return Err(bad(CMD, "the still is larger than 16 MB"));
    }
    let bytes = std::fs::read(&file).map_err(|e| crate::EngineError::Other(e.to_string()))?;
    Ok(json!({"ok":true,"data_url":format!("data:{mime};base64,{}", assembly_project::gtemplate::base64_encode(&bytes))}))
}

/// `import`: unpack an exported stage workflow file (embedded tools + the workflow, and the show layer when it
/// carries one) into `dest`. Done here rather than by the file's own runner, so importing never runs its code.
fn import(src: &Path, dest: &Path) -> Result<Value> {
    let fail = |e: String| Ok(json!({"ok":false,"error":e}));
    if std::fs::metadata(src).map_or(0, |m| m.len()) > MAX_IMPORT_BYTES {
        return fail("the workflow file is larger than 64 MB".into());
    }
    let Some(mut workflow) = std::fs::read_to_string(src).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()) else {
        return fail(format!("cannot read {}", src.display()));
    };
    if workflow["format"] != "appa.workflow" || workflow["version"] != 2 || workflow["kind"] != "stages" {
        return fail("not a stage workflow file (appa.workflow version 2)".into());
    }
    let Some(wid) = workflow["id"].as_str().filter(|s| safe_name(s)).map(str::to_owned) else {
        return fail("the workflow has no usable id".into());
    };
    let Some(object) = workflow.as_object_mut() else { return fail("not a stage workflow file".into()) };
    let tools = object.remove("embedded_tools").unwrap_or(Value::Null);
    let show = object.remove("show").filter(Value::is_object);
    let stages = object.get("stages").and_then(Value::as_array).map_or(0, Vec::len);
    // Check every file name before writing anything.
    let mut files = Vec::new();
    for (rel, data) in tools.as_object().into_iter().flatten() {
        let rel_path = Path::new(rel);
        if rel.is_empty() || !rel_path.components().all(|c| matches!(c, Component::Normal(_))) {
            return fail(format!("unsafe path {rel}"));
        }
        let Some(bytes) = data.as_str().and_then(assembly_project::gtemplate::base64_decode) else {
            return fail(format!("{rel} is not base64"));
        };
        files.push((dest.join(rel_path), bytes));
    }
    let io = |e: std::io::Error| crate::EngineError::Other(format!("cannot write the workflow package: {e}"));
    std::fs::create_dir_all(dest).map_err(io)?;
    for (path, bytes) in files {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(io)?;
        }
        std::fs::write(&path, bytes).map_err(io)?;
    }
    let pretty = |v: &Value| serde_json::to_string_pretty(v).unwrap_or_default() + "\n";
    std::fs::write(dest.join(format!("{wid}.appa-workflow.json")), pretty(&workflow)).map_err(io)?;
    if let Some(show) = &show {
        let name = show["id"].as_str().filter(|s| safe_name(s)).unwrap_or("show");
        std::fs::write(dest.join(format!("{name}.show.json")), pretty(show)).map_err(io)?;
    }
    Ok(json!({"ok":true,"package":dest,"stages":stages,"show":show.is_some()}))
}

fn safe_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128 && !s.starts_with('.') && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

/// Chat's parameters for an op it may run: exactly these keys (assistant_risk.rs).
pub fn chat_keys(op: &str) -> &'static [&'static str] {
    match op {
        "find" => &["op", "project_path"],
        "status" => &["op", "run_dir"],
        "set" => &["op", "run_dir", "rule", "value"],
        "reset" => &["op", "run_dir", "rule"],
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("appa-stages-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("workflow/stills")).expect("dir");
        dir
    }

    fn run(s: &mut Session, p: Value) -> std::result::Result<Value, String> {
        execute(s, &p).map_err(|e| e.to_string())
    }

    #[test]
    fn a_v1_graph_or_a_missing_workflow_is_refused() {
        let mut s = Session::default();
        let dir = temp("v1");
        let status = json!({"op":"status","run_dir":dir});
        assert!(run(&mut s, status.clone()).is_err_and(|e| e.contains("no stage workflow")));
        std::fs::write(dir.join("workflow/workflow.json"), r#"{"format":"appa.workflow","version":1,"nodes":[]}"#).expect("write");
        assert!(run(&mut s, status.clone()).is_err_and(|e| e.contains("not a stage workflow")));
        assert!(run(&mut s, json!({"op":"status","run_dir":"relative/run"})).is_err_and(|e| e.contains("absolute")));
        // A v2 stage workflow whose tools folder has no runner.
        std::fs::write(dir.join("workflow/workflow.json"), json!({"format":"appa.workflow","version":2,"kind":"stages","tools_dir":dir}).to_string())
            .expect("write");
        assert!(run(&mut s, status).is_err_and(|e| e.contains("stagerun.py")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_runner_outside_the_allowed_folders_never_runs() {
        let dir = temp("roots");
        let (allowed, other) = (dir.join("allowed/pkg"), dir.join("elsewhere"));
        for d in [&allowed, &other] {
            std::fs::create_dir_all(d).expect("dir");
            std::fs::write(d.join("stagerun.py"), "").expect("runner");
        }
        let roots = [dir.join("allowed")];
        assert!(trusted_runner(&allowed, &roots).is_ok_and(|r| r.ends_with("pkg/stagerun.py")));
        assert!(trusted_runner(&other, &roots).is_err_and(|e| e.contains(STAGE_TOOLS_ENV)));
        assert!(trusted_runner(&other, &[]).is_err(), "no folder configured: nothing runs");
        assert!(trusted_runner(&allowed.join("../../elsewhere"), &roots).is_err(), "a path that climbs out");
        #[cfg(unix)]
        {
            // a link inside the allowed folder that points out of it
            std::os::unix::fs::symlink(&other, dir.join("allowed/link")).expect("link");
            assert!(trusted_runner(&dir.join("allowed/link"), &roots).is_err());
        }
        assert!(trusted_runner(&dir.join("allowed/none"), &roots).is_err_and(|e| e.contains("no stagerun.py")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn image_refuses_paths_outside_the_stills_folder() {
        let mut s = Session::default();
        let dir = temp("image");
        std::fs::write(dir.join("stagerun.py"), "").expect("runner");
        std::fs::write(dir.join("workflow/workflow.json"), json!({"format":"appa.workflow","version":2,"kind":"stages","tools_dir":dir}).to_string())
            .expect("write");
        std::fs::write(dir.join("workflow/stills/a.jpg"), [0xff, 0xd8, 0xff]).expect("still");
        std::fs::write(dir.join("secret.jpg"), [0xff, 0xd8]).expect("outside");
        let ok = run(&mut s, json!({"op":"image","run_dir":dir,"path":"a.jpg"})).expect("still");
        assert_eq!(ok["data_url"], "data:image/jpeg;base64,/9j/");
        let ok = run(&mut s, json!({"op":"image","run_dir":dir,"path":dir.join("workflow/stills/a.jpg")})).expect("absolute still");
        assert_eq!(ok["ok"], true);
        for path in [json!("../../secret.jpg"), json!(dir.join("secret.jpg")), json!(dir.join("workflow/stills/../../secret.jpg"))] {
            assert!(run(&mut s, json!({"op":"image","run_dir":dir,"path":path})).is_err_and(|e| e.contains("stills")), "{path}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn find_on_a_folder_without_a_workflow_finds_nothing() {
        let mut s = Session::default();
        let dir = temp("find");
        let project = dir.join("ep.fcproj");
        let none = run(&mut s, json!({"op":"find","project_path":project})).expect("find");
        assert_eq!((none["ok"].clone(), none["found"].clone()), (json!(true), json!(false)));
        std::fs::write(dir.join("workflow/workflow.json"), r#"{"format":"appa.workflow","version":2,"kind":"stages","name":"Car podcast shorts"}"#)
            .expect("write");
        let found = run(&mut s, json!({"op":"find","project_path":project})).expect("find");
        assert_eq!((found["found"].clone(), found["name"].clone()), (json!(true), json!("Car podcast shorts")));
        assert_eq!(found["run_dir"], json!(dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A stand-in runner: the answer is its last JSON line (stdout, or the SystemExit JSON on stderr).
    #[cfg(unix)]
    #[test]
    fn the_runner_answer_is_its_last_json_line_and_run_refuses_while_running() {
        let mut s = Session::default();
        let dir = temp("runner");
        std::fs::write(
            dir.join("stagerun.py"),
            "import sys, json\nif sys.argv[1] == 'reset': raise SystemExit(json.dumps({'ok': False, 'error': 'no rule x'}))\nprint('noise')\nprint(json.dumps({'ok': True, 'argv': sys.argv[1:]}))\n",
        )
        .expect("runner");
        std::fs::write(dir.join("workflow/workflow.json"), json!({"format":"appa.workflow","version":2,"kind":"stages","tools_dir":dir}).to_string())
            .expect("write");
        let out = run(&mut s, json!({"op":"set","run_dir":dir,"rule":"caption.size","value":{"a":1}})).expect("set");
        assert_eq!(out["argv"], json!(["set", dir.to_string_lossy(), "caption.size", "{\"a\":1}"]));
        let out = run(&mut s, json!({"op":"reset","run_dir":dir,"rule":"x"})).expect("reset");
        assert_eq!(out, json!({"ok":false,"error":"no rule x"}));
        assert!(run(&mut s, json!({"op":"reset","run_dir":dir,"rule":"--evil"})).is_err());
        std::fs::write(dir.join("workflow/state.json"), r#"{"running":{"stage":"captions"}}"#).expect("state");
        let out = run(&mut s, json!({"op":"run","run_dir":dir,"stage":"captions"})).expect("run");
        assert_eq!(out, json!({"ok":false,"error":"already running captions"}));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_refuses_paths_that_leave_the_package() {
        let dir = temp("import");
        let file = dir.join("wf.json");
        let bad_file = json!({"format":"appa.workflow","version":2,"kind":"stages","id":"w","stages":[],"embedded_tools":{"../evil.py":"eA=="}});
        std::fs::write(&file, bad_file.to_string()).expect("write");
        let out = import(&file, &dir.join("pkg")).expect("import");
        assert!(out["error"].as_str().is_some_and(|e| e.contains("unsafe")), "{out}");
        assert!(!dir.join("evil.py").exists() && !dir.join("pkg").exists());
        let good = json!({"format":"appa.workflow","version":2,"kind":"stages","id":"w","stages":[{}],"embedded_tools":{"tools/a.py":"eA=="}});
        std::fs::write(&file, good.to_string()).expect("write");
        let out = import(&file, &dir.join("pkg")).expect("import");
        assert_eq!((out["ok"].clone(), out["stages"].clone()), (json!(true), json!(1)));
        assert_eq!(std::fs::read(dir.join("pkg/tools/a.py")).expect("tool"), b"x");
        assert!(dir.join("pkg/w.appa-workflow.json").is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
