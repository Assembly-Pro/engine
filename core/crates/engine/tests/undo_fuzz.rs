//! Seeded undo fuzz: random runs of edit commands with plausible params (real clip, item and
//! track ids, times inside the timeline) on a fixture project, or on copies of real projects.
//! After every command that succeeds: one Undo takes the project back exactly and Redo brings
//! the edit back; a command that changes the project leaves exactly one undo step, and one that
//! leaves a step changed something. After each run: undoing every step gives back the project
//! the run started from, and redoing them gives back where it ended.
//!
//! Deterministic: the same seed and project give the same calls.
//! - `UNDO_FUZZ_SEED` (default 0x5EED_0DD0), `UNDO_FUZZ_RUNS` (runs per project, default 60),
//!   `UNDO_FUZZ_STEPS` (commands per run, default 20)
//! - `UNDO_FUZZ_PROJECTS`: `:`-separated project files to fuzz (opened read-only; writes go to a
//!   scratch folder) instead of the built-in fixture
//! - `UNDO_FUZZ_ONLY`: only command ids starting with this prefix
//! - `UNDO_FUZZ_REPORT`: write per-command counts (TSV) to this file
//! - `UNDO_FUZZ_KEEP_GOING`: report problems without failing the test (for measuring)
//!
//! Rerun one failing call: the problem line names the project, run, step, command and params.

use assembly_engine::{FsServices, Services, Session, commands};
use assembly_project::Project;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Commands the fuzz never calls: they leave the project (open, close, new project, recover),
/// write outside it (save, export, render, prefs), reach the network or AI, record from a device,
/// start long background jobs, or only drive the window. They are not edits.
const SKIP_PREFIXES: &[&str] = &[
    "file.open",
    "file.close",
    "file.save",
    "file.newProject",
    "file.recover",
    "file.discardRecovery",
    "file.revert",
    "file.import",
    "file.export",
    "file.quit",
    "file.exit",
    "file.projectManager",
    "export.",
    "render.",
    "app.",
    "ui.",
    "window.",
    "help.",
    "prefs.",
    "settings.",
    "assistant.",
    "chat.",
    "workflow.",
    "analysis.",
    "ai.",
    "router.",
    "market",
    "update.",
    "jobs.",
    "proxies.",
    "proxy.",
    "relink.",
    "audio.voiceover.",
    "audio.mixer.record",
    "narration.",
    "transcribe",
    "transcript.transcribe",
    "media.browse",
    "assets.",
    "asset.",
    "plugins.",
    "scene3d.",
    "demo.",
    "debug.",
    "perf.",
    "history.",
    "edit.undo",
    "edit.redo",
    "engine.",
];

/// Substrings that mark a command as a long job or an outside call wherever it lives.
const SKIP_CONTAINS: &[&str] = &[
    "export",
    "render",
    "transcribe",
    "analyze",
    "analyse",
    "download",
    "upload",
    "reveal",
    "openUrl",
    "browser",
    "record",
    "stabilize",
    "track.subject",
    "detect",
];

/// Commands that delete, move, rename or clean files on disk. Never called: on 2026-11-28 the fuzz
/// called `media.makeOffline {deleteFiles: true}` on copies of real projects and it deleted the
/// original footage they pointed at (it uses `std::fs::remove_file`, past `FuzzServices`).
const DISK: &[&str] = &[
    "media.makeOffline",
    "deletePreset",
    "renamePreset",
    "savePreset",
    "Cache",
    "cache",
    "clean",
    "Clean",
    "consolidate",
    "Consolidate",
    "trash",
    "Trash",
    "purge",
    "save",
    "Save",
    "write",
    "Write",
    "move.file",
    "rename.file",
    "media.move",
    "media.rename",
    "media.delete",
    "reveal",
    "install",
    "uninstall",
];

fn skipped(id: &str) -> bool {
    SKIP_PREFIXES.iter().any(|p| id.starts_with(p)) || SKIP_CONTAINS.iter().any(|c| id.contains(c)) || DISK.iter().any(|d| id.contains(d))
}

/// Params that name files or ask for files to go: never sent.
fn disk_param(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    ["path", "dir", "folder", "file", "dest", "output", "location", "delete", "trash", "overwrite", "url"].iter().any(|w| k.contains(w))
}

