//! The Tools library (2026-11-29): one catalog of every heavy job (Analysis, Enhance, Rendering, Other heavy jobs)
//! and every way to run it, for the Tools window (Window > Tools Library…), Chat and decision cards.
//!
//! The catalog is the router's `helpers/router/providers.json` (`appa.providers/2`); all the logic (time on this
//! machine, greyed reasons, DRAFT prices, installed or not, the user's defaults) lives in `router.py` so the router and
//! this view can never disagree. This module only runs it and the model manager:
//! - `tools.catalog {mediaMin?, detect?, job?}` (query): `router.py catalog`: sections > jobs > options for this
//!   machine (`job` = that job only, for Chat and decision cards). `detect` also looks for Ollama / LM Studio on this
//!   machine (127.0.0.1 only). Nothing is sent anywhere.
//! - `tools.cloudRender {sequence?}` (query): the "Render in the cloud" DEMO estimate for a sequence (default: the
//!   open one): its length, the footage files it would upload and their size, and the catalog's cloud-render option
//!   (time + estimated credits) for that length. Nothing is uploaded, rendered or charged.
//! - `tools.setDefault {job, option?}`: the user's default for a job (`<data dir>/tool-defaults.json`; no option =
//!   back to the usual pick). The router's route / plan (the Analysis panel's badges and runs) honor it.
//! - `tools.install {option}` / `tools.remove {option}`: download (sha256-checked) or delete the option's model
//!   through the model manager (`scripts/machine.mjs models`); only free-bundle models on its shelf, never one behind
//!   a sign-up.
//! - `tools.addOwn {kind: endpoint|local-app|plugin, name, baseUrl, model, jobs[] | folder}` / `tools.removeOwn {id}`:
//!   your own model (`<data dir>/tool-sources.json`): an OpenAI-compatible address, a local AI app, or an engine
//!   plug-in folder (`pack.json`). Nothing is contacted when it is added.
//!
//! Cloud options are DEMO: nothing here sends, uploads or charges anything.

use std::path::PathBuf;
use std::process::{Command, Stdio};

use serde_json::{Value, json};

use crate::commands::{CommandSpec, always, bad, bool_p, str_p};
use crate::{EngineError, Result, Session};

fn router_dir() -> Option<PathBuf> {
    crate::analysis_view::router_script().and_then(|s| s.parent().map(PathBuf::from))
}

/// `apps/editor` (the router sits in `apps/editor/helpers/router`).
fn editor_dir() -> Option<PathBuf> {
    router_dir().and_then(|d| d.parent()?.parent().map(PathBuf::from))
}

fn node() -> PathBuf {
    if let Some(n) = std::env::var_os("APPA_NODE_BIN").filter(|v| !v.is_empty()) {
        return n.into();
    }
    ["/opt/homebrew/bin/node", "/usr/local/bin/node"].iter().map(PathBuf::from).find(|p| p.is_file()).unwrap_or_else(|| "node".into())
}

fn run_json(mut cmd: Command, what: &str) -> Result<Value> {
    let out = cmd.stdin(Stdio::null()).output().map_err(|e| EngineError::Other(format!("{what}: could not start ({e})")))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let last = err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("failed").trim();
        return Err(EngineError::Other(format!("{what}: {}", last.strip_prefix("ValueError: ").unwrap_or(last))));
    }
    // the last JSON line (machine.mjs prints one; router.py prints one document)
    let text = String::from_utf8_lossy(&out.stdout);
    serde_json::from_str(text.trim())
        .or_else(|_| text.lines().rev().find_map(|l| serde_json::from_str(l.trim()).ok()).ok_or(()))
        .map_err(|_| EngineError::Other(format!("{what}: unreadable answer")))
}

fn router(args: &[&str]) -> Result<Value> {
    let script = crate::analysis_view::router_script()
        .ok_or_else(|| EngineError::Other("The tools catalog (helpers/router) is not installed; nothing was changed".into()))?;
    let mut cmd = Command::new(crate::analysis_view::python());
    cmd.arg("-I").arg(&script).args(args).env("PYTHONNOUSERSITE", "1");
    run_json(cmd, "Tools library")
}

/// The Tools window's data for this machine (see the module docs). `job` = one job only.
pub fn catalog(media_min: f64, detect: bool, job: Option<&str>) -> Result<Value> {
    let m = format!("{:.2}", media_min.clamp(0.1, 100_000.0));
    let mut args = vec!["catalog", "--media-min", &m];
    if detect {
        args.push("--detect");
    }
    if let Some(j) = job {
        args.extend(["--job", j]);
    }
    router(&args)
}

/// The catalog's cloud render option.
pub const CLOUD_RENDER_JOB: &str = "cloud-render";
pub const CLOUD_RENDER_OPTION: &str = "cloud.appa-render";

