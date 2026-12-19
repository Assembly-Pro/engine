//! How a project was made, in one file its maker can send someone: the prompts, every step the AI
//! agent took, its token use, the computer, the project, and the footage only when asked. `assembly share`
//! (the CLI, which shows the plan and asks first) and `project.share` (Chat, which always asks) both use it.
//! Runs on this computer only: no AI call, nothing uploaded.
//!
//! The engine does not see the prompts or the token use of an outside agent: the AI tool keeps them in its
//! own session logs. This reads those (Claude Code `~/.claude/projects`, Codex `~/.codex/sessions`) and keeps
//! the sessions that worked on this project (a step names the project file), plus the in-app Chat's own log
//! of the project. Only the prompts, the steps' inputs and the replies are copied: never tool output, system
//! prompts or the raw logs. API keys, the home folder path and the user name are removed from everything written.

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};

use crate::Session;
use crate::commands::{CommandSpec, bad};

/// Ticks per second in project files.
const TICKS: f64 = 254_016_000_000.0;
/// Longest step input / reply kept, in chars (prompts are kept whole).
const STEP_MAX: usize = 400;
const REPLY_MAX: usize = 600;
/// A gap longer than this between two events is idle time, not working time.
const IDLE: i64 = 5 * 60;
/// Project files bigger than this are refused (read whole into memory).
const PROJECT_MAX: u64 = 512 * 1024 * 1024;
/// Session logs bigger than this are skipped (read whole into memory).
const LOG_MAX: u64 = 512 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Level {
    Prompts,
    Full,
    Footage,
}

#[derive(Default, Clone)]
struct Usage {
    input: u64,
    cache_write: u64,
    cache_read: u64,
    output: u64,
}

impl Usage {
    fn add(&mut self, o: &Usage) {
        self.input += o.input;
        self.cache_write += o.cache_write;
        self.cache_read += o.cache_read;
        self.output += o.output;
    }
    fn total(&self) -> u64 {
        self.input + self.cache_write + self.cache_read + self.output
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Prompt,
    Step,
    Reply,
    /// One answer's token use (Claude Code); folded into `Run::models`, never written.
    Tokens,
}

struct Event {
    at: String,
    kind: Kind,
    /// `Some(name)` for a helper agent the main agent started.
    helper: Option<String>,
    text: String,
    /// Which prompt this belongs to (the number of prompts before it in its log).
    turn: usize,
    /// A step whose input names the project file.
    hits: bool,
    tokens: Option<(String, Usage)>,
}

#[derive(Default)]
struct Run {
    tool: &'static str,
    id: String,
    title: Option<String>,
    version: Option<String>,
    models: BTreeMap<String, Usage>,
    helpers: usize,
    events: Vec<Event>,
    /// How the session was tied to the project (shown in the preview): [`needle`]'s answer, or picked by hand.
    matched: &'static str,
}

impl Run {
    fn start(&self) -> Option<&str> {
        self.events.iter().map(|e| e.at.as_str()).filter(|t| !t.is_empty()).min()
    }
    fn end(&self) -> Option<&str> {
        self.events.iter().map(|e| e.at.as_str()).filter(|t| !t.is_empty()).max()
    }
    fn usage(&self) -> Usage {
        let mut u = Usage::default();
        self.models.values().for_each(|m| u.add(m));
        u
    }
    fn count(&self, k: Kind) -> usize {
        self.events.iter().filter(|e| e.kind == k).count()
    }
    /// (wall seconds, working seconds: gaps over 5 minutes left out)
    fn times(&self) -> (i64, i64) {
        let mut ts: Vec<i64> = self.events.iter().filter_map(|e| epoch(&e.at)).collect();
        ts.sort_unstable();
        let wall = match (ts.first(), ts.last()) {
            (Some(a), Some(b)) => b.saturating_sub(*a),
            _ => 0,
        };
        let work = ts.windows(2).map(|w| if let [a, b] = w { b.saturating_sub(*a).min(IDLE) } else { 0 }).sum();
        (wall, work)
    }
}

struct Media {
    name: String,
    path: Option<String>,
    kind: String,
    seconds: Option<f64>,
    size: Option<String>,
    bytes: Option<u64>,
}

/// Everything one share will write, read and ready; nothing is written until [`Plan::write`].
pub struct Plan {
    name: String,
    project: PathBuf,
    text: String,
    pub out: PathBuf,
    level: Level,
    runs: Vec<Run>,
    media: Vec<Media>,
    versions: Vec<String>,
    machine: Value,
    version: String,
}

/// Reads the project and the AI logs that worked on it. `sessions` (comma-separated log files) replaces
/// the automatic search; `out` defaults to `<project folder>/<name>-share.zip` (`-prompts.md` for
/// [`Level::Prompts`]). `gpu` names the graphics card when the caller knows it.
pub fn plan(
    project: &str,
    level: Level,
    out: Option<PathBuf>,
    sessions: Option<&str>,
    version: &str,
    gpu: Option<String>,
) -> std::result::Result<Plan, String> {
    let project = std::fs::canonicalize(project).map_err(|e| format!("{project}: {e}"))?;
    let text = std::fs::metadata(&project)
        .ok()
        .filter(|m| m.len() <= PROJECT_MAX)
        .ok_or_else(|| format!("{} is missing or larger than {} MB", project.display(), PROJECT_MAX >> 20))
        .and_then(|_| std::fs::read_to_string(&project).map_err(|e| format!("{}: {e}", project.display())))?;
    let doc: Value = serde_json::from_str(&text).map_err(|e| format!("{} is not a project file: {e}", project.display()))?;
    let p = doc.get("project").unwrap_or(&doc);
    let name = p["name"].as_str().map(str::to_string).unwrap_or_else(|| stem(&project));
    let mut runs: Vec<Run> = match sessions {
        Some(list) => list
            .split(',')
            .filter(|s| !s.trim().is_empty())
            .filter_map(|s| read_log(Path::new(s.trim())))
            .map(|r| Run { matched: "picked by hand", ..r })
            .collect(),
        None => find_runs(&project),
    };
    runs.extend(read_chat(&project));
    runs.sort_by(|x, y| x.start().cmp(&y.start()));
    let ext = if level == Level::Prompts { "prompts.md" } else { "share.zip" };
    let out = out.unwrap_or_else(|| project.with_file_name(format!("{}-{ext}", slug(&name))));
    let machine = if level == Level::Prompts { Value::Null } else { machine(version, gpu) };
    Ok(Plan { media: media_of(p), versions: versions_of(p), name, project, text, out, level, runs, machine, version: version.to_string() })
}

impl Plan {
    /// What will be written, in a few plain lines (shown before asking).
    pub fn preview(&self) -> String {
        Redact::new().text(&preview(&self.name, &self.out, self.level, &self.runs, &self.media, &self.versions, &self.machine))
    }