/// Points every absolute path in the project at a folder inside `sandbox` that does not exist, so
/// no command can reach a real file the project names (footage, images, sidecars).
fn sandbox_paths(project: &Project, sandbox: &str) -> Project {
    fn walk(v: &mut Value, sandbox: &str) {
        match v {
            Value::String(t) if t.starts_with('/') && !t.starts_with(sandbox) => *t = format!("{sandbox}/sandboxed{t}"),
            Value::Array(a) => a.iter_mut().for_each(|x| walk(x, sandbox)),
            Value::Object(o) => o.values_mut().for_each(|x| walk(x, sandbox)),
            _ => {}
        }
    }
    let mut v = serde_json::to_value(project).unwrap();
    walk(&mut v, sandbox);
    serde_json::from_value(v).unwrap()
}

/// Opens a project file read-only, with every path in it moved into the sandbox (see
/// [`sandbox_paths`]).
fn open_sandboxed(path: &str, scratch: &str) -> Session {
    let mut s = Session::new(Arc::new(FuzzServices { inner: FsServices, scratch: scratch.to_string() }));
    s.execute("file.open", json!({"path": path})).unwrap_or_else(|e| panic!("open {path}: {e}"));
    s.project = Arc::new(sandbox_paths(&s.project, scratch));
    s.path = None;
    s.media = Default::default();
    s
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        if n == 0 { 0 } else { (self.next() % n as u64) as usize }
    }
    fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
    fn pick<'a, T>(&mut self, v: &'a [T]) -> Option<&'a T> {
        if v.is_empty() { None } else { Some(&v[self.below(v.len())]) }
    }
}

/// Parameter names a command's params doc mentions (`"key":` or `key:`), each with the doc text
/// of its type (same reader as `command_fuzz.rs`).
fn doc_keys(doc: &str) -> Vec<(String, String)> {
    let b = doc.as_bytes();
    let mut out: Vec<(String, String)> = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i].is_ascii_alphabetic() || b[i] == b'_' {
            let start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            let word = &doc[start..i];
            let mut j = i;
            if j < b.len() && b[j] == b'"' {
                j += 1;
            }
            if j < b.len() && b[j] == b':' && !out.iter().any(|k| k.0 == word) {
                let (mut depth, mut quote, mut e) = (0i32, false, j + 1);
                while e < b.len() {
                    match b[e] {
                        b'"' => quote = !quote,
                        _ if quote => {}
                        b'[' | b'{' | b'(' => depth += 1,
                        b']' | b'}' | b')' if depth == 0 => break,
                        b']' | b'}' | b')' => depth -= 1,
                        b',' if depth == 0 => break,
                        _ => {}
                    }
                    e += 1;
                }
                out.push((word.to_string(), doc[j + 1..e].to_string()));
            }
        } else {
            i += 1;
        }
    }
    out
}

/// What exists right now, so params can name real things.
struct World {
    clips: Vec<u64>,
    captions: Vec<u64>,
    items: Vec<u64>,
    sequences: Vec<u64>,
    tracks: Vec<String>,
    duration: f64,
    transitions: Vec<u64>,
    markers: Vec<u64>,
}

fn world(s: &Session) -> World {
    let mut w =
        World { clips: vec![], captions: vec![], items: vec![], sequences: vec![], tracks: vec![], duration: 10.0, transitions: vec![], markers: vec![] };
    w.items = s.project.items.keys().map(|i| i.0).collect();
    w.sequences = s.project.sequences().map(|i| i.id.0).collect();
    if let Some(q) = s.active_sequence() {
        for t in q.all_tracks() {
            w.tracks.push(t.name.clone());
            w.clips.extend(t.items.iter().map(|c| c.id.0));
            w.transitions.extend(t.transitions.iter().map(|x| x.id.0));
        }
        w.duration = q.duration().seconds().max(1.0);
        w.captions.extend(q.caption_tracks.iter().flat_map(|t| t.captions.iter().map(|c| c.id.0)));
        w.markers.extend(q.markers.iter().map(|m| m.id.0));
    }
    w
}

