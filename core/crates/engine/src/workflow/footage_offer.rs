//! Drop footage, the assistant offers to analyze it (apps/editor/docs/footage-offer-spec-20261102.md).
//! Producer side only: writes `footage.analyze` / `footage.deep_analysis` offers into the project's offer store and
//! implements their two ops. All text is templated from real counts and durations; nothing here calls AI.
use super::footage_log::{self, Environment, Then};
use crate::{
    Result, Session,
    commands::{CommandSpec, always, bad},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// The ops an offer action may name. The panel runs an accepted action only when its `op` is listed here.
pub const ACTIONS: &[&str] = &["footage.quickPass", "footage.deepAnalysis"];

// ponytail: rates measured once on the Constructive ep1 shoot (93 min video, 526 min lav audio, Apple Silicon; helper
// README stage times). They are the calibration knob; refit them when other machines or shoots report real times.
/// Quick pass: transcribe (5 min) + sync (1.5 min) over 37,140 s of audio.
pub fn quick_seconds(audio: f64) -> f64 {
    audio * 390.0 / 37_140.0
}
/// Deep analysis: picture stages (describe, text, people, search: 497 s per 5,580 s of video), audio tag stages
/// (laughter, energy, pauses, fillers: 51 s per 37,140 s of audio) and the log (10 s).
pub fn deep_seconds(video: f64, audio: f64) -> f64 {
    video * 497.0 / 5_580.0 + audio * 51.0 / 37_140.0 + 10.0
}
fn minutes(seconds: f64) -> u64 {
    ((seconds / 60.0).ceil() as u64).max(1)
}

/// `<project.assembly>.appa/assistant/offers.json` for new intake projects. Existing projects without that
/// sidecar keep their parent-folder store; unsaved projects retain the per-user fallback.
pub fn store_path(project: Option<&str>) -> Option<PathBuf> {
    let dir = match project.map(Path::new).filter(|p| p.is_absolute()) {
        Some(file) => {
            let mut sidecar = file.as_os_str().to_os_string();
            sidecar.push(".appa");
            let sidecar = PathBuf::from(sidecar);
            if sidecar.is_dir() { sidecar } else { file.parent()?.to_path_buf() }
        }
        None => crate::autosave::default_data_dir()?,
    };
    Some(dir.join("assistant").join("offers.json"))
}

/// Append `offer` unless one with its id is already there (any status). Every other field is kept as found.
/// Returns whether it was added. An unreadable store is an error, never overwritten.
// ponytail: read, append, atomic rename; a write landing between another writer's read and rename is lost. Add a lock
// file if the panel and producer ever write from more than one thread each.
pub fn add(store: &Path, offer: Value) -> std::result::Result<bool, String> {
    let mut doc: Value = match fs::read(store) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", store.display()))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => json!({"version":1,"offers":[]}),
        Err(e) => return Err(format!("{}: {e}", store.display())),
    };
    if doc["version"] != 1 {
        return Err(format!("{}: not a version 1 offer store", store.display()));
    }
    let offers = doc["offers"].as_array_mut().ok_or_else(|| format!("{}: no offers list", store.display()))?;
    if offers.iter().any(|o| o["id"] == offer["id"]) {
        return Ok(false);
    }
    offers.push(offer);
    fs::create_dir_all(store.parent().ok_or("The offer store has no folder")?).map_err(|e| e.to_string())?;
    assembly_format::atomic_write(store, &serde_json::to_vec_pretty(&doc).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    Ok(true)
}

/// 16 hex of sha256(folder path, then each input's name and size): the same footage gives the same offer ids.
pub fn key(folder: &Path) -> std::result::Result<String, String> {
    let mut hasher = Sha256::new();
    hasher.update(folder.to_string_lossy().as_bytes());
    for name in footage_log::inputs(folder)? {
        let size = fs::metadata(folder.join(&name)).map_or(0, |m| m.len());
        hasher.update(format!("\n{name}\t{size}"));
    }
    Ok(format!("{:x}", hasher.finalize()).chars().take(16).collect())
}
fn count(n: usize, one: &str, many: &str) -> Option<String> {
    (n > 0).then(|| format!("{n} {}", if n == 1 { one } else { many }))
}
fn name(folder: &Path) -> String {
    folder.file_name().map_or_else(|| folder.display().to_string(), |n| n.to_string_lossy().into_owned())
}
fn now() -> i64 {
    crate::autosave::unix_now()
}
fn not_now() -> Value {
    json!({"label":"Not now","op":null,"args":{}})
}

pub fn analyze_offer(folder: &Path, key: &str, clips: usize, audio_files: usize, video: f64, audio: f64, created: i64) -> Value {
    let parts: Vec<String> = [count(clips, "clip", "clips"), count(audio_files, "audio file", "audio files")].into_iter().flatten().collect();
    json!({
        "id": format!("footage.analyze:{key}"),
        "kind": "footage.analyze",
        "title": format!("New footage: {}", parts.join(", ")),
        "detail": format!("Want me to analyze {}? A quick pass (transcripts and recording alignment) takes about {} min.", name(folder), minutes(quick_seconds(audio))),
        "actions": [{"label":"Analyze","op":"footage.quickPass","args":{"folder":folder,"videoSeconds":video,"audioSeconds":audio}}, not_now()],
        "createdAt": created,
        "status": "open"
    })
}
pub fn deep_offer(folder: &Path, key: &str, video: f64, audio: f64, created: i64) -> Value {
    json!({
        "id": format!("footage.deep_analysis:{key}"),
        "kind": "footage.deep_analysis",
        "title": format!("Quick pass done: {}", name(folder)),
        "detail": format!(
            "Deeper analysis (shot descriptions, laughs, energy, faces, on-screen text, picture search) would take about {} min on this Mac and costs nothing. Run it?",
            minutes(deep_seconds(video, audio))
        ),
        "actions": [{"label":"Run it","op":"footage.deepAnalysis","args":{"folder":folder}}, not_now()],
        "createdAt": created,
        "status": "open"
    })
}

/// Paths dropped on the Edit window: one `footage.analyze` offer per footage folder (a folder is itself, a media file
/// stands for its folder). Durations come from the app's media probe; an unreadable file counts 0 s. Returns how many
/// offers were added.
pub fn dropped(s: &mut Session, paths: &[String]) -> std::result::Result<usize, String> {
    let media = |p: &Path| p.extension().and_then(|e| e.to_str()).is_some_and(|e| ["mov", "mp4", "wav"].contains(&e.to_ascii_lowercase().as_str()));
    let mut folders: Vec<PathBuf> = paths
        .iter()
        .map(Path::new)
        .filter_map(|p| if p.is_dir() { Some(p.to_path_buf()) } else { p.parent().filter(|_| media(p)).map(Path::to_path_buf) })
        .collect();
    folders.sort();
    folders.dedup();
    let mut added = 0;
    for folder in folders {
        let names = footage_log::inputs(&folder)?;
        if names.is_empty() {
            continue;
        }
        let store = store_path(s.path.as_deref()).ok_or("No folder is available for assistant offers")?;
        let (mut clips, mut audio_files, mut video, mut audio) = (0, 0, 0.0, 0.0);
        for file in &names {
            let seconds = crate::media_browser::probe(s, &folder.join(file).to_string_lossy()).map_or(0.0, |i| i.duration.seconds());
            audio += seconds;
            if file.to_ascii_lowercase().ends_with(".wav") {
                audio_files += 1;
            } else {
                clips += 1;
                video += seconds;
            }
        }
        added += usize::from(add(&store, analyze_offer(&folder, &key(&folder)?, clips, audio_files, video, audio, now()))?);
    }
    Ok(added)
}

fn folder_arg(p: &Value) -> std::result::Result<PathBuf, String> {
    let folder = PathBuf::from(p["folder"].as_str().ok_or("Choose a footage folder")?);
    if !folder.is_absolute() || !folder.is_dir() {
        return Err(format!("Not a folder: {}", folder.display()));
    }
    Ok(folder)
}

/// `footage.quickPass`: transcribe + sync into the analysis folder the folder start would use, then (unless an
/// unchanged full analysis already exists) the `footage.deep_analysis` offer.
pub fn quick(env: &Environment, store: PathBuf, p: &Value) -> std::result::Result<Value, String> {
    let folder = folder_arg(p)?;
    let previous = footage_log::lookup(env, &folder)?;
    let dir = footage_log::analysis_dir(env, &folder, &previous)?;
    let unchanged = previous["diff"].as_object().is_some_and(|d| ["new", "renamed", "modified", "removed"].iter().all(|k| d[*k] == 0));
    let deep_done = unchanged && super::footage_analyze::coverage(&dir).is_ok_and(|c| c["full_analysis"] == true);
    let (key, video, audio) = (key(&folder)?, p["videoSeconds"].as_f64().unwrap_or(0.0), p["audioSeconds"].as_f64().unwrap_or(0.0));
    let offer_folder = folder.clone();
    let then: Then = Box::new(move || {
        if deep_done {
            return Ok(());
        }
        add(&store, deep_offer(&offer_folder, &key, video, audio, now()))
            .map(drop)
            .map_err(|e| format!("Quick pass done, but the follow-up offer could not be saved: {e}"))
    });
    footage_log::start_quick(env, folder, dir, then, p["project_path"].as_str())
}

pub fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: "footage.quickPass",
            label: "Quick footage pass",
            menu: &[],
            shortcut: None,
            params: r#"{"folder":str,"videoSeconds":f64?,"audioSeconds":f64?}"#,
            enabled: always,
            run: |s, p| {
                let env = Environment::configured().map_err(|e| bad("footage.quickPass", e))?;
                env.require_helper().map_err(|e| bad("footage.quickPass", e))?;
                let store = store_path(s.path.as_deref()).ok_or_else(|| bad("footage.quickPass", "No folder is available for assistant offers"))?;
                let mut args = p.clone();
                args["project_path"] = json!(s.path);
                quick(&env, store, &args).map_err(|e| bad("footage.quickPass", e))
            },
            journal: false,
        },
        CommandSpec {
            id: "footage.deepAnalysis",
            label: "Deep footage analysis",
            menu: &[],
            shortcut: None,
            params: r#"{"folder":str}"#,
            enabled: always,
            run: |s, p| -> Result<Value> {
                let env = Environment::configured().map_err(|e| bad("footage.deepAnalysis", e))?;
                env.require_helper().map_err(|e| bad("footage.deepAnalysis", e))?;
                footage_log::request(&env, &json!({"op":"footage_analyze","folder":p["folder"],"project_path":s.path}))
                    .map_err(|e| bad("footage.deepAnalysis", e))
            },
            journal: false,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("appa offer {name} {}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("Shoot 1")).unwrap();
        root
    }

    #[test]
    fn estimates_follow_the_measured_shoot() {
        let (video, audio) = (93.0 * 60.0, (93.0 + 526.0) * 60.0);
        assert_eq!(minutes(quick_seconds(audio)), 7, "6.5 min measured");
        assert_eq!(minutes(deep_seconds(video, audio)), 10, "9.3 min measured");
        assert_eq!(minutes(quick_seconds(0.0)), 1, "never about 0 min");
        let offer = analyze_offer(Path::new("/x/Shoot 1"), "k", 12, 47, video, audio, 5);
        assert_eq!(offer["title"], "New footage: 12 clips, 47 audio files");
        assert_eq!(offer["detail"], "Want me to analyze Shoot 1? A quick pass (transcripts and recording alignment) takes about 7 min.");
        assert_eq!(analyze_offer(Path::new("/x/a"), "k", 1, 0, 0.0, 0.0, 5)["title"], "New footage: 1 clip");
        assert_eq!(analyze_offer(Path::new("/x/a"), "k", 0, 1, 0.0, 0.0, 5)["title"], "New footage: 1 audio file");
        assert!(deep_offer(Path::new("/x/a"), "k", video, audio, 5)["detail"].as_str().unwrap().contains("about 10 min on this Mac and costs nothing"));
        assert!(ACTIONS.iter().all(|op| crate::commands::find(op).is_some_and(|c| !c.journal)));
    }

    #[test]
    fn fresh_project_sidecars_isolate_offers_and_legacy_location_stays_readable() {
        let root = temp("project identity");
        let first = root.join("Episode one.assembly");
        let second = root.join("Episode two.assembly");
        let legacy = root.join("Older episode.assembly");
        fs::create_dir(root.join("Episode one.assembly.appa")).unwrap();
        fs::create_dir(root.join("Episode two.assembly.appa")).unwrap();
        let one = store_path(first.to_str()).unwrap();
        let two = store_path(second.to_str()).unwrap();
        assert_eq!(one, root.join("Episode one.assembly.appa/assistant/offers.json"));
        assert_eq!(two, root.join("Episode two.assembly.appa/assistant/offers.json"));
        add(&one, json!({"id":"one"})).unwrap();
        assert!(!two.exists(), "new episode does not inherit another project's offers");
        assert_eq!(store_path(legacy.to_str()).unwrap(), root.join("assistant/offers.json"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_same_drop_never_duplicates_and_other_fields_survive() {
        let root = temp("drop");
        let folder = root.join("Shoot 1");
        fs::write(folder.join("A.MOV"), "not really video").unwrap();
        fs::write(folder.join("M1.wav"), "not really audio").unwrap();
        fs::write(folder.join("notes.txt"), "x").unwrap();
        let mut s = Session { path: Some(root.join("Show.assembly").to_string_lossy().into_owned()), ..Session::default() };
        let store = root.join("assistant/offers.json");
        assert_eq!(store_path(s.path.as_deref()), Some(store.clone()));
        let paths = |p: &[&str]| p.iter().map(|n| folder.join(n).to_string_lossy().into_owned()).collect::<Vec<_>>();
        assert_eq!(dropped(&mut s, &paths(&["A.MOV", "M1.wav"])).unwrap(), 1, "two files of one folder: one offer");
        assert_eq!(dropped(&mut s, &[folder.to_string_lossy().into_owned()]).unwrap(), 0, "the folder itself is the same footage");
        assert_eq!(dropped(&mut s, &paths(&["notes.txt"])).unwrap(), 0, "a non-media file offers nothing");
        let mut doc: Value = serde_json::from_slice(&fs::read(&store).unwrap()).unwrap();
        let offer = &doc["offers"][0];
        assert_eq!(offer["kind"], "footage.analyze");
        assert_eq!(offer["title"], "New footage: 1 clip, 1 audio file");
        assert_eq!(offer["actions"][0], json!({"label":"Analyze","op":"footage.quickPass","args":{"folder":folder,"videoSeconds":0.0,"audioSeconds":0.0}}));
        assert_eq!(offer["actions"][1]["op"], Value::Null);
        // The panel dismisses it and adds its own field; the next identical drop leaves both alone.
        doc["offers"][0]["status"] = json!("dismissed");
        doc["panel"] = json!({"seen":true});
        fs::write(&store, serde_json::to_vec(&doc).unwrap()).unwrap();
        assert_eq!(dropped(&mut s, &paths(&["A.MOV"])).unwrap(), 0);
        fs::write(folder.join("B.mp4"), "new").unwrap();
        assert_eq!(dropped(&mut s, &paths(&["B.mp4"])).unwrap(), 1, "new footage is offered again");
        let doc: Value = serde_json::from_slice(&fs::read(&store).unwrap()).unwrap();
        assert_eq!(
            (doc["offers"][0]["status"].clone(), doc["panel"].clone(), doc["offers"].as_array().unwrap().len()),
            (json!("dismissed"), json!({"seen":true}), 2)
        );
        fs::write(&store, "{broken").unwrap();
        assert!(dropped(&mut s, &paths(&["A.MOV"])).is_err(), "a broken store is reported, not overwritten");
        assert_eq!(fs::read_to_string(&store).unwrap(), "{broken");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn durations_come_from_the_media_probe() {
        let root = temp("probe");
        let folder = root.join("Shoot 1");
        // Two seconds of 16 kHz mono 16-bit silence.
        let data = 2 * 16_000 * 2u32;
        let mut wav = b"RIFF".to_vec();
        wav.extend((36 + data).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend([1u16, 1].iter().flat_map(|v| v.to_le_bytes()));
        wav.extend([16_000u32, 32_000].iter().flat_map(|v| v.to_le_bytes()));
        wav.extend([2u16, 16].iter().flat_map(|v| v.to_le_bytes()));
        wav.extend(b"data");
        wav.extend(data.to_le_bytes());
        wav.resize(wav.len() + data as usize, 0);
        fs::write(folder.join("M1.wav"), wav).unwrap();
        let mut s = Session { path: Some(root.join("Show.assembly").to_string_lossy().into_owned()), ..Session::default() };
        assert_eq!(dropped(&mut s, &[folder.join("M1.wav").to_string_lossy().into_owned()]).unwrap(), 1);
        let doc: Value = serde_json::from_slice(&fs::read(root.join("assistant/offers.json")).unwrap()).unwrap();
        let args = &doc["offers"][0]["actions"][0]["args"];
        assert!((args["audioSeconds"].as_f64().unwrap() - 2.0).abs() < 0.01, "{args}");
        assert_eq!(args["videoSeconds"], 0.0);
        fs::remove_dir_all(root).unwrap();
    }
}
