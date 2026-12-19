//! Enhance: one button per tool that changes footage (smooth a voice,
//! stabilize, key a green screen, ...). Free tools run on this machine; paid ones only show a DEMO card.
//!
//! - `enhance.tools {mediaMin?}` (query): the menu. It comes from the local Enhance helper
//!   (`<Assembly Pro>/helpers/enhance/enhance.py menu`, or `APPA_ENHANCE_HOME`; source in the outer repo
//!   `apps/editor/helpers/enhance/`), which asks the router + this machine's hardware profile for the times and
//!   credits. Without the helper the built-in list (`enhance_menu.json`, estimates) is used and `source` says so.
//! - `enhance.run {tool, clip?, ref?, wait?}`: a free tool processes the clip's used range (its linked partner
//!   too) with the helper in a background job (`jobs.list` / `jobs.cancel`). When it finishes, in one Undo step,
//!   the sequence is copied as the next version of its edit (product rule: every variant is a version) with
//!   `appa.versionName` = what the tool did and `appa.versionNote` = tool + provider, and the copy's clip plays the
//!   processed file instead (slow motion goes on a new track above, at its full slowed length). A tool with two
//!   local providers makes two options of one version (same parent, `appa.option` A and B). The processed file is
//!   an intermediate beside the project (`Enhance/`), never an export, and the original footage is never touched.
//!   A paid tool (or a bring-your-own model that is not installed) changes nothing and answers
//!   `{status:"needs-credits", card, demo:true}`; nothing is ever sent or charged.
//! - `enhance.<tool>` (Clip ▸ Enhance menu, one item per tool): `enhance.run` for that tool.
//!
//! The user's Tools Library defaults (`tool-defaults.json`, Tools library 2026-11-29) are read by the helper's menu:
//! a default it can run is the only provider (`runs_with`), a cloud default shows its DEMO card, and a default with no
//! runner in the app yet (`no_runner`) makes `enhance.run` refuse with that plain line instead of running another.

use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use assembly_project::{ClipId, ItemId, ItemKind, MediaRef};
use assembly_time::Tick;
use serde_json::{Value, json};

use crate::commands::{CommandSpec, always, bad, bool_p, has_seq, str_p, u64_p};
use crate::{EngineError, Result, Session};

const BUILT_IN: &str = include_str!("enhance_menu.json");
/// Longest clip range one Enhance job processes (20 minutes).
const MAX_SECONDS: f64 = 1200.0;
/// The tool whose result is longer than the clip: it goes on its own track above.
const SLOW_MO: &str = "frame-interpolate";

/// The local Enhance helper: a Python CLI (stdlib only) that shells out to ffmpeg and the local models.
#[derive(Clone, Debug)]
pub struct Helper {
    pub python: PathBuf,
    pub script: PathBuf,
}