/// The footage files a sequence plays (following nested sequences), each once: (path, bytes; None = missing).
pub fn upload_files(p: &assembly_project::Project, seq: assembly_project::ItemId) -> Vec<(String, Option<u64>)> {
    let (_, used) = crate::project_manager::used_ranges(p, &[seq]);
    let mut out: Vec<(String, Option<u64>)> = Vec::new();
    for id in used {
        let Some((_, m, _)) = crate::clip_ops::media_root(p, id) else { continue };
        if let assembly_project::MediaRef::File { path } = &m.media
            && !out.iter().any(|(q, _)| q == path)
        {
            out.push((path.clone(), std::fs::metadata(path).ok().map(|md| md.len())));
        }
    }
    out
}

fn plural(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

/// The "Render in the cloud" DEMO estimate (see the module docs). Never sends anything.
pub fn cloud_render(s: &Session, seq: Option<assembly_project::ItemId>) -> Result<Value> {
    let seq = seq.or(s.state.active_sequence).ok_or(EngineError::NoSequence)?;
    let q = s.project.sequence(seq).ok_or_else(|| bad("tools.cloudRender", "not a sequence"))?;
    let seconds = q.duration().seconds().max(0.0);
    let files = upload_files(&s.project, seq);
    let bytes: u64 = files.iter().filter_map(|f| f.1).sum();
    let missing = files.iter().filter(|f| f.1.is_none()).count();
    let cat = catalog((seconds / 60.0).max(0.1), false, Some(CLOUD_RENDER_JOB))?;
    let job = cat["sections"].as_array().into_iter().flatten().flat_map(|x| x["jobs"].as_array().into_iter().flatten()).next().cloned().unwrap_or_default();
    let option = job["options"].as_array().into_iter().flatten().find(|o| o["id"] == CLOUD_RENDER_OPTION).cloned().unwrap_or_default();
    let mut upload = format!("the project and {} ({})", plural(files.len(), "footage file"), assembly_export::format_bytes(bytes));
    if missing > 0 {
        upload.push_str(&format!("; {} could not be found", plural(missing, "file")));
    }
    Ok(json!({
        "sequence": seq.0, "name": s.project.item(seq).map(|i| i.name.clone()).unwrap_or_default(),
        "seconds": (seconds * 100.0).round() / 100.0, "files": files.len(), "missing": missing, "uploadBytes": bytes,
        "upload": upload, "job": CLOUD_RENDER_JOB, "jobLabel": job["label"], "option": option, "demo": true,
        "sent": false,
    }))
}

/// When the user's choices last changed (`tool-defaults.json` / `tool-sources.json` in the data folder, written by
/// this module, Chat or the router), so views that show what runs (the Analysis badges) ask again. None = no file.
pub fn choices_stamp() -> Option<std::time::SystemTime> {
    let dir =
        std::env::var_os("APPA_TOOL_DEFAULTS").map(PathBuf::from).and_then(|p| p.parent().map(PathBuf::from)).or_else(crate::autosave::default_data_dir)?;
    ["tool-defaults.json", "tool-sources.json"].iter().filter_map(|f| std::fs::metadata(dir.join(f)).and_then(|m| m.modified()).ok()).max()
}

/// Make `option` the default for `job` (None = back to the usual pick). Returns `{path, defaults}`.
pub fn set_default(job: &str, option: Option<&str>) -> Result<Value> {
    match option {
        Some(o) => router(&["defaults", "set", "--tool", job, "--provider", o]),
        None => router(&["defaults", "clear", "--tool", job]),
    }
}

/// The model-manager model behind an option (`install.model` in providers.json), or why there is none.
pub fn model_of(option: &str) -> Result<String> {
    let path = router_dir().map(|d| d.join("providers.json")).ok_or_else(|| EngineError::Other("The tools catalog is not installed".into()))?;
    let doc: Value = serde_json::from_slice(&std::fs::read(&path).map_err(|e| EngineError::Other(format!("{}: {e}", path.display())))?)
        .map_err(|e| EngineError::Other(format!("{}: {e}", path.display())))?;
    let p = doc["providers"].as_array().into_iter().flatten().find(|p| p["id"] == option).ok_or_else(|| bad("tools.install", format!("no option {option}")))?;
    match (p["install"]["source"].as_str(), p["install"]["model"].as_str()) {
        (Some("model-manager"), Some(m)) => Ok(m.to_string()),
        (Some("not-offered"), _) => Err(EngineError::Other(format!(
            "{} has nothing to download yet: {}",
            p["name"].as_str().unwrap_or(option),
            p["install"]["reason"].as_str().unwrap_or("not offered")
        ))),
        _ => Err(EngineError::Other(format!(
            "{} has nothing to download (it is built in, part of the system, your own, or in the cloud)",
            p["name"].as_str().unwrap_or(option)
        ))),
    }
}

fn models(sub: &str, option: &str) -> Result<Value> {
    let model = model_of(option)?;
    let script = editor_dir()
        .map(|d| d.join("scripts/machine.mjs"))
        .filter(|p| p.is_file())
        .ok_or_else(|| EngineError::Other("The model manager (scripts/machine.mjs) is not installed".into()))?;
    let mut cmd = Command::new(node());
    cmd.arg(&script).args(["models", sub, &model, "--json"]);
    let mut v = run_json(cmd, if sub == "install" { "Install" } else { "Remove" })?;
    v["option"] = json!(option);
    Ok(v)
}

/// Download and check the option's model (blocks until done; the window runs it off the UI thread).
pub fn install(option: &str) -> Result<Value> {
    models("install", option)
}

/// Delete the option's model (files another model still uses are kept).
pub fn remove(option: &str) -> Result<Value> {
    models("delete", option)
}

/// Add your own model (see the module docs). Returns the stored entry.
pub fn add_own(p: &Value) -> Result<Value> {
    let entry = json!({
        "kind": p["kind"].as_str().unwrap_or("endpoint"),
        "name": p["name"], "base_url": p["baseUrl"], "model": p["model"], "tools": p["jobs"], "folder": p["folder"],
    });
    router(&["sources", "add", "--json", &entry.to_string()])
}

pub fn remove_own(id: &str) -> Result<Value> {
    router(&["sources", "remove", "--id", id])
}

fn need<'a>(cmd: &str, p: &'a Value, k: &str) -> Result<&'a str> {
    str_p(p, k).filter(|s| !s.is_empty()).ok_or_else(|| bad(cmd, format!("need `{k}`")))
}