    /// Writes the file; returns `{written, bytes, sessions}`.
    pub fn write(&self) -> std::result::Result<Value, String> {
        let r = Redact::new();
        let summary = summary_md(&self.name, self.level, &self.runs, &self.media, &self.versions, &self.machine, &self.version);
        let prompts = prompts_md(&self.name, &self.runs);
        if self.level == Level::Prompts {
            std::fs::write(&self.out, r.text(&format!("{summary}\n{prompts}"))).map_err(|e| e.to_string())?;
        } else {
            let stats = stats(&self.name, &self.runs, &self.media, &self.versions, &self.machine, &self.version);
            write_zip(&self.out, &r, &self.project, &self.text, &summary, &prompts, &process_md(&self.name, &self.runs), &stats, self.level, &self.media)?;
        }
        let bytes = std::fs::metadata(&self.out).map(|m| m.len()).unwrap_or(0);
        Ok(json!({"written": self.out.display().to_string(), "bytes": bytes, "sessions": self.runs.len()}))
    }
}

const CMD: &str = "project.share";

/// `project.share`: the share for the saved project, written next to it (Chat asks first: it leaves the app).
fn share(s: &mut Session, p: &Value) -> crate::Result<Value> {
    let path = s.path.clone().ok_or_else(|| bad(CMD, "save the project first"))?;
    let level = match p.get("include").and_then(Value::as_str).unwrap_or("everything") {
        "prompts" => Level::Prompts,
        "everything" => Level::Full,
        "footage" => Level::Footage,
        other => return Err(bad(CMD, format!("include must be prompts, everything or footage, not `{other}`"))),
    };
    let version = format!("Assembly Pro Engine {} ({})", env!("CARGO_PKG_VERSION"), crate::ASSEMBLY_BUILD_ID);
    let plan = plan(&path, level, None, None, &version, None).map_err(|e| bad(CMD, e))?;
    let mut done = plan.write().map_err(|e| bad(CMD, format!("writing {}: {e}", plan.out.display())))?;
    done["included"] = json!(plan.preview());
    Ok(done)
}

pub fn commands() -> Vec<CommandSpec> {
    vec![CommandSpec {
        id: CMD,
        label: "Share How This Was Made",
        menu: &[],
        shortcut: None,
        params: r#"{"include":"prompts"|"everything"|"footage"?} -> {written, bytes, sessions, included}. One file beside the saved project showing how it was made: prompts, steps, tokens, computer and project ("everything", the default); "prompts" only; or "footage" (adds the media files). Read in the in-app Chat log and the Claude Code / Codex sessions that worked on it. No AI call, nothing uploaded; keys and the home folder are removed."#,
        enabled: |s| if s.path.is_some() { Ok(()) } else { Err("Save the project first".into()) },
        run: share,
        journal: false,
    }]
}

// ---------- the project ----------

fn media_of(p: &Value) -> Vec<Media> {
    let mut out = Vec::new();
    for it in p["items"].as_object().into_iter().flat_map(|m| m.values()) {
        let Some(m) = it["kind"].get("Media") else { continue };
        let info = &m["info"];
        let path = find_path(&m["media"]);
        // only a media file the engine would import counts (and is packed with footage): a project can name any path
        let real = path.as_deref().and_then(|p| std::fs::canonicalize(p).ok()).filter(|p| assembly_media::is_importable(p));
        let bytes = real.and_then(|p| std::fs::metadata(p).ok()).filter(|m| m.is_file()).map(|m| m.len());
        let v = &info["video"];
        out.push(Media {
            name: it["name"].as_str().or(info["name"].as_str()).unwrap_or("").to_string(),
            path,
            kind: info["kind"].as_str().unwrap_or("").to_string(),
            seconds: info["duration"].as_f64().map(|t| t / TICKS).filter(|s| *s > 0.0),
            size: v["width"].as_u64().zip(v["height"].as_u64()).map(|(w, h)| format!("{w}x{h}")),
            bytes,
        });
    }
    out.sort_by(|x, y| x.name.cmp(&y.name));
    out
}

/// The first `"path"` string inside a media source description (8 levels deep at most).
fn find_path(v: &Value) -> Option<String> {
    find_path_in(v, 8)
}

fn find_path_in(v: &Value, depth: usize) -> Option<String> {
    let depth = depth.checked_sub(1)?;
    match v {
        Value::Object(m) => m.get("path").and_then(Value::as_str).map(str::to_string).or_else(|| m.values().find_map(|x| find_path_in(x, depth))),
        Value::Array(a) => a.iter().find_map(|x| find_path_in(x, depth)),
        _ => None,
    }
}

/// Tagged versions (`appa.edit` / `appa.version` ...) as one line each: `ICEE v2 B "Blur patch" (Graphics)`.
fn versions_of(p: &Value) -> Vec<String> {
    let mut out: Vec<(String, String)> = Vec::new();
    for it in p["items"].as_object().into_iter().flat_map(|m| m.values()) {
        let md = &it["metadata"];
        let (Some(edit), Some(v)) = (md["appa.edit"].as_str(), md["appa.version"].as_str()) else { continue };
        let opt = md["appa.option"].as_str().map(|o| format!(" {o}")).unwrap_or_default();
        let vname = md["appa.versionName"].as_str().map(|n| format!(" \"{n}\"")).unwrap_or_default();
        let stage = md["appa.stage"].as_str().map(|s| format!(" ({s})")).unwrap_or_default();
        let key = format!("{edit}\u{0}{:>6}{opt}", v);
        out.push((key, format!("{edit} v{v}{opt}{vname}{stage}")));
    }
    out.sort();
    out.into_iter().map(|(_, l)| l).collect()
}

// ---------- finding the AI sessions ----------

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from)
}

/// Every Claude Code and Codex session changed since the project was made (a day of slack) in which
/// the agent, or one of its helper agents, named the project file in a step. Of a Claude Code session
/// only the part that worked on the project is kept (see `read_claude_session`).
fn find_runs(project: &Path) -> Vec<Run> {
    let meta = std::fs::metadata(project).ok();
    let since = meta
        .as_ref()
        .and_then(|m| m.created().ok().or_else(|| m.modified().ok().and_then(|t| t.checked_sub(Duration::from_secs(30 * 86_400)))))
        .and_then(|t| t.checked_sub(Duration::from_secs(86_400)))
        .unwrap_or(SystemTime::UNIX_EPOCH);
    let recent = |f: &Path| std::fs::metadata(f).and_then(|m| m.modified()).is_ok_and(|t| t >= since);
    let mut runs = Vec::new();
    let claude = std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from).or_else(|| home().map(|h| h.join(".claude")));
    if let Some(dir) = claude {
        // `<projects>/<folder>/<session>.jsonl`, its helper agents in `<session>/subagents/agent-*.jsonl`
        for d in read_dir(&dir.join("projects")) {
            for f in jsonl_in(&d) {
                if recent(&f) || jsonl_in(&f.with_extension("").join("subagents")).iter().any(|h| recent(h)) {
                    runs.extend(read_claude_session(&f, Some(project)));
                }
            }
        }
    }
    let codex = std::env::var_os("CODEX_HOME").map(PathBuf::from).or_else(|| home().map(|h| h.join(".codex")));
    if let Some(dir) = codex {
        let mut files = Vec::new();
        walk_jsonl(&dir.join("sessions"), &mut files, 4);
        runs.extend(files.into_iter().filter(|f| recent(f)).filter_map(|f| {
            let how = names_project(&f, project)?;
            read_log(&f).map(|r| Run { matched: how, ..r })
        }));
    }
    runs
}

fn read_dir(d: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(d).map(|r| r.flatten().map(|e| e.path()).collect()).unwrap_or_default()
}

fn jsonl_in(d: &Path) -> Vec<PathBuf> {
    read_dir(d).into_iter().filter(|p| p.extension().is_some_and(|e| e == "jsonl")).collect()
}

fn walk_jsonl(d: &Path, out: &mut Vec<PathBuf>, depth: usize) {
    for p in read_dir(d) {
        if p.is_dir() && depth > 0 {
            walk_jsonl(&p, out, depth - 1);
        } else if p.extension().is_some_and(|e| e == "jsonl") {
            out.push(p);
        }
    }
}

