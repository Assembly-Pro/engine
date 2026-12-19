//! Analysis on demand (docs/framework-and-design-space.md, "Analysis on demand"). `footage.analyze` runs chosen
//! analysis plug-ins on chosen files or ranges through the footage-log helper (`analyze.py --scoped`), which writes
//! tags into the analysis folder, reuses results made from the same file bytes by the same plug-in version, records
//! the provider of each result and rebuilds the footage log. `coverage`/`covered` answer which kinds and ranges an
//! analysis folder already holds; the direct-run planner uses `covered` to insert a scoped Analyze step only when a
//! step's `needs` are missing (`graph_direct::insert_analysis`).
use super::footage_log::{self, Environment};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Stdio,
    sync::atomic::AtomicBool,
    time::Duration,
};

pub type Result<T> = std::result::Result<T, String>;
/// The plug-ins `footage.analyze` may run (analyze.py PLUGINS + ON_DEMAND, minus `log`, which always runs).
pub const PLUGINS: [&str; 12] = ["transcribe", "sync", "describe", "pauses", "fillers", "laughter", "energy", "text", "people", "search", "faces", "beats"];
/// Required stages for a complete folder analysis; manifest presence alone proves none of them.
const FULL_RUN: [&str; 10] = ["transcribe", "sync", "describe", "pauses", "fillers", "laughter", "energy", "text", "people", "search"];
/// Kinds read from camera picture; the rest apply to every input (lav files and camera audio).
const PICTURE: [&str; 5] = ["faces", "describe", "text", "people", "search"];
/// Scoped runs are short (faces: about 1 s per 10 s of picture); a whole-folder stage can take the full analysis time.
const TIMEOUT: Duration = footage_log::ANALYSIS_TIMEOUT;

fn stem(name: &str) -> &str {
    Path::new(name).file_stem().and_then(|s| s.to_str()).unwrap_or(name)
}
fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

/// `footage.analyze` prepare job: write the request, run the helper, then return the connected footage log rehashed
/// (the log was rebuilt) plus `analyzed`: one row per plug-in, file and range with its status (`analyzed`/`cached`)
/// and `provider` (where, model, source, version).
pub fn run(env: &Environment, footage_log: &Value, settings: &Value, output_dir: &Path, cancel: &AtomicBool) -> Result<Value> {
    let (folder, dir) = (footage_log["folder"].as_str().unwrap_or(""), footage_log["analysis_dir"].as_str().unwrap_or(""));
    if !Path::new(folder).is_absolute() || !Path::new(dir).is_absolute() {
        return Err("Connect a footage log; Analyze footage adds to its analysis".into());
    }
    let results = run_scoped(env, Path::new(folder), Path::new(dir), settings, output_dir, cancel)?;
    let mut out = footage_log::node_outputs(&json!({"folder":folder,"analysis_dir":dir}))?["footage_log"].take();
    out["analyzed"] = results;
    Ok(out)
}