/// A plausible value for one documented param.
fn value_for(rng: &mut Rng, key: &str, ty: &str, w: &World) -> Value {
    let k = key.to_ascii_lowercase();
    let t = ty.trim();
    if t.starts_with('"') {
        let inner = t.trim_start_matches('"').split('"').next().unwrap_or("");
        let opts: Vec<&str> = inner.split('|').collect();
        return json!(rng.pick(&opts).copied().unwrap_or(""));
    }
    let id = |rng: &mut Rng, pool: &[u64]| rng.pick(pool).copied().map(Value::from).unwrap_or(json!(1));
    let ids = |rng: &mut Rng, pool: &[u64]| {
        let n = 1 + rng.below(3);
        let mut v: Vec<u64> = (0..n).filter_map(|_| rng.pick(pool).copied()).collect();
        v.dedup();
        json!(v)
    };
    let many = t.starts_with('[');
    let numeric =
        ["id", "tick", "n", "f64", "f32", "i64", "u32", "u64", "int", "num", "index", "frames", "seconds", "px", "0..", "1.."].iter().any(|x| t.contains(x));
    let pool: Option<&[u64]> = match k.as_str() {
        "clip" | "clips" | "clipid" | "clipids" | "target" | "with" | "other" => Some(&w.clips),
        "caption" | "captions" => Some(&w.captions),
        "sequence" | "sequences" | "seq" | "nest" => Some(&w.sequences),
        "transition" | "transitions" => Some(&w.transitions),
        "marker" | "markers" if numeric || many => Some(&w.markers),
        "item" | "items" | "source" | "media" | "parent" | "bin" | "folder" => Some(&w.items),
        _ => None,
    };
    if let Some(pool) = pool
        && (numeric || many || t.contains("id"))
    {
        return if many { ids(rng, pool) } else { id(rng, pool) };
    }
    if k.contains("track") {
        let name = rng.pick(&w.tracks).cloned().unwrap_or_else(|| "V1".into());
        if t.contains("str") || !numeric {
            return if many { json!([name]) } else { json!(name) };
        }
        return json!(rng.below(w.tracks.len().max(1)));
    }
    if t.contains("bool") {
        return json!(rng.chance(50));
    }
    if k.contains("color") || k.contains("colour") {
        return json!(*rng.pick(&["#336699", "#ff0000", "#00ff88", "#ffffff"]).unwrap());
    }
    let timeish = ["seconds", "time", "at", "start", "end", "in", "out", "until", "from", "to", "position", "pos"];
    if timeish.iter().any(|x| k == *x || k.ends_with(&format!("{x}seconds")) || k.starts_with(x) && k.ends_with("seconds")) && (numeric || t.contains("f64")) {
        return json!((rng.unit() * w.duration * 1000.0).round() / 1000.0);
    }
    if k.contains("duration") || k.contains("length") {
        return json!(0.5 + (rng.unit() * 4.0 * 100.0).round() / 100.0);
    }
    if k.contains("frames") || k.contains("delta") || k.contains("offset") || k == "by" || k == "amount" || k == "count" || k == "n" {
        return json!(rng.below(21) as i64 - 10);
    }
    if k.contains("speed") || k.contains("rate") {
        return json!(*rng.pick(&[0.5, 1.0, 1.5, 2.0]).unwrap());
    }
    if k.contains("db") || k.contains("volume") || k.contains("gain") || k.contains("level") {
        return json!(rng.below(13) as f64 - 6.0);
    }
    if numeric || t.contains("f64") || t.contains("number") {
        return json!(*rng.pick(&[0.0, 1.0, 2.0, 0.5, 3.0, 25.0, 50.0]).unwrap());
    }
    if many {
        return json!([]);
    }
    if t.starts_with('{') {
        return json!({});
    }
    json!(format!("fuzz {}", rng.below(100)))
}

fn params_for(rng: &mut Rng, keys: &[(String, String)], w: &World) -> Value {
    let mut m = serde_json::Map::new();
    for (k, ty) in keys.iter().filter(|k| !disk_param(&k.0)) {
        // optional keys show up half the time, others most of the time
        let p = if ty.contains('?') { 45 } else { 85 };
        if rng.chance(p) {
            m.insert(k.clone(), value_for(rng, k, ty, w));
        }
    }
    Value::Object(m)
}