/// What a session's calls must name to count as work on `project`, as the logs hold it (JSON-escaped): its full
/// path, or just its file name when the session ran in the project's own folder (agents often reach the file there
/// through a folder variable). A same-named project in another folder never matches.
fn needle(text: &str, project: &Path) -> (String, &'static str) {
    let esc = |s: &str| serde_json::to_string(s).map(|j| j[1..j.len() - 1].to_string()).unwrap_or_default();
    let dir = project.parent().and_then(|d| std::fs::canonicalize(d).ok());
    let mut seen = HashSet::new();
    let here = dir.is_some()
        && text.lines().filter(|l| l.contains("\"cwd\"")).filter_map(|l| serde_json::from_str::<Value>(l).ok()).any(|d| {
            [&d["cwd"], &d["payload"]["cwd"]].into_iter().filter_map(Value::as_str).any(|c| seen.insert(c.to_string()) && std::fs::canonicalize(c).ok() == dir)
        });
    match project.file_name() {
        Some(f) if here => (esc(&f.to_string_lossy()), "its file name, in the project's folder"),
        _ => (esc(&project.to_string_lossy()), "the project's full path"),
    }
}

/// `text` names `needle` as a whole path or file name: not inside a longer name (`x.base.assembly`,
/// `base.assembly.bak` do not name `base.assembly`).
fn names(text: &str, needle: &str) -> bool {
    let part = |c: char| c.is_alphanumeric() || matches!(c, '.' | '_' | '-');
    !needle.is_empty()
        && text
            .match_indices(needle)
            .any(|(i, _)| !text[..i].chars().next_back().is_some_and(part) && !text[i + needle.len()..].chars().next().is_some_and(part))
}

/// One of the agent's own calls in this log (Claude `tool_use`, Codex `function_call`..., never tool
/// output) names the project ([`needle`]). `assembly share` calls do not count (sharing is not working on it).
fn names_project(f: &Path, project: &Path) -> Option<&'static str> {
    let text = read_log_text(f)?;
    let (file, how) = needle(&text, project);
    text.lines().any(|l| (l.contains("\"tool_use\"") || l.contains("_call\"")) && names(l, &file) && !l.contains("assembly share")).then_some(how)
}

/// A session log's text; None when unreadable or over `LOG_MAX`.
fn read_log_text(f: &Path) -> Option<String> {
    std::fs::metadata(f).ok().filter(|m| m.len() <= LOG_MAX)?;
    std::fs::read_to_string(f).ok()
}

/// One session log picked by hand (Claude Code or Codex) as a whole run; None when it is neither.
fn read_log(f: &Path) -> Option<Run> {
    let text = read_log_text(f)?;
    let first: Value = text.lines().find_map(|l| serde_json::from_str(l).ok())?;
    if first.get("payload").is_some() {
        return Some(read_codex(&text));
    }
    read_claude_session(f, None)
}

/// A Claude Code session with its helper agents. With `project` (found automatically) only the part that
/// worked on that project is kept: the prompts whose steps named it ([`needle`]), or that started a helper agent
/// whose steps named it, with their steps, replies and tokens, and those helpers. Long sessions often
/// do many unrelated things; the rest is never copied. Without `project` (picked by hand): all of it.
fn read_claude_session(f: &Path, project: Option<&Path>) -> Option<Run> {
    let helper_files = jsonl_in(&f.with_extension("").join("subagents"));
    let text = read_log_text(f)?;
    let needle = project.map(|p| needle(&text, p));
    let file = needle.as_ref().map(|(n, _)| n.as_str());
    let mut helpers: Vec<(String, String)> = Vec::new();
    for h in &helper_files {
        if let Some(t) = read_log_text(h) {
            let label = std::fs::read_to_string(h.with_extension("meta.json"))
                .ok()
                .and_then(|m| serde_json::from_str::<Value>(&m).ok())
                .and_then(|m| m["description"].as_str().or(m["agentType"].as_str()).map(str::to_string))
                .unwrap_or_else(|| "helper".into());
            helpers.push((label, t));
        }
    }
    if let Some(name) = file
        && !names(&text, name)
        && !helpers.iter().any(|(_, t)| names(t, name))
    {
        return None;
    }
    let mut run = Run { tool: "Claude Code", id: stem(f), matched: needle.as_ref().map_or("", |(_, how)| how), ..Run::default() };
    let mut events = read_claude(&text, None, file.unwrap_or(""), &mut run);
    let prompts: Vec<(String, usize)> = events.iter().filter(|e| e.kind == Kind::Prompt).map(|e| (e.at.clone(), e.turn)).collect();
    let mut relevant: HashSet<usize> = events.iter().filter(|e| e.hits).map(|e| e.turn).collect();
    for (label, t) in &helpers {
        let mut hev = read_claude(t, Some(label), file.unwrap_or(""), &mut Run::default());
        if file.is_some() && !hev.iter().any(|e| e.hits) {
            continue;
        }
        // a helper belongs to the prompt that was current when it started
        let start = hev.iter().map(|e| e.at.as_str()).filter(|a| !a.is_empty()).min().unwrap_or("").to_string();
        let turn = prompts.iter().filter(|(at, _)| at.as_str() <= start.as_str()).map(|(_, n)| *n).next_back().unwrap_or(0);
        relevant.insert(turn);
        hev.iter_mut().for_each(|e| e.turn = turn);
        events.extend(hev);
        run.helpers += 1;
    }
    if file.is_some() {
        events.retain(|e| e.helper.is_some() || relevant.contains(&e.turn));
    }
    for e in events.iter().filter(|e| e.kind == Kind::Tokens) {
        if let Some((model, u)) = &e.tokens {
            run.models.entry(model.clone()).or_default().add(u);
        }
    }
    events.retain(|e| e.kind != Kind::Tokens);
    run.events = events;
    run.events.iter().any(|e| e.kind == Kind::Prompt || e.kind == Kind::Step).then_some(run)
}