/// The helper half of [`run`]: `analyze.py --scoped` on `folder` into `dir`, answering the helper's per-plug-in
/// results. Needs no earlier full analysis of the folder (the Analysis panel's Run uses it on any clip's folder).
pub fn run_scoped(env: &Environment, folder: &Path, dir: &Path, settings: &Value, output_dir: &Path, cancel: &AtomicBool) -> Result<Value> {
    let (folder, dir) = (folder.to_string_lossy().into_owned(), dir.to_string_lossy().into_owned());
    let (folder, dir) = (folder.as_str(), dir.as_str());
    footage_log::validate_work_dir(Path::new(folder), Path::new(dir))?;
    footage_log::validate_work_dir(Path::new(folder), output_dir)?;
    let python = env.venv_python();
    if !python.is_file() {
        return Err("Analysis tools are not installed. Install them first; nothing was downloaded.".into());
    }
    fs::create_dir_all(output_dir).map_err(|e| e.to_string())?;
    let request = output_dir.join("request.json");
    let req =
        json!({"footage":folder,"work":dir,"plugins":settings["plugins"],"clips":settings["clips"],"ranges":settings["ranges"],"force":settings["force"]});
    fs::write(&request, serde_json::to_vec_pretty(&req).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let (progress, log) = (output_dir.join("progress.jsonl"), output_dir.join("analysis.log"));
    let mut command = env.command(&python);
    command
        .arg(env.helper_dir.join("analyze.py"))
        .arg("--scoped")
        .arg(&request)
        .env("HF_HUB_OFFLINE", "1")
        .stdout(fs::File::create(&progress).map_err(|e| e.to_string())?)
        .stderr(fs::File::create(&log).map_err(|e| e.to_string())?)
        .stdin(Stdio::null());
    let code = footage_log::supervise(command, &[&progress, &log], TIMEOUT, cancel, "Analysis")?;
    let text = fs::read_to_string(&progress).map_err(|e| e.to_string())?;
    let last = text.lines().rev().find_map(|l| serde_json::from_str::<Value>(l).ok()).unwrap_or(Value::Null);
    if code != 0 || last["stage"] != "complete" {
        return Err(last["message"]
            .as_str()
            .filter(|_| last["stage"] == "error")
            .map(str::to_owned)
            .unwrap_or_else(|| format!("Analysis failed (exit {code}); see {}", log.display())));
    }
    Ok(last["outputs"]["results"].clone())
}

/// The coverage query: which kinds and ranges this analysis folder holds. `{full_analysis, kinds: {kind: {stem:
/// [{start, end, version, provider}]}}}`; a finished full analysis adds its stages for every file as `end: null`.
pub fn coverage(dir: &Path) -> Result<Value> {
    let mut kinds = serde_json::Map::new();
    let manifest = read_json(&dir.join("manifest.json"));
    if let Some(plugins) = manifest.as_ref().and_then(|m| m["plugins"].as_object()) {
        for (kind, saved) in plugins {
            let Some(files) = saved["files"].as_object() else { continue };
            let per: serde_json::Map<_, _> = files
                .iter()
                .map(|(name, fingerprint)| {
                    (name.clone(), json!([{"start":0.0,"end":null,"full_run":true,"fingerprint":fingerprint,"version":saved["version"]}]))
                })
                .collect();
            kinds.insert(kind.clone(), Value::Object(per));
        }
    }
    for kind_dir in fs::read_dir(dir.join("coverage")).into_iter().flatten().flatten() {
        let kind = kind_dir.file_name().to_string_lossy().into_owned();
        let entry = kinds.entry(kind).or_insert_with(|| json!({}));
        for file in fs::read_dir(kind_dir.path()).into_iter().flatten().flatten() {
            let name = file.file_name().to_string_lossy().into_owned();
            let (Some(clip), Some(Value::Array(runs))) = (name.strip_suffix(".json"), read_json(&file.path())) else { continue };
            let runs: Vec<_> = runs.iter().map(|r| json!({"start":r["start"],"end":r["end"],"version":r["version"],"provider":r["provider"]})).collect();
            entry[clip] = json!(runs);
        }
    }
    let full = FULL_RUN.iter().all(|kind| {
        manifest
            .as_ref()
            .and_then(|m| m["plugins"][*kind]["files"].as_object())
            .is_some_and(|files| !files.is_empty() && files.keys().all(|name| artifact_exists(dir, kind, name)))
    });
    Ok(json!({"analysis_dir":dir,"full_analysis":full,"kinds":kinds}))
}

/// True when `dir` holds `kind` for `scope` (`{clips?: [file or stem], ranges?: [{clip, start, end}]}`; empty = every
/// input the kind reads in `folder`): a finished full analysis for its stages, else coverage runs made from the
/// file's current bytes that span each range. ponytail: the plug-in version is not checked here (only the helper
/// knows it), so a plug-in upgrade does not trigger insertion; the Analyze step itself redoes a stale version.
pub fn covered(dir: &Path, folder: &Path, kind: &str, scope: &Value) -> bool {
    let manifest = read_json(&dir.join("manifest.json"));
    let ranges = scope["ranges"].as_array().cloned().unwrap_or_default();
    let mut clips: Vec<String> = scope["clips"].as_array().into_iter().flatten().filter_map(Value::as_str).map(|c| stem(c).to_owned()).collect();
    clips.extend(ranges.iter().filter_map(|r| r["clip"].as_str()).map(|c| stem(c).to_owned()));
    clips.sort();
    clips.dedup();
    let Ok(names) = footage_log::inputs(folder) else { return false };
    let picture = PICTURE.contains(&kind);
    let applicable = |name: &str| {
        let lower = name.to_ascii_lowercase();
        if kind == "beats" {
            ![".mov", ".mp4", ".wav"].iter().any(|e| lower.ends_with(e))
        } else if picture {
            [".mov", ".mp4"].iter().any(|e| lower.ends_with(e))
        } else {
            [".mov", ".mp4", ".wav"].iter().any(|e| lower.ends_with(e))
        }
    };
    let files: Vec<&String> = names.iter().filter(|n| applicable(n) && (clips.is_empty() || clips.iter().any(|c| c == stem(n)))).collect();
    if files.is_empty() || files.len() < clips.len() {
        return false;
    }
    files.iter().all(|name| {
        let path: PathBuf = folder.join(name);
        let Ok(size) = fs::metadata(&path).map(|m| m.len()) else { return false };
        let Ok(fp) = footage_log::fingerprint(&path, size) else { return false };
        if manifest.as_ref().is_some_and(|m| m["plugins"][kind]["files"][name.as_str()] == fp.as_str()) {
            return artifact_exists(dir, kind, name);
        }
        let Some(Value::Array(runs)) = read_json(&dir.join("coverage").join(kind).join(format!("{}.json", stem(name)))) else { return false };
        // Stem-keyed tags cannot establish which audio stream they describe when names collide.
        if !picture && names.iter().filter(|n| stem(n) == stem(name) && applicable(n)).count() > 1 {
            return false;
        }
        if !artifact_exists(dir, kind, name) {
            return false;
        }
        let mut spans: Vec<(f64, Option<f64>)> =
            runs.iter().filter(|r| r["fingerprint"] == fp.as_str()).map(|r| (r["start"].as_f64().unwrap_or(0.0), r["end"].as_f64())).collect();
        spans.sort_by(|a, b| a.0.total_cmp(&b.0));
        let want: Vec<(f64, Option<f64>)> = ranges
            .iter()
            .filter(|r| r["clip"].as_str().map(stem) == Some(stem(name)))
            .map(|r| (r["start"].as_f64().unwrap_or(0.0), r["end"].as_f64()))
            .collect();
        let want = if want.is_empty() { vec![(0.0, None)] } else { want };
        want.iter().all(|&(start, end)| spans_cover(&spans, start, end))
    })
}
fn artifact_exists(dir: &Path, kind: &str, name: &str) -> bool {
    let clip = stem(name);
    match kind {
        "transcribe" => {
            dir.join(if name.to_ascii_lowercase().ends_with(".wav") { "transcripts" } else { "cam-transcripts" }).join(format!("{clip}.json")).is_file()
        }
        "sync" => dir.join("sync-map.csv").is_file(),
        "describe" => dir.join("visual").join(format!("{clip}.json")).is_file(),
        "people" => dir.join("people.json").is_file() && dir.join("tags/people").join(format!("{clip}.jsonl")).is_file(),
        "search" => dir.join("search").join(format!("{clip}.npz")).is_file(),
        _ => dir.join("tags").join(kind).join(format!("{clip}.jsonl")).is_file(),
    }
}

/// Same rule as analyze.py `covered`: a whole-file run covers anything; else the runs must span [start, end) end to end.
fn spans_cover(spans: &[(f64, Option<f64>)], start: f64, end: Option<f64>) -> bool {
    if spans.iter().any(|&(a, b)| b.is_none() && a <= start) {
        return true;
    }
    let Some(end) = end else { return false };
    let mut t = start;
    for &(a, b) in spans {
        if let Some(b) = b
            && a <= t + 1e-6
            && b > t
        {
            t = b;
        }
    }
    t >= end - 1e-6
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    /// Stand-in for `analyze.py --scoped`: records its request, writes one face tag + coverage per range like the real
    /// helper, and answers cached for a range it already covered.
    const FAKE: &str = r#"import hashlib, json, os, sys
req = json.load(open(sys.argv[2]))
work = req["work"]
calls = os.path.join(work, "calls.jsonl")
open(calls, "a").write(json.dumps(req) + "\n")
res = []
for r in req["ranges"]:
    cov = os.path.join(work, "coverage", "faces", r["clip"] + ".json")
    tag = os.path.join(work, "tags", "faces", r["clip"] + ".jsonl")
    old = json.load(open(cov)) if os.path.exists(cov) else []
    prov = {"where": "local", "model": "apple-vision-face-rectangles", "source": "faces/local-vision", "version": "1"}
    hit = os.path.isfile(tag) and any(o["start"] <= r["start"] and o["end"] >= r["end"] for o in old) and not req["force"]
    if not hit:
        os.makedirs(os.path.dirname(cov), exist_ok=True)
        os.makedirs(os.path.dirname(tag), exist_ok=True)
        open(tag, "w").write("")
        data = open(os.path.join(req["footage"], r["clip"] + ".mov"), "rb").read()   # small file: head = tail = all
        fp = hashlib.sha256(f"{len(data)}\n".encode() + data + data).hexdigest()
        json.dump(old + [dict(start=r["start"], end=r["end"], fingerprint=fp, version="1", provider=prov)], open(cov, "w"))
    res.append(dict(plugin="faces", clip=r["clip"], start=r["start"], end=r["end"], status="cached" if hit else "analyzed", provider=prov))
print(json.dumps({"stage": "complete", "status": "complete", "outputs": {"work_dir": work, "results": res}}))
"#;

    fn fixture(name: &str) -> (PathBuf, Environment, PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!("appa analyze {name} {}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let (footage, analysis, helper, venv) = (root.join("Footage folder"), root.join("analysis"), root.join("helper"), root.join("venv"));
        for d in [&footage, &analysis, &helper, &venv.join("bin")] {
            fs::create_dir_all(d).unwrap();
        }
        fs::write(helper.join("analyze.py"), FAKE).unwrap();
        let python = venv.join("bin/python");
        fs::write(&python, "#!/bin/sh\nexec python3 \"$@\"\n").unwrap();
        #[cfg(unix)]
        fs::set_permissions(&python, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(footage.join("Cam A.mov"), "camera a").unwrap();
        fs::write(footage.join("TX01.wav"), "lav").unwrap();
        for f in ["footage-log.md", "footage-log-full.md", "sync-map.csv"] {
            fs::write(analysis.join(f), "log").unwrap();
        }
        let env = Environment { helper_dir: helper, venv, system_python: python, data_root: root.join("data") };
        (root, env, footage, analysis)
    }

    #[cfg(unix)] // the stand-in venv python is a shell script
    #[test]
    fn analyze_runs_scoped_caches_and_records_the_provider() {
        let (root, env, footage, analysis) = fixture("run");
        let log = json!({"folder":footage,"analysis_dir":analysis});
        let settings = json!({"plugins":["faces"],"ranges":[{"clip":"Cam A","start":10.0,"end":20.0}],"force":false});
        let scope = json!({"ranges":[{"clip":"Cam A.mov","start":10.0,"end":20.0}]});
        assert!(!covered(&analysis, &footage, "faces", &scope));
        let cancel = AtomicBool::new(false);
        let run_once = |force: bool| {
            let mut s = settings.clone();
            s["force"] = json!(force);
            let mut out = run(&env, &log, &s, &root.join(format!("job {force}")), &cancel).unwrap();
            let req: Value = serde_json::from_str(fs::read_to_string(root.join(format!("job {force}/request.json"))).unwrap().as_str()).unwrap();
            assert_eq!(req["ranges"], settings["ranges"], "only the asked range is sent");
            assert_eq!(out["full"]["bytes"], 3, "the footage log artifact comes back rehashed");
            out["analyzed"].take()
        };
        let first = run_once(false);
        assert_eq!(first[0]["status"], "analyzed");
        assert_eq!(first[0]["provider"]["source"], "faces/local-vision");
        assert_eq!(first[0]["provider"]["where"], "local");
        assert!(covered(&analysis, &footage, "faces", &scope), "the run is recorded as coverage");
        assert!(!covered(&analysis, &footage, "faces", &json!({"ranges":[{"clip":"Cam A","start":5.0,"end":20.0}]})));
        assert!(!covered(&analysis, &footage, "faces", &json!({})), "the whole file is not covered by one range");
        let again = std::fs::remove_dir_all(root.join("job false")).map(|_| run_once(false)).unwrap();
        assert_eq!(again[0]["status"], "cached");
        assert_eq!(run_once(true)[0]["status"], "analyzed", "force reruns");
        fs::remove_file(analysis.join("tags/faces/Cam A.jsonl")).unwrap();
        assert!(!covered(&analysis, &footage, "faces", &scope), "coverage requires the actual tag artifact too");
        fs::write(analysis.join("tags/faces/Cam A.jsonl"), "").unwrap();
        fs::write(footage.join("Cam A.mov"), "camera a, new take").unwrap();
        assert!(!covered(&analysis, &footage, "faces", &scope), "changed bytes are not covered");
        let view = coverage(&analysis).unwrap();
        assert_eq!(view["full_analysis"], false);
        assert_eq!(view["kinds"]["faces"]["Cam A"][0]["end"], 20.0);
        fs::write(analysis.join("manifest.json"), json!({"files":[{"path":"Cam A.mov"},{"path":"TX01.wav"}]}).to_string()).unwrap();
        assert!(!covered(&analysis, &footage, "pauses", &json!({})), "a legacy/imported manifest is not proof of any stage");
        assert!(!covered(&analysis, &footage, "beats", &json!({})));
        assert!(coverage(&analysis).unwrap()["kinds"].get("pauses").is_none());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn analyze_fails_cleanly_without_tools_or_a_log() {
        let (root, mut env, footage, analysis) = fixture("fail");
        let cancel = AtomicBool::new(false);
        assert!(run(&env, &json!({}), &json!({}), &root.join("j"), &cancel).unwrap_err().contains("Connect a footage log"));
        env.venv = root.join("missing");
        let log = json!({"folder":footage,"analysis_dir":analysis});
        assert!(run(&env, &log, &json!({"plugins":["faces"]}), &root.join("j"), &cancel).unwrap_err().contains("not installed"));
        let _ = fs::remove_dir_all(root);
    }
}