pub(crate) fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: "tools.catalog",
            label: "Tools Library",
            menu: &[],
            shortcut: None,
            params: r#"{"mediaMin":number=10 (minutes of footage, for the times),"detect":bool=false (look for Ollama / LM Studio on this machine),"job":str? (one job id only, e.g. "transcribe")} -> {sections:[{id,label,jobs:[{id,label,default,chosen,options:[{id,name,runs this-computer|your-ai|our-cloud,size,time,price:{credits,status,text},systems,license,installed,works_here,blocked,can_install,can_remove,demo,is_default}]}]}],machine,local_apps,own}: every heavy job and every way to run it on this machine; read-only, nothing is sent"#,
            enabled: always,
            run: |_, p| {
                catalog(
                    p.get("mediaMin").and_then(Value::as_f64).unwrap_or(10.0),
                    bool_p(p, "detect").unwrap_or(false),
                    str_p(p, "job").filter(|j| !j.is_empty()),
                )
            },
            journal: false,
        },
        CommandSpec {
            id: "tools.cloudRender",
            label: "Cloud Render Estimate",
            menu: &[],
            shortcut: None,
            params: r#"{"sequence":id? (default: the open sequence)} -> {sequence,name,seconds,files,missing,uploadBytes,upload,job,option:{time,price:{credits,text,note}},demo:true,sent:false}: what rendering it in the Assembly Pro cloud would take (DEMO); nothing is uploaded, rendered or charged"#,
            enabled: always,
            run: |s, p| cloud_render(s, crate::commands::u64_p(p, "sequence").map(assembly_project::ItemId)),
            journal: false,
        },
        CommandSpec {
            id: "tools.setDefault",
            label: "Set Default Tool",
            menu: &[],
            shortcut: None,
            params: r#"{"job":str (a tools.catalog job id),"option":str? (an option id; none = back to the usual pick)} -> {path,defaults}: the user's default for that job, which the router then picks (Analysis badges and runs); a user setting, not part of the project"#,
            enabled: always,
            run: |_, p| set_default(need("tools.setDefault", p, "job")?, str_p(p, "option").filter(|s| !s.is_empty())),
            journal: false,
        },
        CommandSpec {
            id: "tools.install",
            label: "Install Tool",
            menu: &[],
            shortcut: None,
            params: r#"{"option":str (an option whose install source is the model manager)} -> {id,downloaded_bytes,reused_files,option}: downloads its free model and checks every byte (sha256); waits until done"#,
            enabled: always,
            run: |_, p| install(need("tools.install", p, "option")?),
            journal: false,
        },
        CommandSpec {
            id: "tools.remove",
            label: "Remove Tool",
            menu: &[],
            shortcut: None,
            params: r#"{"option":str} -> {id,freed_bytes,freed,option}: deletes the option's downloaded model (files another model uses are kept)"#,
            enabled: always,
            run: |_, p| remove(need("tools.remove", p, "option")?),
            journal: false,
        },
        CommandSpec {
            id: "tools.addOwn",
            label: "Add Your Own Model",
            menu: &[],
            shortcut: None,
            params: r#"{"kind":"endpoint"|"local-app"|"plugin","name":str?,"baseUrl":str (http://…, endpoint/local-app),"model":str (endpoint/local-app),"jobs":[str] (job ids it can do),"folder":str (plugin: a folder with pack.json)} -> {path,result}: adds it to the Tools library as "Your own AI"; nothing is contacted"#,
            enabled: always,
            run: |_, p| add_own(p),
            journal: false,
        },
        CommandSpec {
            id: "tools.removeOwn",
            label: "Remove Your Own Model",
            menu: &[],
            shortcut: None,
            params: r#"{"id":str (an own option id, or a plug-in folder)} -> {path,result:{removed}}"#,
            enabled: always,
            run: |_, p| remove_own(need("tools.removeOwn", p, "id")?),
            journal: false,
        },
    ]
}

#[cfg(test)]
#[path = "tools_library_tests.rs"]
mod tests;