/// A Claude Code log's prompts, steps, replies and token use (`Kind::Tokens` events), in order, each
/// with its turn; steps whose input names `file` are marked. Sets the run's title and tool version.
fn read_claude(text: &str, helper: Option<&str>, file: &str, run: &mut Run) -> Vec<Event> {
    let mut seen = HashSet::new();
    let mut out: Vec<Event> = Vec::new();
    let mut turn = 0usize;
    let ev = |at: &Value, kind, text: String, turn: usize| Event {
        at: at.as_str().unwrap_or("").to_string(),
        kind,
        helper: helper.map(str::to_string),
        text,
        turn,
        hits: false,
        tokens: None,
    };
    for line in text.lines() {
        let Ok(d) = serde_json::from_str::<Value>(line) else { continue };
        let at = &d["timestamp"];
        match d["type"].as_str() {
            Some("ai-title") if helper.is_none() => run.title = d["aiTitle"].as_str().map(str::to_string),
            Some("user") if d["isMeta"] != true => {
                let c = &d["message"]["content"];
                let mut t = String::new();
                if let Some(s) = c.as_str() {
                    t.push_str(s);
                } else if let Some(blocks) = c.as_array() {
                    if blocks.iter().any(|b| b["type"] == "tool_result") {
                        continue;
                    }
                    for b in blocks.iter().filter(|b| b["type"] == "text") {
                        t.push_str(b["text"].as_str().unwrap_or(""));
                        t.push('\n');
                    }
                }
                let t = strip_tags(&t);
                if !t.is_empty() {
                    if run.version.is_none() {
                        run.version = d["version"].as_str().map(str::to_string);
                    }
                    turn += 1;
                    out.push(ev(at, Kind::Prompt, t, turn));
                }
            }
            Some("assistant") => {
                let m = &d["message"];
                // one API answer is logged once per content block: count its usage once
                if let Some(id) = m["id"].as_str()
                    && seen.insert(id.to_string())
                {
                    let u = &m["usage"];
                    let n = |k: &str| u[k].as_u64().unwrap_or(0);
                    let model = m["model"].as_str().unwrap_or("unknown").to_string();
                    if model != "<synthetic>" {
                        let u = Usage {
                            input: n("input_tokens"),
                            cache_write: n("cache_creation_input_tokens"),
                            cache_read: n("cache_read_input_tokens"),
                            output: n("output_tokens"),
                        };
                        out.push(Event { tokens: Some((model, u)), ..ev(at, Kind::Tokens, String::new(), turn) });
                    }
                }
                for b in m["content"].as_array().into_iter().flatten() {
                    match b["type"].as_str() {
                        Some("tool_use") => {
                            let input = &b["input"];
                            let what = input["command"].as_str().or(input["description"].as_str()).map(str::to_string).unwrap_or_else(|| input.to_string());
                            let raw = input.to_string();
                            let hits = names(&raw, file) && !raw.contains("assembly share");
                            out.push(Event {
                                hits,
                                ..ev(at, Kind::Step, format!("{}: {}", b["name"].as_str().unwrap_or("tool"), clip(&what, STEP_MAX)), turn)
                            });
                        }
                        Some("text") => {
                            let t = b["text"].as_str().unwrap_or("").trim();
                            if !t.is_empty() {
                                out.push(ev(at, Kind::Reply, clip(t, REPLY_MAX), turn));
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    out
}

fn read_codex(text: &str) -> Run {
    let mut run = Run { tool: "Codex", ..Run::default() };
    let mut model = String::from("unknown");
    // token_count is a running total: keep the last one per model
    let mut totals: BTreeMap<String, Usage> = BTreeMap::new();
    for line in text.lines() {
        let Ok(d) = serde_json::from_str::<Value>(line) else { continue };
        let at = d["timestamp"].as_str().unwrap_or("").to_string();
        let p = &d["payload"];
        let ev = |kind, text: String| Event { at: at.clone(), kind, helper: None, text, turn: 0, hits: false, tokens: None };
        match (d["type"].as_str(), p["type"].as_str()) {
            (Some("session_meta"), _) => {
                run.id = p["id"].as_str().unwrap_or("").to_string();
                run.version = p["cli_version"].as_str().map(str::to_string);
            }
            (Some("turn_context"), _) => {
                if let Some(m) = p["model"].as_str() {
                    model = m.to_string();
                }
            }
            // older Codex: `user_message`; newer: `item_completed` with a `UserMessage` item
            (Some("event_msg"), Some("user_message" | "item_completed")) => {
                let t = if p["type"] == "user_message" {
                    p["message"].as_str().unwrap_or("").to_string()
                } else if p["item"]["type"] == "UserMessage" {
                    p["item"]["content"].as_array().into_iter().flatten().filter_map(|c| c["text"].as_str()).collect::<Vec<_>>().join("\n")
                } else {
                    String::new()
                };
                let t = strip_tags(&t);
                // a version that logs both forms: once
                let repeat = run.events.iter().rev().find(|e| e.kind == Kind::Prompt).is_some_and(|e| e.text == t);
                if !t.is_empty() && !repeat {
                    run.events.push(ev(Kind::Prompt, t));
                }
            }
            (Some("event_msg"), Some("token_count")) => {
                let u = &p["info"]["total_token_usage"];
                let n = |k: &str| u[k].as_u64().unwrap_or(0);
                if u.is_object() {
                    let cached = n("cached_input_tokens");
                    totals.insert(
                        model.clone(),
                        Usage { input: n("input_tokens").saturating_sub(cached), cache_write: 0, cache_read: cached, output: n("output_tokens") },
                    );
                }
            }
            (Some("event_msg"), Some("agent_message")) => {
                let t = p["message"].as_str().unwrap_or("").trim();
                if !t.is_empty() {
                    run.events.push(ev(Kind::Reply, clip(t, REPLY_MAX)));
                }
            }
            (Some("response_item"), Some("function_call" | "custom_tool_call")) => {
                let args = p["arguments"].as_str().or(p["input"].as_str()).unwrap_or("");
                let cmd = serde_json::from_str::<Value>(args).ok().and_then(|v| match &v["command"] {
                    Value::Array(a) => Some(a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" ")),
                    Value::String(s) => Some(s.clone()),
                    _ => None,
                });
                run.events.push(ev(Kind::Step, format!("{}: {}", p["name"].as_str().unwrap_or("tool"), clip(cmd.as_deref().unwrap_or(args), STEP_MAX))));
            }
            _ => {}
        }
    }
    run.models = totals;
    run
}

/// The in-app Chat's log of this project (`<data dir>/assistant/threads-v1/<sha256 of the path>.jsonl`, as
/// the app writes it; a project converted from an old file falls back to that file's log). Entries: what the
/// user typed or picked, the AI's replies, the commands it ran, versions it saved, the user's own edits,
/// and token use when the AI runs on an API key (the app logs none for a subscription sign-in).
fn read_chat(project: &Path) -> Option<Run> {
    use sha2::{Digest, Sha256};
    let log = |p: &str| -> Option<PathBuf> {
        let dir = crate::workflow::footage_offer::store_path(Some(p))?.parent()?.join("threads-v1");
        Some(dir.join(format!("{:x}.jsonl", Sha256::digest(p.as_bytes()))))
    };
    let path = project.to_string_lossy().into_owned();
    let mut file = log(&path)?;
    if !file.exists() {
        file = log(&crate::old_project::converted_from(&path)?)?;
    }
    let text = read_log_text(&file)?;
    let mut run = Run { tool: "Chat (in app)", id: "chat".into(), ..Run::default() };
    let mut usage = Usage::default();
    for line in text.lines() {
        let Ok(d) = serde_json::from_str::<Value>(line) else { continue };
        let at = d["at"]
            .as_i64()
            .and_then(chrono::DateTime::from_timestamp_millis)
            .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
            .unwrap_or_default();
        let summary = d["summary"].as_str().unwrap_or("").trim().to_string();
        let refs = &d["refs"];
        let (kind, text) = match (d["actor"].as_str(), d["kind"].as_str().unwrap_or("")) {
            (Some("user"), "chat") => (Kind::Prompt, summary),
            (Some("user"), "swatch") => (Kind::Prompt, d["picked"].as_str().map_or(summary.clone(), |p| format!("Picked: {p}"))),
            (Some("user"), "edit") => (Kind::Step, format!("by hand: {summary}")),
            (Some("assistant"), "chat") => (Kind::Reply, clip(&summary, REPLY_MAX)),
            (Some("assistant"), "usage") => {
                let n = |k: &str| refs[k].as_u64().unwrap_or(0);
                usage.add(&Usage {
                    input: n("input_tokens"),
                    cache_write: n("cache_creation_input_tokens"),
                    cache_read: n("cache_read_input_tokens"),
                    output: n("output_tokens"),
                });
                continue;
            }
            (Some("assistant"), "command") => {
                (Kind::Step, format!("{}: {}", refs["id"].as_str().unwrap_or("command"), clip(&refs["params"].to_string(), STEP_MAX)))
            }
            (Some("assistant"), "lookup") => (Kind::Step, format!("look up: {}", clip(&refs["input"].to_string(), STEP_MAX))),
            (Some("assistant"), k) if !summary.is_empty() => (Kind::Step, format!("{k}: {}", clip(&summary, STEP_MAX))),
            _ => continue,
        };
        if !text.is_empty() {
            run.events.push(Event { at, kind, helper: None, text, turn: 0, hits: false, tokens: None });
        }
    }
    if usage.total() > 0 {
        run.models.insert("Chat model (not logged)".into(), usage);
    }
    run.events.iter().any(|e| e.kind == Kind::Prompt).then_some(run)
}

/// Drops the tool's own wrappers (`<system-reminder>…</system-reminder>` and the like) from a prompt.
fn strip_tags(s: &str) -> String {
    let mut out = s.to_string();
    for tag in
        ["task-notification", "system-reminder", "local-command-stdout", "local-command-caveat", "command-message", "environment_context", "user_instructions"]
    {
        let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
        while let Some(i) = out.find(&open) {
            let end = out[i..].find(&close).map_or(out.len(), |j| i + j + close.len());
            out.replace_range(i..end, "");
        }
    }
    out.trim().to_string()
}

// ---------- the computer ----------

fn cmd(exe: &str, args: &[&str]) -> Option<String> {
    let o = std::process::Command::new(exe).args(args).output().ok()?;
    let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
    (o.status.success() && !s.is_empty()).then_some(s)
}

fn machine(version: &str, gpu: Option<String>) -> Value {
    let (mut os, mut cpu, mut ram) = (std::env::consts::OS.to_string(), None, None);
    if cfg!(target_os = "macos") {
        os = cmd("sw_vers", &["-productVersion"]).map_or(os, |v| format!("macOS {v}"));
        cpu = cmd("sysctl", &["-n", "machdep.cpu.brand_string"]);
        ram = cmd("sysctl", &["-n", "hw.memsize"]).and_then(|b| b.parse::<u64>().ok());
    } else if cfg!(target_os = "linux") {
        let read = |p| std::fs::read_to_string(p).unwrap_or_default();
        os = read("/etc/os-release").lines().find_map(|l| l.strip_prefix("PRETTY_NAME=")).map_or(os, |v| v.trim_matches('"').to_string());
        cpu = read("/proc/cpuinfo").lines().find_map(|l| l.strip_prefix("model name").and_then(|r| r.split_once(':')).map(|(_, v)| v.trim().to_string()));
        ram = read("/proc/meminfo")
            .lines()
            .find_map(|l| l.strip_prefix("MemTotal:"))
            .and_then(|v| v.trim().trim_end_matches("kB").trim().parse::<u64>().ok())
            .map(|k| k * 1024);
    } else if cfg!(windows) {
        cpu = std::env::var("PROCESSOR_IDENTIFIER").ok();
    }
    json!({
        "os": os,
        "arch": std::env::consts::ARCH,
        "cpu": cpu,
        "cores": std::thread::available_parallelism().map(|n| n.get()).ok(),
        "ram_gb": ram.map(|b| (b as f64 / 1_073_741_824.0).round()),
        "gpu": gpu,
        "engine": version,
    })
}

// ---------- writing ----------

fn preview(name: &str, out: &Path, level: Level, runs: &[Run], media: &[Media], versions: &[String], m: &Value) -> String {
    let mut s = format!("assembly share: ready to write {}  (on this computer only: nothing is uploaded, no AI is used)\n", out.display());
    let _ = writeln!(s, "  Project    {name} ({} media, {} tagged versions)", media.len(), versions.len());
    if runs.is_empty() {
        let _ = writeln!(s, "  AI runs    none found (Claude Code / Codex logs that name this project); add --session <log.jsonl> to pick one");
    }
    for r in runs {
        let (wall, work) = r.times();
        let first = r.events.iter().find(|e| e.kind == Kind::Prompt).map(|e| clip(&one_line(&e.text), 70)).unwrap_or_default();
        let _ = writeln!(
            s,
            "  AI run     {} {}: {} prompts, {} steps, {} tokens, {} working ({} start to end)  \"{first}\"",
            r.tool,
            day(r.start()),
            r.count(Kind::Prompt),
            r.count(Kind::Step),
            big(r.usage().total()),
            dur(work),
            dur(wall)
        );
        if !r.matched.is_empty() {
            let _ = writeln!(s, "             matched by {}", r.matched);
        }
    }
    let what = match level {
        Level::Prompts => "the summary and every prompt (one Markdown file)".to_string(),
        _ => format!("summary, every prompt and step, token use, this computer ({}), the project file and its notes", machine_line(m)),
    };
    let _ = writeln!(s, "  Includes   {what}");
    let total: u64 = media.iter().filter_map(|x| x.bytes).sum();
    let missing = media.iter().filter(|x| x.bytes.is_none()).count();
    let _ = match level {
        Level::Footage => writeln!(
            s,
            "  Footage    INCLUDED: {} files, {}{}",
            media.len() - missing,
            size(total),
            if missing > 0 { format!(" ({missing} missing or not a media file, listed only)") } else { String::new() }
        )
        .and_then(|()| media.iter().filter(|x| x.bytes.is_some()).filter_map(|x| x.path.as_deref()).try_for_each(|p| writeln!(s, "               {p}"))),
        Level::Full => {
            writeln!(s, "  Footage    not included: {} clips listed by name only (add --with-footage to include them: {})", media.len(), size(total))
        }
        Level::Prompts => writeln!(s, "  Footage    not included"),
    };
    let _ = write!(s, "  Removed    API keys, and your home folder (shown as ~). Tool output, system prompts and raw logs are never copied.");
    s
}

fn summary_md(name: &str, level: Level, runs: &[Run], media: &[Media], versions: &[String], m: &Value, version: &str) -> String {
    let mut s = format!(
        "# How \"{name}\" was made\n\nShared with `assembly share` ({version}). Nothing in this file was made by an AI: it is read from the project and the AI tool's own logs.\n\n"
    );
    let mut all = Usage::default();
    let (mut wall, mut work, mut prompts, mut steps) = (0, 0, 0, 0);
    for r in runs {
        all.add(&r.usage());
        let (w, k) = r.times();
        wall += w;
        work += k;
        prompts += r.count(Kind::Prompt);
        steps += r.count(Kind::Step);
    }
    s.push_str("## At a glance\n\n");
    let _ = writeln!(s, "- **AI sessions:** {}", runs.len());
    let _ = writeln!(s, "- **Prompts:** {prompts} · **steps the agent took:** {steps}");
    let _ = writeln!(
        s,
        "- **Tokens:** {} total ({} new input, {} cache write, {} cache read, {} output)",
        big(all.total()),
        big(all.input),
        big(all.cache_write),
        big(all.cache_read),
        big(all.output)
    );
    let _ = writeln!(s, "- **Time:** {} working, {} start to end (gaps over 5 min count as idle)", dur(work), dur(wall));
    if level != Level::Prompts {
        let _ = writeln!(s, "- **Computer:** {}", machine_line(m));
    }
    let _ = writeln!(s, "- **Project:** {} media, {} tagged versions", media.len(), versions.len());
    if !runs.is_empty() {
        s.push_str("\n## Sessions\n\n| Tool | Started | Prompts | Steps | Working time | Tokens | Models |\n|---|---|---|---|---|---|---|\n");
        for r in runs {
            let models: Vec<&str> = r.models.keys().map(String::as_str).collect();
            let _ = writeln!(
                s,
                "| {} {} | {} | {} | {} | {} | {} | {} |",
                r.tool,
                r.version.as_deref().unwrap_or(""),
                day(r.start()),
                r.count(Kind::Prompt),
                r.count(Kind::Step),
                dur(r.times().1),
                big(r.usage().total()),
                models.join(", ")
            );
        }
        s.push_str("\n## Tokens by model\n\n| Model | New input | Cache write | Cache read | Output | Total |\n|---|---|---|---|---|---|\n");
        let mut by: BTreeMap<&str, Usage> = BTreeMap::new();
        for r in runs {
            for (k, u) in &r.models {
                by.entry(k).or_default().add(u);
            }
        }
        for (k, u) in by {
            let _ = writeln!(s, "| {k} | {} | {} | {} | {} | {} |", big(u.input), big(u.cache_write), big(u.cache_read), big(u.output), big(u.total()));
        }
    }
    if !versions.is_empty() {
        s.push_str("\n## Versions\n\n");
        versions.iter().for_each(|v| s.push_str(&format!("- {v}\n")));
    }
    if !media.is_empty() {
        s.push_str("\n## Media\n\n| Name | Kind | Length | Size | File |\n|---|---|---|---|---|\n");
        for x in media {
            let len = x.seconds.map(|v| format!("{v:.1} s")).unwrap_or_default();
            let file = match (level, x.bytes) {
                (Level::Footage, Some(b)) => format!("included ({})", size(b)),
                (_, Some(b)) => size(b),
                (_, None) if x.path.is_none() => "made in the project".into(),
                (_, None) => "not found on disk".into(),
            };
            let _ = writeln!(s, "| {} | {} | {len} | {} | {file} |", x.name, x.kind, x.size.as_deref().unwrap_or(""));
        }
    }
    s
}

fn prompts_md(name: &str, runs: &[Run]) -> String {
    let mut s = format!("# Prompts: {name}\n");
    for r in runs {
        let _ = write!(s, "\n## {} session, {}\n", r.tool, day(r.start()));
        for e in r.events.iter().filter(|e| e.kind == Kind::Prompt) {
            let who = e.helper.as_ref().map(|h| format!(" (to helper agent: {h})")).unwrap_or_default();
            let _ = write!(s, "\n**{}**{who}\n\n{}\n", time(&e.at), quote(&e.text));
        }
    }
    s
}

fn process_md(name: &str, runs: &[Run]) -> String {
    let mut s =
        format!("# Every step: {name}\n\nPrompts, the agent's steps (tool and its input, shortened) and its replies, in order. Tool output is not included.\n");
    for r in runs {
        let _ = write!(s, "\n## {} session, {} ({})\n", r.tool, day(r.start()), r.title.as_deref().unwrap_or(&r.id));
        let mut events: Vec<&Event> = r.events.iter().collect();
        events.sort_by(|a, b| a.at.cmp(&b.at));
        for e in events {
            let who = e.helper.as_ref().map(|h| format!(" [helper: {}]", clip(h, 40))).unwrap_or_default();
            let _ = match e.kind {
                Kind::Prompt => write!(s, "\n### {} Prompt{who}\n\n{}\n\n", time(&e.at), quote(&e.text)),
                Kind::Step => writeln!(s, "- `{}`{who} {}", time(&e.at), one_line(&e.text)),
                Kind::Reply => writeln!(s, "- `{}`{who} _reply:_ {}", time(&e.at), one_line(&e.text)),
                Kind::Tokens => Ok(()),
            };
        }
    }
    s
}

fn stats(name: &str, runs: &[Run], media: &[Media], versions: &[String], m: &Value, version: &str) -> Value {
    let u = |u: &Usage| json!({"input": u.input, "cache_write": u.cache_write, "cache_read": u.cache_read, "output": u.output, "total": u.total()});
    json!({
        "project": name,
        "shared_with": version,
        "computer": m,
        "sessions": runs.iter().map(|r| {
            let (wall, work) = r.times();
            json!({
                "tool": r.tool, "tool_version": r.version, "id": r.id, "title": r.title,
                "start": r.start(), "end": r.end(), "wall_seconds": wall, "working_seconds": work,
                "prompts": r.count(Kind::Prompt), "steps": r.count(Kind::Step), "helper_agents": r.helpers,
                "tokens": r.models.iter().map(|(k, v)| (k.clone(), u(v))).collect::<serde_json::Map<_, _>>(),
                "tokens_total": u(&r.usage()),
            })
        }).collect::<Vec<_>>(),
        "versions": versions,
        "media": media.iter().map(|x| json!({"name": x.name, "kind": x.kind, "seconds": x.seconds, "size": x.size, "bytes": x.bytes})).collect::<Vec<_>>(),
    })
}

fn write_zip(
    out: &Path,
    r: &Redact,
    project: &Path,
    project_text: &str,
    summary: &str,
    prompts: &str,
    process: &str,
    stats: &Value,
    level: Level,
    media: &[Media],
) -> Result<(), String> {
    use zip::write::SimpleFileOptions;
    let f = std::fs::File::create(out).map_err(|e| e.to_string())?;
    let mut z = zip::ZipWriter::new(f);
    let text = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let put = |z: &mut zip::ZipWriter<std::fs::File>, path: &str, body: &str| -> Result<(), String> {
        z.start_file(path, text).map_err(|e| e.to_string())?;
        z.write_all(r.text(body).as_bytes()).map_err(|e| e.to_string())
    };
    put(&mut z, "summary.md", summary)?;
    put(&mut z, "prompts.md", prompts)?;
    put(&mut z, "process.md", process)?;
    put(&mut z, "stats.json", &serde_json::to_string_pretty(stats).unwrap_or_default())?;
    let file = project.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_else(|| "project.assembly".into());
    put(&mut z, &format!("project/{file}"), project_text)?;
    // the project note the CLI keeps next to the project (`<project>.assembly.md`)
    let mut note = project.as_os_str().to_owned();
    note.push(".md");
    if let Ok(n) = std::fs::read_to_string(PathBuf::from(note)) {
        put(&mut z, &format!("project/{file}.md"), &n)?;
    }
    if level == Level::Footage {
        // video does not compress: stored as is (zip64 for files over 4 GB)
        let raw = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored).large_file(true);
        let mut used = HashSet::new();
        for (i, x) in media.iter().enumerate() {
            let (Some(p), Some(_)) = (&x.path, x.bytes) else { continue };
            let base = Path::new(p).file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_else(|| format!("media-{i}"));
            let name = if used.insert(base.clone()) { base } else { format!("{i}-{base}") };
            z.start_file(format!("footage/{name}"), raw).map_err(|e| e.to_string())?;
            let mut src = std::fs::File::open(p).map_err(|e| format!("{p}: {e}"))?;
            std::io::copy(&mut src, &mut z).map_err(|e| e.to_string())?;
        }
    }
    z.finish().map_err(|e| e.to_string())?;
    Ok(())
}

// ---------- removing private things ----------

struct Redact {
    home: Option<String>,
    keys: Vec<regex::Regex>,
}

impl Redact {
    fn new() -> Self {
        let pats = [
            r"sk-ant-[A-Za-z0-9_\-]{10,}",
            r"sk-(proj-)?[A-Za-z0-9_\-]{20,}",
            r"AKIA[0-9A-Z]{16}",
            r"gh[pousr]_[A-Za-z0-9]{20,}",
            r"github_pat_[A-Za-z0-9_]{20,}",
            r"xox[abpr]-[A-Za-z0-9\-]{10,}",
            r"AIza[0-9A-Za-z_\-]{30,}",
            r"(?i)bearer\s+[A-Za-z0-9_\-\.=]{16,}",
            r"\b[sr]k_(?:live|test)_[A-Za-z0-9]{10,}",
            r"\bsk_[A-Za-z0-9_]{20,}",
            r"\bhf_[A-Za-z0-9]{20,}",
            // with a kept part in group 1 (and 2): only the secret between them goes
            r#"(?i)((?:api[_-]?key|secret|password|access[_-]?token)["']?\s*[:=]\s*["']?)[^\s"',\[]{8,}"#,
            r#"(?i)(authorization["']?\s*[:=]\s*["']?(?:[a-z]+\s+)?)[^\s"',\[]{6,}"#,
            r#"(?i)(\b[a-z0-9_]*_(?:key|token|secret|password|passwd|pat)\b["']?\s*[:=]\s*["']?)[^\s"',\[]{8,}"#,
            r#"(?i)(\b[a-z][a-z0-9+.\-]*://[^\s:/@"']+:)[^\s@/"']+(@)"#,
        ];
        Redact {
            home: home().map(|h| h.to_string_lossy().trim_end_matches(['/', '\\']).to_string()).filter(|h| h.len() > 1),
            keys: pats.iter().filter_map(|p| regex::Regex::new(p).ok()).collect(),
        }
    }

    fn text(&self, s: &str) -> String {
        let mut out = s.to_string();
        for re in &self.keys {
            let with = if re.captures_len() > 1 { "${1}[removed]${2}" } else { "[removed key]" };
            out = re.replace_all(&out, with).into_owned();
        }
        if let Some(h) = &self.home {
            out = out.replace(&h.replace('\\', "\\\\"), "~").replace(h.as_str(), "~");
            // the user name also hides in tool folder names (`/tmp/x/-Users-sam/...`)
            if let Some(user) = Path::new(h).file_name().map(|u| u.to_string_lossy().into_owned()).filter(|u| u.chars().count() >= 3) {
                out = out.replace(&user, "user");
            }
        }
        out
    }
}

// ---------- small helpers ----------

fn stem(p: &Path) -> String {
    p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

fn slug(s: &str) -> String {
    let s: String = s.chars().map(|c| if c.is_alphanumeric() || c == '-' { c } else { '-' }).collect();
    let s = s.trim_matches('-').to_string();
    if s.is_empty() { "project".into() } else { s }
}

fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n { s.to_string() } else { s.chars().take(n.saturating_sub(1)).collect::<String>() + "…" }
}

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn quote(s: &str) -> String {
    s.lines().map(|l| format!("> {l}")).collect::<Vec<_>>().join("\n")
}

fn epoch(t: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(t).ok().map(|d| d.timestamp())
}

/// `2026-11-27 01:10` (UTC, as the logs keep it)
fn day(t: Option<&str>) -> String {
    t.map(|t| t.get(..16).unwrap_or(t).replace('T', " ")).unwrap_or_else(|| "?".into())
}

fn time(t: &str) -> String {
    t.get(11..16).unwrap_or("").to_string()
}

fn dur(s: i64) -> String {
    let (h, m) = (s / 3600, (s % 3600) / 60);
    if h > 0 {
        format!("{h}h {m:02}m")
    } else if m > 0 {
        format!("{m}m")
    } else {
        format!("{s}s")
    }
}

fn big(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => format!("{:.1}K", n as f64 / 1e3),
        _ => format!("{:.2}M", n as f64 / 1e6),
    }
}

fn size(b: u64) -> String {
    match b {
        0..1_048_576 => format!("{:.0} KB", b as f64 / 1024.0),
        1_048_576..1_073_741_824 => format!("{:.0} MB", b as f64 / 1_048_576.0),
        _ => format!("{:.1} GB", b as f64 / 1_073_741_824.0),
    }
}

fn machine_line(m: &Value) -> String {
    let parts: Vec<String> = [
        m["cpu"].as_str().map(str::to_string),
        m["ram_gb"].as_f64().map(|g| format!("{g:.0} GB RAM")),
        m["gpu"].as_str().map(str::to_string),
        m["os"].as_str().map(str::to_string),
    ]
    .into_iter()
    .flatten()
    .collect();
    parts.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_session_keeps_only_the_part_that_worked_on_the_project() {
        let log = [
            r#"{"type":"user","timestamp":"2026-11-27T00:00:00Z","message":{"role":"user","content":"free some disk space"}}"#,
            r#"{"type":"assistant","timestamp":"2026-11-27T00:00:30Z","message":{"id":"m0","model":"claude-opus-5-5","usage":{"input_tokens":999,"output_tokens":999},"content":[{"type":"tool_use","name":"Bash","input":{"command":"df -h"}}]}}"#,
            r#"{"type":"user","timestamp":"2026-11-27T01:00:00Z","version":"2.1","message":{"role":"user","content":"Make a 30 s cut <system-reminder>secret rules</system-reminder>"}}"#,
            r#"{"type":"assistant","timestamp":"2026-11-27T01:01:00Z","message":{"id":"m1","model":"claude-opus-5-5","usage":{"input_tokens":10,"cache_creation_input_tokens":100,"cache_read_input_tokens":1000,"output_tokens":5},"content":[{"type":"text","text":"On it."}]}}"#,
            r#"{"type":"assistant","timestamp":"2026-11-27T01:01:01Z","message":{"id":"m1","model":"claude-opus-5-5","usage":{"input_tokens":10,"cache_creation_input_tokens":100,"cache_read_input_tokens":1000,"output_tokens":5},"content":[{"type":"tool_use","name":"Bash","input":{"command":"assembly --project $K/demo.assembly run cut.txt"}}]}}"#,
            r#"{"type":"user","timestamp":"2026-11-27T01:02:00Z","message":{"role":"user","content":[{"type":"tool_result","content":"huge output"}]}}"#,
        ]
        .join("\n");
        let dir = std::env::temp_dir().join(format!("assembly-share-scope-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // the session ran in the project's folder, so `$K/demo.assembly` (the file name) counts
        let log = format!("{}\n{log}", json!({"type":"system","cwd":dir}));
        let f = dir.join("s.jsonl");
        std::fs::write(&f, &log).unwrap();
        let r = read_claude_session(&f, Some(&dir.join("demo.assembly"))).unwrap();
        assert_eq!(r.count(Kind::Prompt), 1);
        assert_eq!(r.events[0].text, "Make a 30 s cut");
        assert_eq!(r.count(Kind::Step), 1);
        assert!(r.events.iter().all(|e| !e.text.contains("huge output") && !e.text.contains("disk")));
        // the unrelated prompt's tokens are left out; one answer logged twice counts once
        assert_eq!(r.usage().total(), 1115);
        assert_eq!(r.times(), (61, 61));
        // picked by hand: all of it
        assert_eq!(read_claude_session(&f, None).unwrap().count(Kind::Prompt), 2);
        assert!(read_claude_session(&f, Some(&dir.join("other.assembly"))).is_none());
        // a same-named project in another folder is another project
        assert!(read_claude_session(&f, Some(&std::env::temp_dir().join("demo.assembly"))).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn codex_log_keeps_the_last_running_total() {
        let log = [
            r#"{"type":"session_meta","payload":{"id":"s1","cli_version":"0.9"}}"#,
            r#"{"type":"turn_context","payload":{"model":"gpt-x"}}"#,
            r#"{"timestamp":"2026-11-27T01:00:00Z","type":"event_msg","payload":{"type":"user_message","message":"tighten it"}}"#,
            r#"{"timestamp":"2026-11-27T01:00:05Z","type":"response_item","payload":{"type":"function_call","name":"shell","arguments":"{\"command\":[\"assembly\",\"run\"]}"}}"#,
            r#"{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":100,"cached_input_tokens":60,"output_tokens":7}}}}"#,
            r#"{"timestamp":"2026-11-27T01:00:09Z","type":"event_msg","payload":{"type":"item_completed","item":{"type":"UserMessage","content":[{"type":"text","text":"now add captions"}]}}}"#,
            r#"{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":300,"cached_input_tokens":200,"output_tokens":20}}}}"#,
        ]
        .join("\n");
        let r = read_codex(&log);
        assert_eq!(r.count(Kind::Prompt), 2);
        assert_eq!(r.events[1].text, "shell: assembly run");
        let u = &r.models["gpt-x"];
        assert_eq!((u.input, u.cache_read, u.output), (100, 200, 20));
    }

    #[test]
    fn redaction_removes_keys_and_home() {
        let r = Redact { home: Some("/Users/sam".into()), keys: Redact::new().keys };
        // Fake key, built from parts so secret scanners don't flag this test.
        let fake_key = ["sk", "ant", "api03", "abcdefghijklmnop"].join("-");
        let out = r.text(&format!("key {fake_key} in /Users/sam/clips/a.mov, /tmp/c/-Users-sam/x, api_key=\"abcd1234efgh\" input_tokens: 12345678"));
        assert!(!out.contains("sk-ant-api03") && !out.contains("abcd1234efgh") && !out.contains("sam"));
        assert!(out.contains("~/clips/a.mov") && out.contains("input_tokens: 12345678"));
        // more key shapes (fake values, built from parts)
        let v = ["Zx9", "Qw8", "Er7", "Ty6", "Ui5", "Op4", "As3"].concat();
        let text = format!(
            "Authorization: Token {v}\n{}{v}\n{}{v}\nhttps://bob:{v}@example.com/x\nX_KEY={v}\nOPENAI_API_KEY={v} max_tokens: 4096",
            ["sk", "live", ""].join("_"),
            ["hf", ""].join("_")
        );
        let out = r.text(&text);
        assert!(!out.contains(&v), "{out}");
        assert!(
            out.contains("Authorization: Token [removed]") && out.contains("https://bob:[removed]@example.com/x") && out.contains("X_KEY=[removed]"),
            "{out}"
        );
        assert!(out.contains("max_tokens: 4096"), "{out}");
    }

    #[test]
    fn versions_and_media_from_a_project() {
        let p = json!({"items": {
            "1": {"name": "Cut v1", "metadata": {"appa.edit": "Cut", "appa.version": "1", "appa.versionName": "Rough", "appa.stage": "Edit"}, "kind": {"Sequence": {}}},
            "2": {"name": "a.mov", "metadata": {}, "kind": {"Media": {"media": {"File": {"path": "/nope/a.mov"}}, "info": {"kind": "Movie", "duration": 508032000000u64, "video": {"width": 1920, "height": 1080}}}}}
        }});
        assert_eq!(versions_of(&p), ["Cut v1 \"Rough\" (Edit)"]);
        let m = media_of(&p);
        assert_eq!((m[0].seconds, m[0].size.as_deref(), m[0].bytes), (Some(2.0), Some("1920x1080"), None));
    }

    /// `--with-footage` packs only media files the engine imports, and the preview names every one it packs.
    #[test]
    fn footage_packs_only_media_files_and_the_preview_lists_them() {
        let dir = std::env::temp_dir().join(format!("assembly-share-footage-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (clip, key) = (dir.join("a.mov"), dir.join("id_rsa"));
        std::fs::write(&clip, b"movie").unwrap();
        std::fs::write(&key, b"secret").unwrap();
        let item =
            |name: &str, path: &Path| json!({"name": name, "metadata": {}, "kind": {"Media": {"media": {"File": {"path": path}}, "info": {"kind": "Movie"}}}});
        let m = media_of(&json!({"items": {"1": item("a.mov", &clip), "2": item("key", &key)}}));
        assert_eq!(m.iter().map(|x| x.bytes).collect::<Vec<_>>(), [Some(5), None]);
        let out = preview("p", &dir.join("p-share.zip"), Level::Footage, &[], &m, &[], &json!({}));
        assert!(out.contains("INCLUDED: 1 files") && out.contains(&*clip.to_string_lossy()) && !out.contains("id_rsa"), "{out}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_session_counts_only_when_a_call_names_the_project() {
        let dir = std::env::temp_dir().join(format!("assembly-share-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let write = |name: &str, body: &str| {
            let f = dir.join(name);
            std::fs::write(&f, body).unwrap();
            f
        };
        let call =
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Bash","input":{"command":"assembly --project $K/demo.assembly run x"}}]}}"#;
        let worked = write("a.jsonl", &format!("{}\n{call}", json!({"type":"session_meta","payload":{"cwd":dir}})));
        let elsewhere = write("d.jsonl", &format!("{}\n{call}", json!({"type":"session_meta","payload":{"cwd":"/somewhere/else"}})));
        let full = dir.join("demo.assembly");
        let by_path = write("e.jsonl", &json!({"type":"assistant","message":{"content":[{"type":"tool_use","name":"Bash","input":{"command":format!("assembly --project {} run x", full.display())}}]}}).to_string());
        let output_only = write("b.jsonl", r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"demo.assembly"}]}}"#);
        let shared = write(
            "c.jsonl",
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Bash","input":{"command":"assembly share demo.assembly"}}]}}"#,
        );
        assert_eq!(names_project(&worked, &full), Some("its file name, in the project's folder"));
        assert_eq!(names_project(&by_path, &full), Some("the project's full path"), "the full path counts wherever the session ran");
        assert!(names_project(&elsewhere, &full).is_none(), "the file name alone counts only in the project's folder");
        assert!(names_project(&output_only, &full).is_none());
        assert!(names_project(&shared, &full).is_none());
        // a longer name that ends in the project's name is another project (`x.base.assembly` vs `demo.assembly`)
        let longer = write(
            "f.jsonl",
            &format!("{}\n{}", json!({"type":"session_meta","payload":{"cwd":dir}}), call.replace("$K/demo.assembly", "$K/f2r1rev3.demo.assembly")),
        );
        assert!(names_project(&longer, &full).is_none());
        assert!(!names("cp base.assembly.bak", "base.assembly") && names("--project \"base.assembly\"", "base.assembly"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn chat_log_of_the_project_is_read_and_the_command_writes_next_to_it() {
        use sha2::{Digest, Sha256};
        let dir = std::fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("assembly-share-chat-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let project = dir.join("cut.assembly");
        std::fs::write(&project, r#"{"format":"assembly.project","project":{"name":"Cut","items":{}}}"#).unwrap();
        let abs = project.to_string_lossy().into_owned();
        let logs = dir.join("assistant/threads-v1");
        std::fs::create_dir_all(&logs).unwrap();
        let log = [
            r#"{"actor":"user","at":1795815311052,"kind":"chat","summary":"make it black and white"}"#,
            r#"{"actor":"user","at":1795815321419,"kind":"swatch","picked":"Color","summary":"Change: Color"}"#,
            r#"{"actor":"assistant","at":1795815586761,"kind":"command","refs":{"id":"color.set","params":{"saturation":0}},"summary":"ran"}"#,
            r#"{"actor":"assistant","at":1795815586800,"kind":"usage","refs":{"input_tokens":5,"output_tokens":7},"summary":"usage"}"#,
            r#"{"actor":"assistant","at":1795815586900,"kind":"chat","summary":"Done: black and white."}"#,
        ]
        .join("\n");
        std::fs::write(logs.join(format!("{:x}.jsonl", Sha256::digest(abs.as_bytes()))), log).unwrap();
        let r = read_chat(&project).unwrap();
        assert_eq!((r.count(Kind::Prompt), r.count(Kind::Step), r.count(Kind::Reply)), (2, 1, 1));
        assert_eq!(r.events[1].text, "Picked: Color");
        assert_eq!(r.usage().total(), 12);
        assert!(r.start().unwrap().starts_with("2026-"));

        let mut s = Session::default();
        assert!(s.execute(CMD, json!({})).is_err(), "an unsaved project has nowhere to write");
        s.path = Some(abs);
        assert!(s.execute(CMD, json!({"include": "everything else"})).is_err());
        let done = s.execute(CMD, json!({"include": "prompts"})).unwrap();
        let written = std::fs::read_to_string(done["written"].as_str().unwrap()).unwrap();
        assert!(written.contains("make it black and white") && done["written"].as_str().unwrap().ends_with("Cut-prompts.md"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