impl Helper {
    pub fn find() -> Option<Self> {
        let home = std::env::var_os("APPA_ENHANCE_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| crate::autosave::assembly_pro_dir().map(|d| d.join("helpers/enhance")))?;
        let script = home.join("enhance.py");
        if !script.is_file() {
            return None;
        }
        let python = std::env::var_os("APPA_ENHANCE_PYTHON").filter(|v| !v.is_empty()).map(PathBuf::from).unwrap_or_else(|| {
            ["/usr/bin/python3", "/opt/homebrew/bin/python3", "/usr/local/bin/python3"]
                .iter()
                .map(PathBuf::from)
                .find(|p| p.is_file())
                .unwrap_or_else(|| "python3".into())
        });
        Some(Helper { python, script })
    }
}

/// The menu: the helper's, else the built-in one. Never fails.
pub fn menu(media_min: Option<f64>) -> Value {
    let built_in = || serde_json::from_str::<Value>(BUILT_IN).unwrap_or_else(|_| json!({"tools": [], "source": "built-in"}));
    let Some(h) = Helper::find() else { return built_in() };
    let mut cmd = std::process::Command::new(&h.python);
    cmd.arg("-I").arg(&h.script).arg("menu");
    if let Some(m) = media_min.filter(|m| m.is_finite() && *m > 0.0) {
        cmd.args(["--media-min", &format!("{m:.2}")]);
    }
    let out = cmd.env("PYTHONNOUSERSITE", "1").stdin(std::process::Stdio::null()).output();
    match out.ok().filter(|o| o.status.success()).and_then(|o| serde_json::from_slice::<Value>(&o.stdout).ok()) {
        Some(v) if v["tools"].is_array() => v,
        _ => {
            let mut v = built_in();
            v["warning"] = json!("The Enhance helper did not answer; showing the built-in list");
            v
        }
    }
}

fn find_tool(menu: &Value, tool: &str) -> Option<Value> {
    menu["tools"].as_array()?.iter().find(|t| t["tool"].as_str() == Some(tool)).cloned()
}

/// The DEMO card's line, from the card or from the router's numbers.
pub fn card_text(tool: &Value) -> String {
    let c = &tool["card"];
    if let Some(t) = c["text"].as_str() {
        return t.to_string();
    }
    let laptop = c["laptop"].as_str().unwrap_or("not possible");
    let cloud = c["cloud"].as_str().unwrap_or("a few minutes");
    let credits = c["credits"].as_f64().map(|n| format!("{n:.0}")).unwrap_or_else(|| "?".into());
    format!("Your laptop: {laptop}. Send to Assembly Pro: {cloud}, {credits} credits")
}

fn needs_credits(tool: &Value, reason: &str) -> Value {
    json!({
        "status": "needs-credits", "tool": tool["tool"], "label": tool["label"], "demo": true, "changed": false,
        "reason": reason, "card": {"text": card_text(tool), "laptop": tool["card"]["laptop"], "cloud": tool["card"]["cloud"],
        "credits": tool["card"]["credits"], "demo": true, "note": "DEMO: nothing is sent or charged"}
    })
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// ------------------------------------------------------------------------------------ commands

/// Where the per-tool commands sit in the menu bar: Clip > Enhance (back 2026-11-30 with the Enhance tab; the
/// tab and the clip's right-click Enhance submenu are the other two ways in, never Chat's toolbar).
const TOOL_MENU: &[&str] = &["Clip", "Enhance"];

macro_rules! tool_cmd {
    ($id:literal, $label:literal, $tool:literal) => {
        CommandSpec {
            id: $id,
            label: $label,
            menu: TOOL_MENU,
            shortcut: None,
            params: r#"{"clip":id?,"ref":id? (color match: the clip to match),"wait":bool=false} = enhance.run for this tool"#,
            enabled: has_seq,
            run: |s, p| {
                let mut p = p.clone();
                if let Some(o) = p.as_object_mut() {
                    o.insert("tool".into(), json!($tool));
                } else {
                    p = json!({"tool": $tool});
                }
                run(s, &p)
            },
            journal: true,
        }
    };
}

pub(crate) fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: "enhance.tools",
            label: "Enhance Tools",
            menu: &[],
            shortcut: None,
            params: r#"{"mediaMin":number? (minutes of footage, for the times)} -> {tools:[{tool,label,button,what,group,grade,kind free|byo|paid,providers,card,default?,runs_with? ("FFmpeg denoise + loudness (your default)"),no_runner?}],source,demo}"#,
            enabled: always,
            run: |_, p| Ok(menu(p.get("mediaMin").and_then(Value::as_f64))),
            journal: false,
        },
        CommandSpec {
            id: "enhance.run",
            label: "Enhance",
            menu: &[],
            shortcut: None,
            params: r#"{"tool":str (an enhance.tools id),"clip":id? (default: the selected clip, else the clip under the playhead on V1),"ref":id? (color match),"wait":bool=false} free: background job, then the next version of the edit (two providers = options A/B); paid: {status:"needs-credits",card,demo:true}, nothing changes"#,
            enabled: has_seq,
            run,
            journal: true,
        },
        tool_cmd!("enhance.smoothVoice", "Smooth Voice", "voice-clean"),
        tool_cmd!("enhance.evenLoudness", "Even Out Loudness", "loudness-normalize"),
        tool_cmd!("enhance.isolateVoice", "Isolate Voice", "voice-isolate"),
        tool_cmd!("enhance.greenScreen", "Key Green Screen", "green-screen-key"),
        tool_cmd!("enhance.blurBackground", "Blur Background", "bg-blur"),
        tool_cmd!("enhance.stabilize", "Stabilize", "stabilize"),
        tool_cmd!("enhance.slowMotion", "Slow Motion 2x", "frame-interpolate"),
        tool_cmd!("enhance.matchColor", "Match Color", "color-match"),
        tool_cmd!("enhance.upscale", "Upscale (Assembly Pro)", "upscale"),
        tool_cmd!("enhance.eyeContact", "Fix Eye Contact (Assembly Pro)", "eye-contact"),
        tool_cmd!("enhance.removeObject", "Remove an Object (Assembly Pro)", "object-remove"),
    ]
}