/// Where two JSON values first differ ("items.12.kind.Sequence.tracks.0.items.3.start: 1 vs 2").
fn first_diff(a: &Value, b: &Value, path: &mut Vec<String>) -> Option<String> {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            for (k, va) in x {
                path.push(k.clone());
                let d = match y.get(k) {
                    Some(vb) => first_diff(va, vb, path),
                    None => Some(format!("{}: key only before", path.join("."))),
                };
                path.pop();
                if d.is_some() {
                    return d;
                }
            }
            y.keys().find(|k| !x.contains_key(*k)).map(|k| format!("{}.{k}: key only after", path.join(".")))
        }
        (Value::Array(x), Value::Array(y)) => {
            for (i, (va, vb)) in x.iter().zip(y).enumerate() {
                path.push(i.to_string());
                let d = first_diff(va, vb, path);
                path.pop();
                if d.is_some() {
                    return d;
                }
            }
            (x.len() != y.len()).then(|| format!("{}: {} vs {} entries", path.join("."), x.len(), y.len()))
        }
        _ if a != b => {
            let short = |v: &Value| {
                let t = v.to_string();
                if t.len() > 80 { format!("{}...", &t[..80]) } else { t }
            };
            Some(format!("{}: {} vs {}", path.join("."), short(a), short(b)))
        }
        _ => None,
    }
}

fn diff(a: &Project, b: &Project) -> String {
    match (serde_json::to_value(a), serde_json::to_value(b)) {
        (Ok(x), Ok(y)) => first_diff(&x, &y, &mut Vec::new()).unwrap_or_else(|| "differs outside the saved fields".into()),
        _ => "not serializable".into(),
    }
}

/// Reads go to the real files; writes only into the scratch folder (a project or its footage is
/// never written); no network.
struct FuzzServices {
    inner: FsServices,
    scratch: String,
}

impl Services for FuzzServices {
    fn read_file(&self, path: &str) -> std::io::Result<Vec<u8>> {
        self.inner.read_file(path)
    }
    fn write_file(&self, path: &str, data: &[u8]) -> std::io::Result<()> {
        if !path.starts_with(&self.scratch) {
            return Err(std::io::Error::other(format!("undo fuzz: no writes outside the scratch folder ({path})")));
        }
        self.inner.write_file(path, data)
    }
    fn file_size(&self, path: &str) -> std::io::Result<u64> {
        self.inner.file_size(path)
    }
    fn read_range(&self, path: &str, offset: u64, len: usize) -> std::io::Result<Vec<u8>> {
        self.inner.read_range(path, offset, len)
    }
    fn reader(&self, path: &str) -> Option<std::io::Result<assembly_media::SharedReader>> {
        self.inner.reader(path)
    }
    fn list_dir(&self, dir: &str) -> Option<std::io::Result<Vec<String>>> {
        self.inner.list_dir(dir)
    }
    fn home_dir(&self) -> Option<String> {
        Some(self.scratch.clone())
    }
    fn asset_library_dir(&self) -> Option<std::path::PathBuf> {
        Some(std::path::PathBuf::from(&self.scratch).join("Asset Library"))
    }
}

#[derive(Default, Clone)]
struct Counts {
    ok: usize,
    by_kind: BTreeMap<&'static str, usize>,
}

struct Report {
    per_command: BTreeMap<String, Counts>,
    problems: Vec<String>,
    shown: BTreeMap<(String, &'static str), usize>,
}

impl Report {
    fn hit(&mut self, cmd: &str, kind: &'static str, detail: String) {
        *self.per_command.entry(cmd.to_string()).or_default().by_kind.entry(kind).or_default() += 1;
        let n = self.shown.entry((cmd.to_string(), kind)).or_default();
        *n += 1;
        // the first few of each kind per command are printed; the counts hold the rest
        if *n <= 3 {
            eprintln!("{kind} {detail}");
        }
        self.problems.push(format!("{kind} {cmd}"));
    }
}

fn fixture() -> Session {
    let mut s = Session::default();
    let mut run = |id: &str, p: Value| s.execute(id, p).unwrap_or_else(|e| panic!("fixture {id}: {e}"));
    run("file.newSequence", json!({"name": "Fixture", "width": 640, "height": 360, "fps": 30, "video": 3, "audio": 2}));
    let matte = run("file.newColorMatte", json!({"color": "#336699", "seconds": 3}))["item"].clone();
    run("timeline.place", json!({"item": matte, "seconds": 0, "insert": false}));
    let bars = run("file.newBarsAndTone", json!({"seconds": 4}))["item"].clone();
    run("timeline.place", json!({"item": bars, "seconds": 3, "insert": false}));
    run("timeline.place", json!({"item": matte, "seconds": 8, "insert": false}));
    run("graphics.newText", json!({"text": "Fuzz", "seconds": 2, "time": 1}));
    run("markers.add", json!({"name": "M1"}));
    run("file.newSequence", json!({"name": "Second", "width": 640, "height": 360, "fps": 30, "video": 2, "audio": 2}));
    run("timeline.place", json!({"item": bars, "seconds": 0, "insert": false}));
    s
}

#[test]
fn undo_takes_every_edit_back() {
    let scratch = std::env::temp_dir().join(format!("assembly-undo-fuzz-{}", std::process::id()));
    std::fs::create_dir_all(&scratch).unwrap();
    std::env::set_current_dir(&scratch).unwrap();
    let scratch_s = scratch.to_string_lossy().into_owned();

    let seed: u64 = std::env::var("UNDO_FUZZ_SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(0x5EED_0DD0);
    let runs: usize = std::env::var("UNDO_FUZZ_RUNS").ok().and_then(|s| s.parse().ok()).unwrap_or(60);
    let steps: usize = std::env::var("UNDO_FUZZ_STEPS").ok().and_then(|s| s.parse().ok()).unwrap_or(20);
    let only = std::env::var("UNDO_FUZZ_ONLY").unwrap_or_default();
    let keep_going = std::env::var("UNDO_FUZZ_KEEP_GOING").is_ok();
    let verbose = std::env::var("UNDO_FUZZ_VERBOSE").is_ok();
    let projects: Vec<String> =
        std::env::var("UNDO_FUZZ_PROJECTS").map(|v| v.split(':').filter(|p| !p.is_empty()).map(str::to_string).collect()).unwrap_or_default();

    let specs: Vec<_> = commands::command_specs().iter().filter(|c| c.journal && c.id.starts_with(&only) && !skipped(c.id)).collect();
    let keys: Vec<Vec<(String, String)>> = specs.iter().map(|c| doc_keys(c.params)).collect();
    let mut report = Report { per_command: BTreeMap::new(), problems: Vec::new(), shown: BTreeMap::new() };
    let mut slow: Vec<(u128, String)> = Vec::new();
    let mut calls = 0usize;
    let started = Instant::now();

    let names: Vec<String> = if projects.is_empty() { vec!["fixture".into()] } else { projects.clone() };
    for (pi, name) in names.iter().enumerate() {
        let mut s = if projects.is_empty() { fixture() } else { open_sandboxed(name, &scratch_s) };
        // the run starts from a clean history on the project as opened
        s.history.undo.clear();
        s.history.redo.clear();
        let (p0, st0, h0) = (s.project.clone(), s.state.clone(), s.history.clone());
        let label = std::path::Path::new(name).file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
        let mut rng = Rng(seed ^ (pi as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
        for run in 0..runs {
            s.project = p0.clone();
            s.state = st0.clone();
            s.history = h0.clone();
            // each run starts on a random sequence
            if let Some(&q) = rng.pick(&world(&s).sequences) {
                let _ = s.execute("sequence.open", json!({"item": q}));
            }
            s.history.undo.clear();
            s.history.redo.clear();
            let start = s.project.clone();
            let mut done: Vec<String> = Vec::new();
            for step in 0..steps {
                let w = world(&s);
                // a third of the steps first change what is selected or where the playhead is
                if rng.chance(33) {
                    let setup = match rng.below(3) {
                        0 if !w.clips.is_empty() => {
                            let n = 1 + rng.below(3);
                            let c: Vec<u64> = (0..n).filter_map(|_| rng.pick(&w.clips).copied()).collect();
                            Some(("timeline.select", json!({"clips": c})))
                        }
                        1 => Some(("playhead.set", json!({"seconds": (rng.unit() * w.duration * 100.0).round() / 100.0}))),
                        _ => Some(("edit.selectAll", json!({}))),
                    };
                    if let Some((id, p)) = setup {
                        let before = s.project.clone();
                        let undo_len = s.history.undo.len();
                        if s.execute(id, p.clone()).is_ok() && s.history.undo.len() == undo_len && *s.project != *before {
                            report.hit(id, "CHANGE-WITHOUT-UNDO", format!("[{label} run {run} step {step}] {id} {p}: {}", diff(&before, &s.project)));
                        }
                    }
                }
                // a random command, with up to four param sets until one runs
                let ci = rng.below(specs.len());
                let spec = specs[ci];
                let w = world(&s);
                for attempt in 0..4 {
                    let params = if attempt == 0 && rng.chance(40) { json!({}) } else { params_for(&mut rng, &keys[ci], &w) };
                    let before = s.project.clone();
                    let undo_len = s.history.undo.len();
                    let top = s.history.undo.last().map(|u| u.1.clone());
                    let at = format!("[{label} run {run} step {step}] {} {}", spec.id, {
                        let t = params.to_string();
                        if t.len() > 200 { format!("{}...", &t[..200]) } else { t }
                    });
                    if verbose {
                        eprintln!("CALL {at}");
                    }
                    let t0 = Instant::now();
                    let r = s.execute(spec.id, params.clone());
                    let took = t0.elapsed();
                    calls += 1;
                    if took > Duration::from_secs(2) {
                        slow.push((took.as_millis(), at.clone()));
                    }
                    if r.is_err() {
                        continue;
                    }
                    report.per_command.entry(spec.id.to_string()).or_default().ok += 1;
                    let after = s.project.clone();
                    let changed = *after != *before;
                    let pushed = s.history.undo.len() as isize - undo_len as isize;
                    // the steps below the new ones must be the ones that were there
                    let kept = top.as_ref().is_none_or(|t| s.history.undo.get(undo_len - 1).is_some_and(|u| Arc::ptr_eq(&u.1, t)));
                    if !kept || pushed < 0 {
                        report.hit(spec.id, "HISTORY-REWRITTEN", format!("{at}: undo steps {undo_len} -> {}", s.history.undo.len()));
                        // the old steps are gone: this run cannot be checked further
                        break;
                    }
                    if pushed == 1 && !changed {
                        report.hit(spec.id, "EMPTY-UNDO-STEP", format!("{at}: label {:?}", s.history.undo.last().map(|u| &u.0)));
                    }
                    if changed {
                        // what the person does: Edit > Undo once (a gesture still running is
                        // committed first, as in the app), then Edit > Redo
                        let history_after = s.history.clone();
                        let _ = s.execute("edit.undo", json!({}));
                        let mut undone = 1;
                        if *s.project != *before {
                            if pushed > 1 {
                                report.hit(
                                    spec.id,
                                    "MULTI-STEP",
                                    format!("{at}: {pushed} undo steps {:?}", s.history.undo.iter().skip(undo_len).map(|u| &u.0).collect::<Vec<_>>()),
                                );
                                while undone < pushed && s.execute("edit.undo", json!({})).is_ok() {
                                    undone += 1;
                                }
                            }
                            if *s.project != *before {
                                let kind = if pushed == 0 { "CHANGE-WITHOUT-UNDO" } else { "UNDO-MISMATCH" };
                                report.hit(spec.id, kind, format!("{at}: {}", diff(&before, &s.project)));
                            }
                        }
                        for _ in 0..undone {
                            let _ = s.execute("edit.redo", json!({}));
                        }
                        if *s.project != *after {
                            if pushed > 0 {
                                report.hit(spec.id, "REDO-MISMATCH", format!("{at}: {}", diff(&after, &s.project)));
                            }
                            // carry on from the edited project with its own history
                            s.project = after.clone();
                            s.history = history_after;
                        }
                        for _ in 0..s.history.undo.len().saturating_sub(undo_len) {
                            done.push(spec.id.to_string());
                        }
                    }
                    break;
                }
            }
            // undo the whole run
            let end = s.project.clone();
            let steps_taken = s.history.undo.len();
            while s.undo().is_some() {}
            if *s.project != *start {
                report.hit(
                    "(run)",
                    "UNDO-ALL-MISMATCH",
                    format!("[{label} run {run}] after {steps_taken} steps ({}): {}", done.join(", "), diff(&start, &s.project)),
                );
            }
            while s.redo().is_some() {}
            if *s.project != *end {
                report.hit("(run)", "REDO-ALL-MISMATCH", format!("[{label} run {run}] after {steps_taken} steps: {}", diff(&end, &s.project)));
            }
        }
        eprintln!("undo fuzz: {label} done ({runs} runs), {calls} calls so far, {:.0} s", started.elapsed().as_secs_f64());
    }

    slow.sort_by_key(|x| std::cmp::Reverse(x.0));
    let mut tsv = String::from("command\tran_ok\tproblems\tkinds\n");
    for (cmd, c) in &report.per_command {
        let total: usize = c.by_kind.values().sum();
        let kinds: Vec<String> = c.by_kind.iter().map(|(k, n)| format!("{k}={n}")).collect();
        tsv.push_str(&format!("{cmd}\t{}\t{total}\t{}\n", c.ok, kinds.join(",")));
    }
    if let Ok(path) = std::env::var("UNDO_FUZZ_REPORT") {
        std::fs::write(&path, &tsv).unwrap();
    }
    let ran: usize = report.per_command.values().filter(|c| c.ok > 0).count();
    let bad: Vec<(&String, usize)> = report.per_command.iter().map(|(k, c)| (k, c.by_kind.values().sum::<usize>())).filter(|x| x.1 > 0).collect();
    eprintln!(
        "undo fuzz: {} commands eligible, {ran} ran at least once, {calls} calls, {} problems in {} commands; slowest: {:?}",
        specs.len(),
        report.problems.len(),
        bad.len(),
        &slow[..slow.len().min(5)]
    );
    if std::env::var("UNDO_FUZZ_UNRAN").is_ok() {
        let unran: Vec<&str> = specs.iter().map(|c| c.id).filter(|id| report.per_command.get(*id).is_none_or(|c| c.ok == 0)).collect();
        eprintln!("never ran ({}): {}", unran.len(), unran.join(" "));
    }
    for (cmd, n) in &bad {
        eprintln!("  {n}\t{cmd}\t{:?}", report.per_command[*cmd].by_kind);
    }
    let _ = std::fs::remove_dir_all(&scratch);
    if !keep_going {
        assert!(report.problems.is_empty(), "{} undo problems (listed above)", report.problems.len());
    }
}

/// Each of these left two undo steps, or a step that changed nothing, before one command became
/// one step (found by the fuzz above).
#[test]
fn one_command_is_one_undo_step() {
    let mut s = fixture();
    let clip = s.active_sequence().and_then(|q| q.all_tracks().flat_map(|t| t.items.iter()).next().map(|c| c.id.0)).unwrap();
    let before = s.project.clone();
    let n = s.history.undo.len();
    // Color Grade is applied first, then set: one step
    s.execute("color.auto", json!({"clip": clip})).unwrap();
    assert_eq!(s.history.undo.len(), n + 1);
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(*s.project, *before);
    // a caption track is made first, then the caption: one step
    s.execute("captions.add", json!({"seconds": 1, "durationSeconds": 1, "text": "x"})).unwrap();
    assert_eq!(s.history.undo.len(), n + 1);
    s.execute("edit.undo", json!({})).unwrap();
    assert_eq!(*s.project, *before);
    // Clear In with no In set changes nothing: no step, and Redo still has the undone caption
    assert!(s.history.can_redo());
    s.execute("markers.clearIn", json!({})).unwrap();
    assert_eq!(s.history.undo.len(), n);
    assert!(s.history.can_redo(), "a no-op cleared Redo");
    s.execute("edit.redo", json!({})).unwrap();
    assert_ne!(*s.project, *before);
}

/// What the one-step check costs per edit on a big project (run by hand:
/// `UNDO_FUZZ_PROJECTS=<project> ... undo_check_cost -- --ignored --nocapture`): times each edit
/// and, separately, the "did anything change" comparison `Session::execute` makes after it.
#[test]
#[ignore]
fn undo_check_cost() {
    let Some(path) = std::env::var("UNDO_FUZZ_PROJECTS").ok().and_then(|v| v.split(':').next().map(str::to_string)) else { return };
    let scratch = std::env::temp_dir().join(format!("assembly-undo-cost-{}", std::process::id()));
    std::fs::create_dir_all(&scratch).unwrap();
    let mut s = open_sandboxed(&path, &scratch.to_string_lossy());
    // the sequence with the most clips
    let seq = s
        .project
        .sequences()
        .max_by_key(|i| i.as_sequence().map(|q| q.all_tracks().map(|t| t.items.len()).sum::<usize>()).unwrap_or(0))
        .map(|i| i.id.0)
        .unwrap();
    s.execute("sequence.open", json!({"item": seq})).unwrap();
    let dur = s.active_sequence().unwrap().duration().seconds();
    let mut rng = Rng(7);
    let mut times: BTreeMap<&str, (Vec<f64>, Vec<f64>)> = BTreeMap::new();
    for i in 0..150 {
        let t = (rng.unit() * dur * 100.0).round() / 100.0;
        let calls: [(&str, Value); 5] = [
            ("timeline.razor", json!({"time": t})),
            ("markers.add", json!({"name": format!("m{i}")})),
            ("markers.clearIn", json!({})),
            ("edit.undo", json!({})),
            ("edit.redo", json!({})),
        ];
        let _ = s.execute("playhead.set", json!({"seconds": t}));
        for (id, p) in calls {
            let before = s.project.clone();
            let t0 = Instant::now();
            let _ = s.execute(id, p);
            let exec = t0.elapsed().as_secs_f64() * 1000.0;
            let t1 = Instant::now();
            let same = *s.project == *before;
            let cmp = t1.elapsed().as_secs_f64() * 1000.0;
            std::hint::black_box(same);
            let e = times.entry(id).or_default();
            e.0.push(exec);
            e.1.push(cmp);
        }
    }
    let med = |v: &mut Vec<f64>| {
        v.sort_by(f64::total_cmp);
        v[v.len() / 2]
    };
    for (id, (mut exec, mut cmp)) in times {
        eprintln!(
            "COST {id}\texec p50 {:.3} ms\tcompare p50 {:.3} ms\tcompare max {:.3} ms",
            med(&mut exec),
            med(&mut cmp.clone()),
            cmp.iter().cloned().fold(0.0, f64::max)
        );
        let _ = &mut cmp;
    }
    let _ = std::fs::remove_dir_all(&scratch);
}

/// The fuzz never calls a command that deletes or moves files, never sends a param that names a
/// file, and a loaded project names no real path (2026-11-28 incident, see [`DISK`]).
#[test]
fn the_fuzz_cannot_touch_files() {
    assert!(skipped("media.makeOffline"));
    for c in commands::command_specs().iter().filter(|c| c.journal && !skipped(c.id)) {
        for (k, _) in doc_keys(c.params) {
            let k2 = k.to_ascii_lowercase();
            assert!(!(k2.contains("delete") || k2.contains("path")) || disk_param(&k), "{} sends `{k}`", c.id);
        }
    }
    let mut s = fixture();
    let item = s.execute("file.newColorMatte", json!({"color": "#000000", "seconds": 1})).unwrap()["item"].as_u64().unwrap();
    if let Some(m) = Arc::make_mut(&mut s.project).item_mut(assembly_project::ItemId(item)).and_then(|i| i.as_media_mut()) {
        m.media = assembly_project::MediaRef::File { path: "/Users/someone/footage/a.mov".into() };
    }
    let p = sandbox_paths(&s.project, "/tmp/sandbox-x");
    let t = serde_json::to_string(&p).unwrap();
    assert!(t.contains("/tmp/sandbox-x/sandboxed/Users/someone/footage/a.mov") && !t.contains("\"/Users/someone"));
}