// ------------------------------------------------------------------------------------ run

/// A running Enhance job; applied by [`poll`] when it finishes.
pub struct PendingEnhance {
    pub job: u64,
    pub seq: ItemId,
    pub clip: ClipId,
    pub tool: String,
    pub label: String,
    /// (provider id, version name, note, option letter, output file)
    pub outputs: Vec<(String, String, String, String, PathBuf)>,
    pub result: Arc<Mutex<Option<std::result::Result<(), String>>>>,
}

fn media_path(s: &Session, item: ItemId) -> Option<String> {
    match &s.project.item(item)?.kind {
        ItemKind::Media(m) => match &m.media {
            MediaRef::File { path } => Some(path.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// The clip: `clip`, else the first selected clip, else the clip under the playhead on V1, else on A1.
fn target_clip(s: &Session, p: &Value) -> Result<ClipId> {
    const CMD: &str = "enhance.run";
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let on_seq = |c: ClipId| q.find_item(c).is_some();
    match u64_p(p, "clip").map(ClipId) {
        Some(c) if on_seq(c) => Ok(c),
        Some(c) => Err(bad(CMD, format!("clip {} is not on this sequence", c.0))),
        None => s
            .state
            .selection
            .iter()
            .copied()
            .find(|c| on_seq(*c))
            .or_else(|| q.video_tracks.first().and_then(|t| t.item_at(s.playhead())).map(|it| it.id))
            .or_else(|| q.audio_tracks.first().and_then(|t| t.item_at(s.playhead())).map(|it| it.id))
            .ok_or_else(|| bad(CMD, "select a clip, or put the playhead over the clip on V1")),
    }
}

/// Where processed files go: beside the saved project ("Enhance/"), else in the Assembly Pro folder.
fn output_root(s: &Session) -> Result<PathBuf> {
    if let Some(dir) = crate::media_import::project_folder(s) {
        return Ok(dir.join("Enhance"));
    }
    crate::autosave::assembly_pro_dir().map(|d| d.join("enhance")).ok_or_else(|| EngineError::Other("No per-user Assembly Pro folder is available".into()))
}

fn slug(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect()
}

pub(crate) fn run(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "enhance.run";
    poll(s);
    let name = str_p(p, "tool").map(str::trim).filter(|t| !t.is_empty()).ok_or_else(|| bad(CMD, "need `tool` (see enhance.tools)"))?.to_string();
    let menu = menu(None);
    let tool = find_tool(&menu, &name).ok_or_else(|| bad(CMD, format!("no Enhance tool `{name}` (see enhance.tools)")))?;
    let kind = tool["kind"].as_str().unwrap_or("paid");
    if let Some(msg) = tool["no_runner"].as_str() {
        // the user's Tools Library default for this tool has no runner yet: say so, never run another one instead
        s.toast(msg.to_string());
        return Err(EngineError::Other(msg.to_string()));
    }
    if kind == "paid" {
        let r = needs_credits(&tool, "This tool runs on Assembly Pro's computers");
        // the Clip > Enhance menu has no card of its own: the card line shows as a toast
        s.toast(format!("DEMO: {}. Nothing is sent or charged.", card_text(&tool)));
        return Ok(r);
    }
    let helper = Helper::find();
    if kind == "byo" && helper.is_none() {
        s.toast(format!("DEMO: {}. Nothing is sent or charged.", card_text(&tool)));
        return Ok(needs_credits(&tool, tool["byo_note"].as_str().or(tool["note"].as_str()).unwrap_or("Bring your own model, or send it to Assembly Pro")));
    }
    let helper = helper.ok_or_else(|| {
        EngineError::Other("Enhance needs its local helper (apps/editor/helpers/enhance; set APPA_ENHANCE_HOME or install it to <Assembly Pro>/helpers/enhance). Nothing was changed.".into())
    })?;
    let seq = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    if s.enhance_jobs.iter().any(|j| j.seq == seq) {
        return Err(EngineError::Other("An Enhance job is already running on this sequence".into()));
    }
    let clip = target_clip(s, p)?;
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let it = q.find_item(clip).map(|(_, it)| it.clone()).ok_or_else(|| bad(CMD, "no such clip"))?;
    let src = media_path(s, it.item).ok_or_else(|| bad(CMD, "the clip has no footage file to enhance"))?;
    let start = it.source_in.seconds().max(0.0);
    let dur = (it.duration.seconds() * it.speed.abs().max(0.01)).min(MAX_SECONDS);
    if !dur.is_finite() || dur <= 0.0 {
        return Err(bad(CMD, "the clip is empty"));
    }
    let reference = match u64_p(p, "ref").map(ClipId) {
        Some(r) => {
            let (_, ri) = q.find_item(r).ok_or_else(|| bad(CMD, format!("ref clip {} is not on this sequence", r.0)))?;
            Some(media_path(s, ri.item).ok_or_else(|| bad(CMD, "the reference clip has no footage file"))?)
        }
        None if tool["needs_ref"].as_bool() == Some(true) => return Err(bad(CMD, "color match needs `ref`: the clip whose color to match")),
        None => None,
    };
    let providers: Vec<Value> = tool["providers"].as_array().cloned().unwrap_or_default();
    if providers.is_empty() {
        return Ok(needs_credits(&tool, "No local provider for this tool"));
    }
    let ext = Path::new(&src).extension().and_then(|e| e.to_str()).unwrap_or("mov").to_ascii_lowercase();
    let ext = if name == "green-screen-key" || name == "bg-blur" { "mov".to_string() } else { ext };
    let dir = output_root(s)?;
    std::fs::create_dir_all(&dir).map_err(|e| EngineError::Other(format!("{}: {e}", dir.display())))?;
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let stem = Path::new(&src).file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "clip".into());
    let label = tool["label"].as_str().unwrap_or(&name).to_string();
    let outputs: Vec<(String, String, String, String, PathBuf)> = providers
        .iter()
        .take(2)
        .enumerate()
        .map(|(i, pv)| {
            let id = pv["id"].as_str().unwrap_or("local").to_string();
            let vname = pv["version_name"].as_str().unwrap_or(&label).to_string();
            let note = pv["note"].as_str().map(str::to_owned).unwrap_or_else(|| format!("{label}: {id}"));
            let letter =
                if providers.len() > 1 { pv["option"].as_str().map(str::to_owned).unwrap_or_else(|| ["A", "B"][i.min(1)].into()) } else { String::new() };
            let file = dir.join(format!("{}-{}-{}-clip{}-{stamp}.{ext}", slug(&stem), slug(&name), slug(&id), it.id.0));
            (id, vname, note, letter, file)
        })
        .collect();
    let wait = bool_p(p, "wait").unwrap_or(false);
    let job_id = s.jobs.iter().map(|j| j.id).max().unwrap_or(0) + 1;
    let job = crate::Job { id: job_id, label: format!("{label} ({})", it.name), progress: Default::default(), result: Default::default() };
    job.progress.total.store(1000, Ordering::Relaxed);
    let result: Arc<Mutex<Option<std::result::Result<(), String>>>> = Arc::default();
    let (prog, res, out) = (job.progress.clone(), job.result.clone(), result.clone());
    let (tool_id, work) = (name.clone(), outputs.clone());
    let body = move || {
        let t0 = web_time::Instant::now();
        let n = work.len().max(1) as u64;
        let mut r = Ok(());
        for (k, (provider, _, _, _, file)) in work.iter().enumerate() {
            r = process(&helper, &tool_id, provider, &src, file, start, dur, reference.as_deref(), &prog, k as u64 * 1000 / n, 1000 / n);
            if r.is_err() {
                break;
            }
        }
        let secs = t0.elapsed().as_secs_f64();
        *lock(&prog.status) = match &r {
            Ok(()) => format!("Enhance ready ({secs:.0} s)"),
            Err(e) if e == "stopped" => "Stopped: nothing was changed".into(),
            Err(e) => e.clone(),
        };
        if r.is_err() {
            for (_, _, _, _, f) in &work {
                let _ = std::fs::remove_file(f);
            }
        }
        *lock(&res) = Some(match &r {
            Ok(()) => Ok(assembly_export::Report {
                renderer: String::new(),
                decode_ahead: None,
                path: work.first().map(|w| w.4.to_string_lossy().into_owned()).unwrap_or_default(),
                frames: 0,
                seconds: secs,
                bytes: 0,
                render_fps: 0.0,
                extra_files: Vec::new(),
            }),
            Err(e) => Err(e.clone()),
        });
        *lock(&out) = Some(r);
        prog.finished.store(true, Ordering::Relaxed);
    };
    let body = crate::export_tools::guard_job(job.progress.clone(), job.result.clone(), body);
    s.jobs.push(job);
    s.enhance_jobs.push(PendingEnhance { job: job_id, seq, clip, tool: name.clone(), label: label.clone(), outputs, result });
    if wait || cfg!(target_arch = "wasm32") {
        body();
        let pj = s.enhance_jobs.iter().position(|j| j.job == job_id).map(|i| s.enhance_jobs.remove(i)).ok_or_else(|| EngineError::Other("job lost".into()))?;
        match lock(&pj.result).take() {
            Some(Ok(())) => {}
            Some(Err(e)) => return Err(EngineError::Other(e)),
            None => return Err(EngineError::Other("the Enhance job gave no result".into())),
        }
        let mut r = apply(s, &pj)?;
        r["job"] = json!(job_id);
        return Ok(r);
    }
    std::thread::Builder::new().name("assembly-enhance".into()).spawn(body).map_err(|e| EngineError::Other(e.to_string()))?;
    Ok(
        json!({"job": job_id, "status": "running", "tool": name, "label": label, "providers": s.enhance_jobs.last().map(|j| j.outputs.iter().map(|o| o.0.clone()).collect::<Vec<_>>())}),
    )
}

/// The job body for one provider (background thread): run the helper, which prints `progress <0..1>` on stderr and
/// one JSON line on stdout.
#[allow(clippy::too_many_arguments)]
fn process(
    helper: &Helper,
    tool: &str,
    provider: &str,
    src: &str,
    out: &Path,
    start: f64,
    dur: f64,
    reference: Option<&str>,
    prog: &Arc<assembly_export::Progress>,
    base: u64,
    share: u64,
) -> std::result::Result<(), String> {
    let mut cmd = std::process::Command::new(&helper.python);
    cmd.arg("-I").arg(&helper.script).args(["run", "--tool", tool, "--provider", provider, "--in", src]);
    cmd.arg("--out").arg(out).args(["--start", &format!("{start:.3}"), "--dur", &format!("{dur:.3}")]);
    if let Some(r) = reference {
        cmd.args(["--ref", r]);
    }
    let mut child = cmd
        .env("PYTHONNOUSERSITE", "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("Could not start the Enhance helper ({}): {e}", helper.python.display()))?;
    let out_pipe = child.stdout.take();
    let out_text = std::thread::spawn(move || {
        let mut t = String::new();
        if let Some(mut o) = out_pipe {
            let _ = std::io::Read::read_to_string(&mut o, &mut t);
        }
        t
    });
    let err = child.stderr.take().ok_or("no helper output")?;
    let child = Arc::new(Mutex::new(child));
    let finished = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let watch = {
        let (child, finished, prog) = (child.clone(), finished.clone(), prog.clone());
        std::thread::spawn(move || {
            while !finished.load(Ordering::Relaxed) {
                if prog.cancel.load(Ordering::Relaxed) {
                    let _ = lock(&child).kill();
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        })
    };
    let mut last_err = String::new();
    for line in std::io::BufReader::new(err).lines().map_while(std::result::Result::ok) {
        if let Some(f) = line.trim().strip_prefix("progress ").and_then(|f| f.trim().parse::<f64>().ok()) {
            prog.done.store(base + (share as f64 * f.clamp(0.0, 1.0)) as u64, Ordering::Relaxed);
            *lock(&prog.status) = format!("{provider}: {:.0}%", f.clamp(0.0, 1.0) * 100.0);
        } else if !line.trim().is_empty() {
            last_err = line;
        }
    }
    let status = lock(&child).wait().map_err(|e| e.to_string());
    finished.store(true, Ordering::Relaxed);
    let _ = watch.join();
    let status = status?;
    if prog.cancel.load(Ordering::Relaxed) {
        return Err("stopped".into());
    }
    let text = out_text.join().unwrap_or_default();
    let reply = text.lines().rev().find_map(|l| serde_json::from_str::<Value>(l).ok());
    match reply {
        Some(v) if v["ok"].as_bool() == Some(true) && status.success() && out.is_file() => Ok(()),
        Some(v) => Err(format!("Enhance failed: {}", v["error"].as_str().unwrap_or("no message"))),
        None => Err(format!("Enhance failed: {}", if last_err.is_empty() { "the helper gave no answer" } else { &last_err })),
    }
}

/// Apply finished jobs (one Undo each) and drop finished / cancelled ones. Called once per UI frame.
pub fn poll(s: &mut Session) {
    let mut i = 0;
    while i < s.enhance_jobs.len() {
        let job = s.jobs.iter().find(|j| j.id == s.enhance_jobs[i].job);
        let finished = job.is_none_or(|j| j.progress.finished.load(Ordering::Relaxed));
        let cancelled = job.is_some_and(|j| j.progress.cancel.load(Ordering::Relaxed));
        if !finished {
            i += 1;
            continue;
        }
        let pj = s.enhance_jobs.remove(i);
        let ok = matches!(lock(&pj.result).take(), Some(Ok(()))) && !cancelled;
        if !ok {
            continue;
        }
        match apply(s, &pj) {
            Ok(r) => s.toast(format!(
                "{} ready: {}",
                pj.label,
                r["labels"].as_array().map(|l| l.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")).unwrap_or_default()
            )),
            Err(e) => s.error_toast("enhance.run", format!("{}: {e}", pj.label)),
        }
    }
}

/// In one Undo step: for each processed file, copy the job's sequence as a new version of its edit (two files =
/// options A and B made from the same version), and in the copy point the clip and its linked partners at the
/// processed file (slow motion: a new track above with the slowed clip). The edit's one tab shows the newest.
pub(crate) fn apply(s: &mut Session, pj: &PendingEnhance) -> Result<Value> {
    const CMD: &str = "enhance.run";
    let (src, clip, tool) = (pj.seq, pj.clip, pj.tool.clone());
    let outputs = pj.outputs.clone();
    let r = crate::podcast_sources::atomic(s, &format!("Enhance: {}", pj.label), |w| {
        let before = w.state.active_sequence;
        let mut made = Vec::new();
        let mut parent_tag: Option<String> = None;
        for (provider, vname, note, letter, file) in &outputs {
            let path = file.to_string_lossy().into_owned();
            let item = crate::commands::import_streamed(w, &path, None)?;
            let mut fields = vec![("appa.stage", "effect".to_string()), ("appa.versionName", vname.clone()), ("appa.versionNote", note.clone())];
            if !letter.is_empty() {
                fields.push(("appa.option", letter.clone()));
            }
            let (seq, edit, number, next) = w.edit("Enhance Version", |pr, _| {
                let (seq, edit, number, next) = crate::revisions::next_version(pr, src, &fields)?;
                if let Some(c) = pr.items.get_mut(&seq) {
                    // next_version drops option letters (it makes the next version); options keep theirs
                    if !letter.is_empty() {
                        c.metadata.insert("appa.option".into(), letter.clone());
                    }
                    c.metadata.insert("appa.enhanceTool".into(), tool.clone());
                    c.metadata.insert("appa.enhanceProvider".into(), provider.clone());
                }
                Ok((seq, edit, number, next))
            })?;
            parent_tag.get_or_insert_with(|| number.to_string());
            let q = w.project.sequence(seq).ok_or(EngineError::NoSequence)?;
            let (tid, it) = q.find_item(clip).map(|(t, it)| (t, it.clone())).ok_or_else(|| bad(CMD, "the clip was removed while it was being enhanced"))?;
            let partners: Vec<ClipId> =
                q.all_tracks().flat_map(|t| t.items.iter()).filter(|x| x.id == clip || (it.link.is_some() && x.link == it.link)).map(|x| x.id).collect();
            if tool == SLOW_MO {
                let track_no = q.video_tracks.iter().position(|t| t.id == tid).map_or(1, |i| i + 1);
                w.state.active_sequence = Some(seq);
                w.execute("sequence.addTracks", json!({"video": 1, "audio": 0, "videoPlacement": format!("V{track_no}"), "name": "Slow motion"}))?;
                let len = w.project.item(item).and_then(|i| i.as_media()).map(|m| m.info.duration).unwrap_or(it.duration);
                w.execute(
                    "timeline.place",
                    json!({"item": item.0, "track": format!("V{}", track_no + 1), "time": it.start.0, "sourceIn": 0, "duration": len.0.max(1), "audio": false, "fit": "none"}),
                )?;
            } else {
                let base = it.source_in;
                w.edit("Use Enhanced Media", |pr, _| {
                    let q = pr.sequence_mut(seq).ok_or(EngineError::NoSequence)?;
                    for t in q.all_tracks_mut() {
                        for x in t.items.iter_mut().filter(|x| partners.contains(&x.id)) {
                            x.item = item;
                            x.source_in = Tick((x.source_in.0.saturating_sub(base.0)).max(0));
                        }
                    }
                    Ok(())
                })?;
            }
            made.push((seq, edit, next, vname.clone(), letter.clone()));
        }
        // One tab per edit: the edit's tabs close and the newest version opens where the first of them was.
        let p = w.project.clone();
        let edit = made.first().map(|m| m.1.clone()).unwrap_or_default();
        let same_edit = |id: &ItemId| *id == src || p.item(*id).and_then(|i| i.metadata.get("appa.edit")) == Some(&edit);
        let newest = made.last().map(|m| m.0).ok_or_else(|| bad(CMD, "nothing was processed"))?;
        let st = &mut w.state;
        let at = st.open_sequences.iter().position(same_edit);
        st.open_sequences.retain(|id| !same_edit(id));
        st.open_sequences.insert(at.unwrap_or(st.open_sequences.len()), newest);
        if let Some(t) = st.playheads.get(&src).copied() {
            st.playheads.insert(newest, t);
        }
        st.active_sequence = if before.is_none_or(|b| same_edit(&b)) { Some(newest) } else { before };
        st.selection.clear();
        let list: Vec<Value> = made
            .iter()
            .map(|(seq, _, n, name, l)| json!({"sequence": seq.0, "version": n, "name": name, "option": l, "label": crate::edit_versions::label_of(&w.project, *seq)}))
            .collect();
        Ok(json!({"edit": edit, "parent": parent_tag, "versions": list}))
    })?;
    let labels: Vec<Value> = r["versions"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|v| json!(format!("{} = {}", v["label"].as_str().unwrap_or(""), v["name"].as_str().unwrap_or(""))))
        .collect();
    let newest = r["versions"].as_array().and_then(|v| v.last()).map(|v| v["sequence"].clone()).unwrap_or(Value::Null);
    Ok(
        json!({"status": "done", "tool": pj.tool, "sequence": newest, "edit": r["edit"], "parent": r["parent"], "versions": r["versions"], "labels": labels, "replaces": src.0,
        "files": outputs.iter().map(|o| o.4.to_string_lossy().into_owned()).collect::<Vec<_>>(), "intermediate": true}),
    )
}

#[cfg(test)]
#[path = "enhance_tests.rs"]
mod tests;
