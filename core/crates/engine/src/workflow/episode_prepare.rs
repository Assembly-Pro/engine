//! Convert analyzed originals into the existing episode package without importing or editing.
//! The selected recording is the clock; only fingerprint-backed transcript/sync evidence is used.
use super::footage_log;
use crate::commands::{CommandSpec, always, bad};
use crate::{Result, Session};
use assembly_time::{FrameRate, Tick};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, VecDeque},
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

const COMMAND: &str = "podcast.episode.prepare";
const ACTIVATE: &str = "podcast.episode.activate";
const MAX_BYTES: u64 = 16 * 1024 * 1024;

fn text<'a>(p: &'a Value, key: &str) -> std::result::Result<&'a str, String> {
    p.get(key).and_then(Value::as_str).filter(|s| !s.trim().is_empty() && s.len() <= 4096).ok_or_else(|| format!("{key} must be nonempty text"))
}
fn read(path: &Path) -> std::result::Result<String, String> {
    let mut bytes = Vec::new();
    fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?.take(MAX_BYTES + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(format!("{} exceeds 16 MiB", path.display()));
    }
    String::from_utf8(bytes).map_err(|e| e.to_string())
}
fn document(path: &Path) -> std::result::Result<Value, String> {
    serde_json::from_str(&read(path)?).map_err(|e| format!("{}: {e}", path.display()))
}
fn finding(code: &str, message: impl Into<String>) -> Value {
    json!({"code":code,"message":message.into(),"severity":"error"})
}
fn blocked(findings: Vec<Value>, sources: &[Value]) -> Value {
    json!({"ready":false,"findings":findings,"sources":sources,"import":null,"addSources":[]})
}
fn stem(file: &str) -> &str {
    Path::new(file).file_stem().and_then(|s| s.to_str()).unwrap_or(file)
}
fn role(file: &str) -> &str {
    if file.to_ascii_lowercase().ends_with(".wav") { "audio" } else { "video" }
}

struct Inputs {
    folder: PathBuf,
    analysis: PathBuf,
    primary: String,
    files: Vec<Value>,
    manifest: Value,
}
impl Inputs {
    fn load(p: &Value) -> std::result::Result<Self, String> {
        if !Path::new(text(p, "folder")?).is_absolute() || !Path::new(text(p, "analysis_dir")?).is_absolute() {
            return Err("folder and analysis_dir must be absolute directories".into());
        }
        let folder = Path::new(text(p, "folder")?).canonicalize().map_err(|e| format!("Choose an existing footage folder: {e}"))?;
        let analysis = Path::new(text(p, "analysis_dir")?).canonicalize().map_err(|e| format!("Choose a completed analysis folder: {e}"))?;
        if !folder.is_dir() || !analysis.is_dir() || analysis.starts_with(&folder) {
            return Err("Keep analysis outputs outside the original footage folder".into());
        }
        let requested = Path::new(text(p, "primary")?);
        let selected = if requested.is_absolute() { requested.to_path_buf() } else { folder.join(requested) };
        let selected = selected.canonicalize().map_err(|e| format!("Choose an existing primary recording: {e}"))?;
        if selected.parent() != Some(folder.as_path()) {
            return Err("primary must be a recording directly inside folder".into());
        }
        let primary = selected.file_name().and_then(|s| s.to_str()).ok_or("primary filename must be UTF-8")?.to_string();
        let names = footage_log::inputs(&folder)?;
        if names.is_empty() || names.len() > 12 {
            return Err("Choose a folder containing 1–12 MOV, MP4 or WAV recordings".into());
        }
        let mut files = Vec::new();
        for name in names {
            let path = folder.join(&name);
            let meta = fs::metadata(&path).map_err(|e| e.to_string())?;
            if !meta.is_file() {
                return Err(format!("{name} is not a regular recording"));
            }
            files.push(json!({"file":name,"path":path,"role":role(&name),"fingerprint":footage_log::fingerprint(&path,meta.len())?,"size":meta.len()}));
        }
        if !files.iter().any(|f| f["file"] == primary) {
            return Err("primary must be a MOV, MP4 or WAV recording from folder".into());
        }
        let manifest = document(&analysis.join("manifest.json"))?;
        Ok(Self { folder, analysis, primary, files, manifest })
    }
    fn validate(&self) -> Vec<Value> {
        let mut findings = Vec::new();
        if self.manifest["version"] != 1 || self.manifest["folder"].as_str().and_then(|s| Path::new(s).canonicalize().ok()).as_ref() != Some(&self.folder) {
            findings
                .push(finding("analysis_identity", "Run analysis for this footage folder; these outputs belong to another folder or an unsupported manifest."));
            return findings;
        }
        let old = self.manifest["files"].as_array();
        if old.is_none_or(|a| a.len() != self.files.len()) {
            findings.push(finding("analysis_changed", "The footage file list changed. Analyze this folder again before preparing an episode."));
        }
        for file in &self.files {
            if old.is_none_or(|a| !a.iter().any(|f| f["path"] == file["file"] && f["size"] == file["size"] && f["fingerprint"] == file["fingerprint"])) {
                findings.push(finding(
                    "analysis_changed",
                    format!("Analyze {} again; its current bytes do not match the analysis.", file["file"].as_str().unwrap_or("recording")),
                ));
            }
        }
        findings
    }
    fn covered(&self, plugin: &str, file: &Value) -> bool {
        file["file"].as_str().is_some_and(|name| self.manifest["plugins"][plugin]["files"].get(name) == Some(&file["fingerprint"]))
    }
}

/// Small bounded RFC-4180 reader for the existing helper's sync-map.csv (including quoted filenames).
fn csv(source: &str) -> std::result::Result<Vec<Vec<String>>, String> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut after_quote = false;
    let mut chars = source.chars().peekable();
    while let Some(c) = chars.next() {
        if quoted {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    quoted = false;
                    after_quote = true;
                }
            } else {
                field.push(c);
            }
        } else {
            match c {
                '"' if field.is_empty() && !after_quote => quoted = true,
                ',' => {
                    row.push(std::mem::take(&mut field));
                    after_quote = false;
                }
                '\n' => {
                    row.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut row));
                    after_quote = false;
                }
                '\r' if chars.peek() == Some(&'\n') => {}
                _ if after_quote || c == '"' => return Err("Malformed quoted sync-map.csv field".into()),
                _ => field.push(c),
            }
        }
        if row.len() > 32 || rows.len() > 20_000 {
            return Err("sync-map.csv has too many fields or rows".into());
        }
    }
    if quoted {
        return Err("Unclosed quoted sync-map.csv field".into());
    }
    if !field.is_empty() || !row.is_empty() || after_quote {
        row.push(field);
        rows.push(row);
    }
    Ok(rows)
}

fn offsets(input: &Inputs) -> std::result::Result<(BTreeMap<String, Tick>, Vec<Value>), String> {
    let mut graph: BTreeMap<String, Vec<(String, Tick)>> = BTreeMap::new();
    let mut evidence = Vec::new();
    if input.files.len() > 1 {
        if input.files.iter().any(|f| !input.covered("sync", f)) {
            return Err("Analyze synchronization for every selected recording before preparing this multi-source episode.".into());
        }
        let rows = csv(&read(&input.analysis.join("sync-map.csv"))?)?;
        let header = rows.first().ok_or("sync-map.csv has no header")?;
        let column = |key: &str| header.iter().position(|s| s == key).ok_or_else(|| format!("sync-map.csv is missing {key}"));
        let (mic, cam, off, status, score, overlap) =
            (column("mic")?, column("cam")?, column("mic_starts_at_cam_s")?, column("status")?, column("score")?, column("overlap_s")?);
        for row in rows.iter().skip(1) {
            if row.len() != header.len() {
                return Err("sync-map.csv has an incomplete row".into());
            }
            let cell = |col| row.get(col).map(String::as_str).unwrap_or("");
            if !matches!(cell(status), "confirmed" | "waveform") {
                continue;
            }
            let number = |col: usize| cell(col).parse::<f64>().ok().filter(|v| v.is_finite());
            let Some(seconds) = number(off).filter(|v| v.abs() <= 43_200.0) else {
                return Err("Invalid synchronization offset".into());
            };
            if number(score).is_none_or(|v| v < 10.0) || number(overlap).is_none_or(|v| v <= 0.0) {
                continue;
            }
            let find = |name: &str, kind: &str| -> std::result::Result<String, String> {
                let matches: Vec<_> = input.files.iter().filter_map(|f| f["file"].as_str()).filter(|f| role(f) == kind && stem(f) == name).collect();
                if matches.len() != 1 {
                    return Err(format!("Synchronization name {name} is missing or ambiguous; analyze distinctly named recordings."));
                }
                matches.first().map(|s| (*s).to_string()).ok_or_else(|| "Missing synchronization source".into())
            };
            let (mic, cam) = (find(cell(mic), "audio")?, find(cell(cam), "video")?);
            let offset = Tick::from_seconds_f64(seconds);
            // primary time = local time + offset. A mic starts +off into its camera.
            graph.entry(cam.clone()).or_default().push((mic.clone(), offset));
            graph.entry(mic.clone()).or_default().push((cam.clone(), Tick(-offset.0)));
            evidence.push(json!({"mic":mic,"camera":cam,"offsetSeconds":seconds,"status":cell(status),"score":number(score),"overlapSeconds":number(overlap)}));
        }
    }
    let mut offsets = BTreeMap::from([(input.primary.clone(), Tick::ZERO)]);
    let mut queue = VecDeque::from([input.primary.clone()]);
    while let Some(from) = queue.pop_front() {
        let origin = offsets.get(&from).copied().ok_or("Missing synchronization origin")?;
        for (to, delta) in graph.get(&from).into_iter().flatten() {
            let at = Tick(origin.0.checked_add(delta.0).ok_or("Synchronization offset overflow")?);
            if at.abs() > Tick::from_seconds_f64(43_200.0) {
                return Err("Synchronization exceeds 12 hours".into());
            }
            if let Some(existing) = offsets.get(to) {
                if (*existing - at).abs() > Tick::from_seconds_f64(0.05) {
                    return Err(format!("Conflicting synchronization paths for {to}; verify alignment before proceeding."));
                }
            } else {
                offsets.insert(to.clone(), at);
                queue.push_back(to.clone());
            }
        }
    }
    Ok((offsets, evidence))
}

fn seconds(v: &Value, key: &str) -> std::result::Result<Tick, String> {
    v.get(key)
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v >= 0.0 && *v <= 43_200.0)
        .map(Tick::from_seconds_f64)
        .ok_or_else(|| format!("Transcript {key} must be valid seconds"))
}
fn transcript(input: &Inputs, duration: Tick) -> std::result::Result<(Value, Vec<Value>), String> {
    let primary = input.files.iter().find(|f| f["file"] == input.primary).ok_or("Missing primary")?;
    if !input.covered("transcribe", primary) {
        return Err("Analyze the primary recording's transcript before preparing an episode.".into());
    }
    let dir = if role(&input.primary) == "audio" { "transcripts" } else { "cam-transcripts" };
    let doc = document(&input.analysis.join(dir).join(format!("{}.json", stem(&input.primary))))?;
    let sentences = doc["sentences"].as_array().filter(|a| a.len() <= 200_000).ok_or("Primary transcript has no valid sentences array")?;
    let mut words = Vec::new();
    let mut speakers = BTreeMap::new();
    for sentence in sentences {
        let speaker = match sentence.get("speaker").filter(|v| !v.is_null()) {
            Some(v) => {
                let label = if let Some(name) = v.as_str().filter(|s| !s.trim().is_empty() && s.len() <= 4096) {
                    name.to_string()
                } else if let Some(id) = v.as_u64().filter(|n| *n < 128) {
                    format!("Speaker {id}")
                } else {
                    return Err("Transcript contains an invalid speaker".into());
                };
                let next = speakers.len();
                if next >= 128 && !speakers.contains_key(&label) {
                    return Err("Transcript has more than 128 speakers".into());
                }
                Some(*speakers.entry(label).or_insert(next))
            }
            None => None,
        };
        let tokens = sentence["tokens"].as_array().ok_or("Transcript requires word tokens; sentence timing alone cannot support an editable transcript")?;
        let mut sentence_words: Vec<Value> = Vec::new();
        for token in tokens {
            let raw = token.get("text").and_then(Value::as_str).filter(|s| s.len() <= 4096).ok_or("Invalid transcript token text")?;
            if raw.trim().is_empty() {
                continue;
            }
            let (start, end) = (seconds(token, "start")?, seconds(token, "end")?);
            if end < start || end > duration {
                return Err("Transcript word timing falls outside the selected primary recording; analyze the correct primary clock.".into());
            }
            let confidence = token
                .get("confidence")
                .map(|v| v.as_f64().filter(|n| n.is_finite() && *n >= 0.0 && *n <= 1.0).ok_or("Invalid transcript confidence"))
                .transpose()?;
            // Helper Parakeet tokens are wordpieces; leading space is a word boundary.
            // Converted whole-word transcripts use the same leading-space contract.
            if !raw.starts_with(' ')
                && let Some(word) = sentence_words.last_mut()
            {
                if start < seconds(word, "start")? || end < seconds(word, "end")? {
                    return Err("Transcript wordpiece timing runs backwards".into());
                }
                let joined = format!("{}{}", text(word, "word")?, raw);
                if joined.len() > 4096 {
                    return Err("Transcript word exceeds 4096 bytes".into());
                }
                word["word"] = json!(joined);
                word["punctuated_word"] = word["word"].clone();
                word["end"] = json!(end.seconds());
                if let Some(n) = confidence {
                    word["confidence"] = json!(word["confidence"].as_f64().map_or(n, |old| old.min(n)));
                }
            } else {
                let mut value = json!({"word":raw.trim(),"punctuated_word":raw.trim(),"start":start.seconds(),"end":end.seconds()});
                if let Some(id) = speaker {
                    value["speaker"] = json!(id);
                }
                if let Some(n) = confidence {
                    value["confidence"] = json!(n);
                }
                sentence_words.push(value);
            }
            if words.len().saturating_add(sentence_words.len()) > 200_000 {
                return Err("Transcript exceeds 200000 words".into());
            }
        }
        words.extend(sentence_words);
    }
    if words.is_empty() {
        return Err("Primary transcript has no timed words. Analyze speech or choose a recording containing speech.".into());
    }
    words.sort_by(|a, b| a["start"].as_f64().partial_cmp(&b["start"].as_f64()).unwrap_or(std::cmp::Ordering::Equal));
    let text = words.iter().filter_map(|w| w["word"].as_str()).collect::<Vec<_>>().join(" ");
    let mut speakers: Vec<_> = speakers.into_iter().map(|(name, id)| json!({"id":id,"name":name})).collect();
    speakers.sort_by_key(|v| v["id"].as_u64());
    Ok((json!({"version":1,"language":doc["language"].as_str().unwrap_or("en"),"text":text,"words":words}), speakers))
}

fn write_package(dir: &Path, sheet: &Value, transcript: &Value) -> std::result::Result<(), String> {
    let sheet = serde_json::to_vec_pretty(sheet).map_err(|e| e.to_string())?;
    let transcript = serde_json::to_vec_pretty(transcript).map_err(|e| e.to_string())?;
    if sheet.len() as u64 > MAX_BYTES || transcript.len() as u64 > MAX_BYTES {
        return Err("Prepared episode documents exceed 16 MiB; use a smaller recording".into());
    }
    if dir.exists() {
        let meta = fs::symlink_metadata(dir).map_err(|e| e.to_string())?;
        let entries = fs::read_dir(dir).map_err(|e| e.to_string())?.take(3).collect::<std::io::Result<Vec<_>>>().map_err(|e| e.to_string())?;
        let clean = !meta.file_type().is_symlink()
            && entries.len() == 2
            && entries.iter().all(|entry| {
                matches!(entry.file_name().to_str(), Some("edits.json" | "transcript.json"))
                    && entry.file_type().is_ok_and(|kind| kind.is_file() && !kind.is_symlink())
            });
        if !clean {
            return Err("Existing output_dir contains other files or symlinks. Choose a new output_dir; prior episode work was preserved.".into());
        }
        if read(&dir.join("edits.json")).ok().as_ref().map(String::as_bytes) == Some(sheet.as_slice())
            && read(&dir.join("transcript.json")).ok().as_ref().map(String::as_bytes) == Some(transcript.as_slice())
        {
            return Ok(());
        }
        return Err(format!("{} already exists with different contents. Choose a new output_dir; existing episode work was preserved.", dir.display()));
    }
    let parent = dir.parent().ok_or("output_dir needs a parent")?;
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    // Reserve a new directory before writing. create_new refuses races with any existing
    // file; incomplete writes remain visible for recovery instead of replacing prior work.
    fs::create_dir(dir).map_err(|e| format!("Cannot reserve fresh episode directory {}: {e}", dir.display()))?;
    for (name, bytes) in [("edits.json", sheet), ("transcript.json", transcript)] {
        let path = dir.join(name);
        let mut file =
            fs::OpenOptions::new().write(true).create_new(true).open(&path).map_err(|e| format!("{}: {e}; choose a fresh output_dir", path.display()))?;
        file.write_all(&bytes).map_err(|e| format!("{}: {e}; incomplete package preserved, choose a fresh output_dir", path.display()))?;
    }
    Ok(())
}

fn build(input: Inputs, p: &Value, duration: Tick, has_video: bool) -> std::result::Result<Value, String> {
    let mut findings = input.validate();
    if !findings.is_empty() {
        return Ok(blocked(findings, &input.files));
    }
    if duration <= Tick::ZERO || duration > Tick::from_seconds_f64(43_200.0) {
        return Err("Primary must be a recording between 0 and 12 hours".into());
    }
    let (offsets, evidence) = match offsets(&input) {
        Ok(v) => v,
        Err(e) => return Ok(blocked(vec![finding("sync_required", e)], &input.files)),
    };
    let primary = input.files.iter().find(|file| file["file"] == input.primary).ok_or("Missing primary recording")?;
    let rate = |file: &Value| file.get("videoFrameRate").filter(|v| !v.is_null()).and_then(|v| serde_json::from_value::<FrameRate>(v.clone()).ok());
    let mut sequence_rate = rate(primary).unwrap_or(FrameRate::FPS_30);
    let mut sequence_has_video = rate(primary).is_some();
    // import_one uses make_track_item: linked picture/audio rounds the primary
    // duration to the nearest frame, while audio-only recordings stay exact.
    let sequence_end = if sequence_has_video { sequence_rate.snap_nearest(duration).max(sequence_rate.frame_duration()) } else { duration };
    for file in &input.files {
        if let Some(local) = file.get("durationTicks").and_then(Value::as_i64) {
            if local <= 0 || local > Tick::from_seconds_f64(43_200.0).0 {
                findings.push(finding(
                    "source_duration_invalid",
                    format!("{} must be a positive recording up to 12 hours.", file["file"].as_str().unwrap_or("Recording")),
                ));
                continue;
            }
            let mut offset = file["file"].as_str().and_then(|name| offsets.get(name)).copied().unwrap_or(Tick::ZERO);
            let video = file["role"] == "video";
            if file["file"] != input.primary && video {
                // addSource sets the first picture's format when the primary is audio-only;
                // later cameras use that sequence grid, regardless of their own frame rate.
                if !sequence_has_video {
                    sequence_rate = rate(file).unwrap_or(sequence_rate);
                    sequence_has_video = true;
                }
                offset = sequence_rate.snap_nearest(offset);
            }
            let start = offset.max(Tick::ZERO);
            let source_in = (Tick::ZERO - offset).max(Tick::ZERO);
            let overlap = (Tick(local) - source_in).min(sequence_end - start);
            let placed = if video && file["file"] != input.primary { sequence_rate.snap(overlap) } else { overlap };
            if placed <= Tick::ZERO {
                findings.push(finding(
                    "source_no_overlap",
                    format!(
                        "{} has no playable overlap with the selected primary clock on the sequence frame grid. Review synchronization or choose the full-length primary.",
                        file["file"].as_str().unwrap_or("Recording")
                    ),
                ));
            }
        }
        if file["file"].as_str().is_none_or(|name| !offsets.contains_key(name)) {
            findings.push(finding(
                "source_unaligned",
                format!(
                    "{} has no verified alignment to {}. Rerun synchronization analysis; review uncertain matches before preparing the full episode.",
                    file["file"].as_str().unwrap_or("Recording"),
                    input.primary
                ),
            ));
        }
    }
    if !findings.is_empty() {
        return Ok(blocked(findings, &input.files));
    }
    let (transcript, speakers) = match transcript(&input, duration) {
        Ok(v) => v,
        Err(e) => return Ok(blocked(vec![finding("transcript_required", e)], &input.files)),
    };
    let identity = json!({"folder":input.folder,"primary":input.primary,"files":input.files});
    let digest = format!("{:x}", Sha256::digest(identity.to_string().as_bytes()));
    let suffix = digest.get(..12).unwrap_or(&digest);
    let id = match p.get("id") {
        Some(_) => text(p, "id")?.to_string(),
        None => format!("episode-{suffix}"),
    };
    let name = match p.get("name") {
        Some(_) => text(p, "name")?.to_string(),
        None => stem(&input.primary).to_string(),
    };
    let output = match p.get("output_dir") {
        Some(_) => PathBuf::from(text(p, "output_dir")?),
        None => input.analysis.join(format!("episode-input-{suffix}")),
    };
    if !output.is_absolute() || output.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return Err("output_dir must be absolute without parent traversal".into());
    }
    // Resolve the closest existing ancestor so symlinks cannot redirect writes into originals.
    let mut ancestor = output.as_path();
    while !ancestor.exists() {
        ancestor = ancestor.parent().ok_or("output_dir has no existing ancestor")?;
    }
    if ancestor.canonicalize().map_err(|e| e.to_string())?.starts_with(&input.folder) || output.starts_with(&input.folder) {
        return Err("output_dir must be outside the original footage folder".into());
    }
    let sheet = json!({"version":2,"episode":{"id":id,"title":name,"durationSeconds":duration.seconds(),"hasVideo":has_video,"speakers":speakers},"edits":[]});
    write_package(&output, &sheet, &transcript)?;
    let package = output.join("edits.json");
    let mut sources = Vec::new();
    let mut additions = Vec::new();
    for file in &input.files {
        let file_name = text(file, "file")?;
        let offset = offsets.get(file_name).copied().ok_or("Missing verified source offset")?;
        let primary = file_name == input.primary;
        let id = if primary { "main".to_string() } else { format!("source-{}", additions.len() + 1) };
        let mut source = file.clone();
        source["id"] = json!(id);
        source["primary"] = json!(primary);
        source["offsetSeconds"] = json!(offset.seconds());
        sources.push(source);
        if !primary {
            additions.push(json!({"command":"podcast.episode.addSource","params":{"id":id,"path":file["path"],"role":file["role"],"sync":"offset","offsetSeconds":offset.seconds(),"useAudio":false}}));
        }
    }
    Ok(json!({"ready":true,"findings":[],"packagePath":package,"primary":input.folder.join(&input.primary),"sources":sources,
        "sync":{"clock":input.primary,"evidence":evidence},"import":{"command":"podcast.episode.import","params":{"path":package,"media":input.folder.join(&input.primary)}},"addSources":additions}))
}

pub fn prepare(s: &mut Session, p: &Value) -> Result<Value> {
    for key in ["folder", "analysis_dir", "primary"] {
        text(p, key).map_err(|e| bad(COMMAND, e))?;
    }
    let mut input = match Inputs::load(p) {
        Ok(v) => v,
        Err(e) => return Ok(blocked(vec![finding("inputs_required", e)], &[])),
    };
    let findings = input.validate();
    if !findings.is_empty() {
        return Ok(blocked(findings, &input.files));
    }
    let mut duration = Tick::ZERO;
    let mut has_video = false;
    for file in &mut input.files {
        let path = text(file, "path").map_err(|e| bad(COMMAND, e))?;
        let source = match s.media.open_file(path, &*s.services) {
            Ok(source) => source,
            Err(e) => return Ok(blocked(vec![finding("source_unreadable", format!("Cannot read recording {path}: {e}"))], &input.files)),
        };
        let info = source.info();
        if file["file"] == input.primary {
            duration = info.duration;
        }
        has_video |= info.has_video();
        if (file["role"] == "video" && !info.has_video()) || (file["role"] == "audio" && !info.has_audio()) {
            return Ok(blocked(
                vec![finding("source_stream_missing", format!("{} does not contain its expected {} stream", file["file"], file["role"]))],
                &input.files,
            ));
        }
        file["durationTicks"] = json!(info.duration.0);
        file["videoFrameRate"] = json!(info.video.as_ref().map(|video| video.frame_rate));
    }
    build(input, p, duration, has_video).map_err(|e| bad(COMMAND, e))
}

fn activation_allowed(s: &Session) -> Result<()> {
    if !s.project.podcast_episodes.is_empty() || s.project.sequences().next().is_some() {
        return Err(bad(
            ACTIVATE,
            "This project already has an episode or timeline. Open its existing inputs, or create a fresh episode project before activating new inputs.",
        ));
    }
    Ok(())
}

fn activate_prepared(s: &mut Session, prepared: Value) -> Result<Value> {
    activation_allowed(s)?;
    if prepared["ready"] != true {
        return Ok(json!({"imported":false,"prepared":prepared,"result":null}));
    }
    crate::podcast_sources::atomic(s, "Use analyzed episode inputs", |work| {
        let args = prepared.get("import").and_then(|v| v.get("params")).ok_or_else(|| bad(ACTIVATE, "Prepared inputs have no import parameters"))?;
        crate::podcast_sources::import(work, args)?;
        let additions = prepared["addSources"].as_array().ok_or_else(|| bad(ACTIVATE, "Prepared inputs have no source list"))?;
        for addition in additions {
            work.execute("podcast.episode.addSource", addition["params"].clone())?;
        }
        let result = crate::podcast_episode::inspect(work, &json!({}))?;
        Ok(json!({"imported":true,"prepared":prepared,"result":result}))
    })
}

/// Explicit input acceptance only. Production remains behind the workflow's Run action.
pub fn activate(s: &mut Session, p: &Value) -> Result<Value> {
    activation_allowed(s)?;
    let prepared = prepare(s, p)?;
    activate_prepared(s, prepared)
}

pub fn commands() -> Vec<CommandSpec> {
    let params =
        r#"{folder:absolute directory,analysis_dir:absolute directory,primary:filename|absolute path,name?:str,id?:str,output_dir?:absolute directory}"#;
    vec![
        CommandSpec {
            id: COMMAND,
            label: "Prepare analyzed podcast episode",
            menu: &[],
            shortcut: None,
            params,
            enabled: always,
            run: prepare,
            journal: false,
        },
        CommandSpec { id: ACTIVATE, label: "Use analyzed episode inputs", menu: &[], shortcut: None, params, enabled: always, run: activate, journal: true },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    struct Fixture {
        root: PathBuf,
        params: Value,
    }
    impl Fixture {
        fn new(files: &[&str], primary: &str) -> Self {
            let root = std::env::temp_dir().join(format!("appa-episode-prepare-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
            let folder = root.join("originals");
            let analysis = root.join("analysis");
            fs::create_dir_all(&folder).unwrap();
            fs::create_dir_all(&analysis).unwrap();
            let folder = folder.canonicalize().unwrap();
            let analysis = analysis.canonicalize().unwrap();
            let mut manifest_files = Vec::new();
            let mut covered = serde_json::Map::new();
            for name in files {
                fs::write(folder.join(name), format!("synthetic original {name}")).unwrap();
                let size = fs::metadata(folder.join(name)).unwrap().len();
                let fingerprint = footage_log::fingerprint(&folder.join(name), size).unwrap();
                manifest_files.push(json!({"path":name,"size":size,"fingerprint":fingerprint}));
                covered.insert((*name).into(), json!(fingerprint));
            }
            let manifest = json!({"version":1,"folder":folder,"files":manifest_files,"plugins":{"transcribe":{"version":"test","files":covered},"sync":{"version":"test","files":covered}}});
            fs::write(analysis.join("manifest.json"), manifest.to_string()).unwrap();
            for dir in ["transcripts", "cam-transcripts"] {
                fs::create_dir_all(analysis.join(dir)).unwrap();
                fs::write(analysis.join(dir).join(format!("{}.json",stem(primary))),json!({"sentences":[{"speaker":"Guest","tokens":[{"text":" Hello,","start":1.0,"end":1.4,"confidence":0.95},{"text":" world.","start":1.5,"end":2.0,"confidence":0.9}]}]}).to_string()).unwrap();
            }
            Self { root, params: json!({"folder":folder,"analysis_dir":analysis,"primary":primary}) }
        }
        fn load(&self) -> Inputs {
            Inputs::load(&self.params).unwrap()
        }
        fn map(&self, rows: &str) {
            fs::write(self.root.join("analysis/sync-map.csv"), format!("cam,status,cam_start,mic,mic_starts_at_cam_s,overlap_s,score\n{rows}")).unwrap();
        }
        fn run(&self) -> Value {
            build(self.load(), &self.params, Tick::from_seconds_f64(10.0), true).unwrap()
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn creates_existing_package_without_import_or_original_changes() {
        let f = Fixture::new(&["camera.mp4"], "camera.mp4");
        let before = fs::read(f.root.join("originals/camera.mp4")).unwrap();
        let out = f.run();
        assert_eq!(out["ready"], true);
        let package = Path::new(out["packagePath"].as_str().unwrap());
        let sheet = document(package).unwrap();
        let transcript = document(&package.with_file_name("transcript.json")).unwrap();
        assert_eq!(sheet["version"], 2);
        assert_eq!(sheet["edits"], json!([]));
        assert_eq!(transcript["version"], 1);
        assert_eq!(transcript["words"][0]["word"], "Hello,");
        assert_eq!(sheet["episode"]["speakers"], json!([{"id":0,"name":"Guest"}]));
        assert_eq!(out["import"]["command"], "podcast.episode.import");
        assert_eq!(out["import"]["params"]["media"], f.params["folder"].as_str().map(|s| Path::new(s).join("camera.mp4")).unwrap().to_string_lossy().as_ref());
        assert!(out["import"]["params"].get("sources").is_none());
        assert_eq!(fs::read(f.root.join("originals/camera.mp4")).unwrap(), before);
        assert_eq!(f.run(), out); // Exact repeat reuses the unchanged fresh package.
    }

    #[test]
    fn joins_wordpieces_and_preserves_sentence_speaker_boundaries() {
        let f = Fixture::new(&["cam.mp4"], "cam.mp4");
        let token = |text: &str, start: f64, end: f64, confidence: f64| json!({"text":text,"start":start,"end":end,"confidence":confidence});
        let doc = json!({"sentences":[
            {"speaker":"First","tokens":[token(" ",0.0,0.0,1.0),token(" hel",0.0,0.2,0.95),token("lo,",0.2,0.4,0.75),token(" there",0.6,0.8,0.9)]},
            {"speaker":"Second","tokens":[token("yes",1.0,1.2,0.8)]}
        ]});
        fs::write(f.root.join("analysis/cam-transcripts/cam.json"), doc.to_string()).unwrap();
        let (out, _) = transcript(&f.load(), Tick::from_seconds_f64(10.0)).unwrap();
        assert_eq!(out["text"], "hello, there yes");
        assert_eq!(out["words"][0], json!({"word":"hello,","punctuated_word":"hello,","start":0.0,"end":0.4,"confidence":0.75,"speaker":0}));
        assert_eq!(out["words"][2]["speaker"], 1);
    }

    #[test]
    fn accepts_actual_parakeet_serializer_schema_without_inventing_speakers() {
        let f = Fixture::new(&["cam.mp4"], "cam.mp4");
        // Synthetic result serialized by the installed parakeet-mlx 0.5.3 to_json;
        // this provider has wordpieces and sentence confidence, but no speaker ids.
        let provider = r#"{
  "text": "hello, there. Um, yes.",
  "sentences": [
    {
      "text": "hello, there.",
      "start": 0.123,
      "end": 2.0,
      "duration": 1.877,
      "confidence": 0.881,
      "tokens": [
        {
          "text": " hel",
          "start": 0.123,
          "end": 0.274,
          "duration": 0.15,
          "confidence": 0.95
        },
        {
          "text": "lo,",
          "start": 0.274,
          "end": 0.42,
          "duration": 0.147,
          "confidence": 0.9
        },
        {
          "text": " there.",
          "start": 1.5,
          "end": 2.0,
          "duration": 0.5,
          "confidence": 0.8
        }
      ]
    },
    {
      "text": "Um, yes.",
      "start": 3.001,
      "end": 4.2,
      "duration": 1.199,
      "confidence": 0.843,
      "tokens": [
        {
          "text": " Um",
          "start": 3.001,
          "end": 3.3,
          "duration": 0.299,
          "confidence": 0.7
        },
        {
          "text": ",",
          "start": 3.3,
          "end": 3.32,
          "duration": 0.02,
          "confidence": 0.9
        },
        {
          "text": " yes.",
          "start": 3.7,
          "end": 4.2,
          "duration": 0.5,
          "confidence": 0.95
        }
      ]
    }
  ]
}
"#;
        fs::write(f.root.join("analysis/cam-transcripts/cam.json"), provider).unwrap();
        let out = f.run();
        assert_eq!(out["ready"], true);
        let path = Path::new(out["packagePath"].as_str().unwrap());
        let sheet = document(path).unwrap();
        let words = document(&path.with_file_name("transcript.json")).unwrap();
        assert_eq!(sheet["episode"]["speakers"], json!([]));
        assert_eq!(words["text"], "hello, there. Um, yes.");
        assert_eq!(words["words"].as_array().unwrap().len(), 4);
        assert_eq!(words["words"][0], json!({"word":"hello,","punctuated_word":"hello,","start":0.123,"end":0.42,"confidence":0.9}));
        assert_eq!(words["words"][2]["word"], "Um,");
        assert!(words["words"].as_array().unwrap().iter().all(|word| word.get("speaker").is_none()));
    }

    #[test]
    fn same_stem_video_audio_and_explicit_video_clock_keep_correct_offset() {
        let f = Fixture::new(&["webcam.mp4", "webcam.wav"], "webcam.mp4");
        f.map("webcam,waveform,,webcam,0.375,9,12\n");
        let out = f.run();
        assert_eq!(out["ready"], true);
        assert!(out["import"]["params"]["media"].as_str().unwrap().ends_with("webcam.mp4"));
        assert_eq!(out["addSources"][0]["params"]["offsetSeconds"], 0.375);
        assert_eq!(out["addSources"][0]["params"]["useAudio"], false);
        let mut p = f.params.clone();
        p["primary"] = json!("webcam.wav");
        let out = build(Inputs::load(&p).unwrap(), &p, Tick::from_seconds_f64(10.0), false).unwrap();
        assert_eq!(out["addSources"][0]["params"]["offsetSeconds"], -0.375);
    }

    #[test]
    fn unverified_missing_or_conflicting_sync_never_assumes_zero() {
        let f = Fixture::new(&["cam.mp4", "mic.wav"], "cam.mp4");
        f.map("cam,single,,mic,0,9,40\n");
        let out = f.run();
        assert_eq!(out["ready"], false);
        assert_eq!(out["findings"][0]["code"], "source_unaligned");
        assert_eq!(out["import"], Value::Null);
        f.map("cam,confirmed,,mic,0.3,9,40\ncam,confirmed,,mic,0.9,9,40\n");
        let out = f.run();
        assert_eq!(out["ready"], false);
        assert!(out["findings"][0]["message"].as_str().unwrap().contains("Conflicting"));
        fs::remove_file(f.root.join("analysis/sync-map.csv")).unwrap();
        assert_eq!(f.run()["ready"], false);
    }

    #[test]
    fn verified_offset_without_primary_overlap_is_not_ready() {
        let f = Fixture::new(&["cam.mp4", "mic.wav"], "cam.mp4");
        f.map("cam,confirmed,,mic,20,5,30\n");
        let mut input = f.load();
        for source in &mut input.files {
            source["durationTicks"] = json!(Tick::from_seconds_f64(10.0).0);
        }
        let out = build(input, &f.params, Tick::from_seconds_f64(10.0), true).unwrap();
        assert_eq!(out["ready"], false);
        assert_eq!(out["findings"][0]["code"], "source_no_overlap");
    }

    #[test]
    fn camera_overlap_is_validated_on_the_primary_sequence_frame_grid() {
        let f = Fixture::new(&["primary.mp4", "edge.mp4", "mic.wav"], "primary.mp4");
        f.map("primary,confirmed,,mic,0,10,30\nedge,confirmed,,mic,-9.99,0.01,30\n");
        let mut input = f.load();
        for source in &mut input.files {
            source["durationTicks"] = json!(Tick::from_seconds_f64(10.0).0);
            source["videoFrameRate"] = if source["role"] == "video" { json!(FrameRate::FPS_25) } else { Value::Null };
        }
        let out = build(input, &f.params, Tick::from_seconds_f64(10.0), true).unwrap();
        assert_eq!(out["ready"], false);
        assert_eq!(out["findings"][0]["code"], "source_no_overlap");
        assert!(!out.get("packagePath").is_some_and(Value::is_string));
    }

    #[test]
    fn overlap_uses_imported_primary_timeline_end_but_package_keeps_raw_duration() {
        // At 25fps these primary durations import as 10.000 and 10.040 seconds.
        // The audio offset must be tested against that real timeline end.
        for (raw, offset, ready) in [(10.019, 10.01, false), (10.021, 10.03, true)] {
            let f = Fixture::new(&["cam.mp4", "mic.wav"], "cam.mp4");
            f.map(&format!("cam,confirmed,,mic,{offset},0.01,30\n"));
            let mut input = f.load();
            for source in &mut input.files {
                source["durationTicks"] = json!(Tick::from_seconds_f64(if source["role"] == "video" { raw } else { 10.0 }).0);
                source["videoFrameRate"] = if source["role"] == "video" { json!(FrameRate::FPS_25) } else { Value::Null };
            }
            let out = build(input, &f.params, Tick::from_seconds_f64(raw), true).unwrap();
            assert_eq!(out["ready"], ready, "raw primary duration {raw}");
            if ready {
                let sheet = document(Path::new(out["packagePath"].as_str().unwrap())).unwrap();
                assert_eq!(sheet["episode"]["durationSeconds"], raw);
                assert_eq!(out["addSources"][0]["params"]["offsetSeconds"], offset);
            } else {
                assert_eq!(out["findings"][0]["code"], "source_no_overlap");
            }
        }
    }

    #[test]
    fn rounded_up_primary_end_can_hold_a_full_secondary_camera_frame() {
        let f = Fixture::new(&["primary.mp4", "edge.mp4", "mic.wav"], "primary.mp4");
        f.map("primary,confirmed,,mic,0,10,30\nedge,confirmed,,mic,-10,0.04,30\n");
        let mut input = f.load();
        for source in &mut input.files {
            source["durationTicks"] = json!(Tick::from_seconds_f64(if source["file"] == "primary.mp4" { 10.021 } else { 10.0 }).0);
            source["videoFrameRate"] = if source["role"] == "video" { json!(FrameRate::FPS_25) } else { Value::Null };
        }
        let out = build(input, &f.params, Tick::from_seconds_f64(10.021), true).unwrap();
        assert_eq!(out["ready"], true);
    }

    #[test]
    fn audio_primary_uses_first_picture_grid_but_audio_offsets_remain_exact() {
        let f = Fixture::new(&["cam.mp4", "mic.wav"], "mic.wav");
        f.map("cam,confirmed,,mic,-9.99,0.01,30\n");
        let mut input = f.load();
        for source in &mut input.files {
            source["durationTicks"] = json!(Tick::from_seconds_f64(10.0).0);
            source["videoFrameRate"] = if source["role"] == "video" { json!(FrameRate::FPS_25) } else { Value::Null };
        }
        assert_eq!(build(input, &f.params, Tick::from_seconds_f64(10.0), true).unwrap()["ready"], false);
        let f = Fixture::new(&["cam.mp4", "mic.wav"], "cam.mp4");
        f.map("cam,confirmed,,mic,9.99,0.01,30\n");
        let mut input = f.load();
        for source in &mut input.files {
            source["durationTicks"] = json!(Tick::from_seconds_f64(10.0).0);
            source["videoFrameRate"] = if source["role"] == "video" { json!(FrameRate::FPS_25) } else { Value::Null };
        }
        let out = build(input, &f.params, Tick::from_seconds_f64(10.0), true).unwrap();
        assert_eq!(out["ready"], true);
        assert_eq!(out["addSources"][0]["params"]["offsetSeconds"], 9.99);
    }

    #[test]
    fn rejects_stale_cross_episode_and_unrecorded_plugin_outputs() {
        let first = Fixture::new(&["first.mp4"], "first.mp4");
        let second = Fixture::new(&["second.mp4"], "second.mp4");
        let mut wrong = second.params.clone();
        wrong["analysis_dir"] = first.params["analysis_dir"].clone();
        let out = build(Inputs::load(&wrong).unwrap(), &wrong, Tick::from_seconds_f64(10.0), true).unwrap();
        assert_eq!(out["findings"][0]["code"], "analysis_identity");
        let mut input = second.load();
        input.manifest["plugins"] = json!({});
        assert_eq!(build(input, &second.params, Tick::from_seconds_f64(10.0), true).unwrap()["ready"], false);
        fs::write(first.root.join("originals/first.mp4"), b"changed original").unwrap();
        assert_eq!(first.run()["findings"][0]["code"], "analysis_changed");
        assert_eq!(fs::read_dir(first.root.join("analysis")).unwrap().count(), 3);
    }

    #[test]
    fn second_episode_has_fresh_identity_and_no_inherited_sources_or_decisions() {
        let first = Fixture::new(&["one.mp4"], "one.mp4");
        let second = Fixture::new(&["two.mp4"], "two.mp4");
        let a = first.run();
        let b = second.run();
        let a_sheet = document(Path::new(a["packagePath"].as_str().unwrap())).unwrap();
        let b_sheet = document(Path::new(b["packagePath"].as_str().unwrap())).unwrap();
        assert_ne!(a_sheet["episode"]["id"], b_sheet["episode"]["id"]);
        assert_eq!(b_sheet["edits"], json!([]));
        assert!(!b.to_string().contains(first.root.to_str().unwrap()));
    }

    #[test]
    fn protects_existing_packages_and_rejects_wrong_clock_word_timings() {
        let mut f = Fixture::new(&["cam.mp4"], "cam.mp4");
        f.params["output_dir"] = json!(f.root.join("existing"));
        fs::create_dir(f.root.join("existing")).unwrap();
        fs::write(f.root.join("existing/edits.json"), b"manual work").unwrap();
        assert!(build(f.load(), &f.params, Tick::from_seconds_f64(10.0), true).is_err());
        assert_eq!(fs::read(f.root.join("existing/edits.json")).unwrap(), b"manual work");
        let out = build(f.load(), &f.params, Tick::from_seconds_f64(1.0), true).unwrap();
        assert_eq!(out["findings"][0]["code"], "transcript_required");
    }

    #[test]
    fn quoted_csv_and_hostile_inputs_are_bounded() {
        assert_eq!(csv("a,b\r\n\"camera, \"\"A\"\"\",mic\r\n").unwrap()[1][0], "camera, \"A\"");
        assert!(csv("a,b\n\"unfinished").is_err());
        assert!(csv("a,b\n\"quoted\"oops,b").is_err());
        assert!(Inputs::load(&json!({"folder":"/missing","analysis_dir":"/missing","primary":"../x"})).is_err());
        let mut f = Fixture::new(&["cam.mp4"], "cam.mp4");
        f.params["output_dir"] = json!(f.root.join("originals/derived"));
        assert!(build(f.load(), &f.params, Tick::from_seconds_f64(10.0), true).is_err());
        f.params["output_dir"] = json!(f.root.join("uncreated/../originals/derived"));
        assert!(build(f.load(), &f.params, Tick::from_seconds_f64(10.0), true).is_err());
        let mut relative = f.params.clone();
        relative["folder"] = json!("relative-originals");
        assert!(Inputs::load(&relative).is_err());
    }

    #[test]
    fn refuses_prior_episode_sidecars_and_symlink_documents() {
        let f = Fixture::new(&["cam.mp4"], "cam.mp4");
        let out = f.run();
        let package = Path::new(out["packagePath"].as_str().unwrap());
        fs::write(package.with_file_name("graphics-decisions.json"), "{\"old\":true}").unwrap();
        assert!(build(f.load(), &f.params, Tick::from_seconds_f64(10.0), true).is_err());
        assert!(package.with_file_name("graphics-decisions.json").exists());
        #[cfg(unix)]
        {
            fs::remove_file(package.with_file_name("graphics-decisions.json")).unwrap();
            let raw = fs::read(package).unwrap();
            let target = f.root.join("saved-edits.json");
            fs::write(&target, raw).unwrap();
            fs::remove_file(package).unwrap();
            std::os::unix::fs::symlink(target, package).unwrap();
            assert!(build(f.load(), &f.params, Tick::from_seconds_f64(10.0), true).is_err());
        }
    }

    struct ReadOnlyFiles;
    impl crate::Services for ReadOnlyFiles {
        fn read_file(&self, path: &str) -> std::io::Result<Vec<u8>> {
            fs::read(path)
        }
        fn write_file(&self, _: &str, _: &[u8]) -> std::io::Result<()> {
            panic!("Activation must not write through project services");
        }
    }
    fn import_session() -> Session {
        let s = Session::new(std::sync::Arc::new(ReadOnlyFiles));
        s.media.register_opener(|name, _| {
            matches!(name, "cam.mp4" | "mic.wav").then(|| {
                Ok(std::sync::Arc::new(assembly_media::generators::GeneratorSource::new(
                    assembly_media::Generator::BarsAndTone,
                    640,
                    360,
                    assembly_time::FrameRate::FPS_25,
                    Tick::from_seconds_f64(10.0),
                )) as assembly_media::SharedSource)
            })
        });
        s
    }

    #[test]
    fn activation_is_one_undo_and_duplicate_click_cannot_mutate_timeline() {
        let f = Fixture::new(&["cam.mp4", "mic.wav"], "cam.mp4");
        f.map("cam,confirmed,,mic,0.375,9,30\n");
        let mut s = import_session();
        let before = s.project.clone();
        let out = activate(&mut s, &f.params).unwrap();
        assert_eq!(out["imported"], true);
        assert_eq!(s.project.podcast_episodes.len(), 1);
        assert_eq!(s.history.undo.len(), 1);
        let imported = s.project.clone();
        let state = s.state.clone();
        assert!(activate(&mut s, &f.params).is_err());
        assert_eq!(s.project, imported);
        assert_eq!(serde_json::to_value(&s.state).unwrap(), serde_json::to_value(&state).unwrap());
        s.undo().unwrap();
        assert_eq!(s.project, before);
    }

    #[test]
    fn activation_rolls_back_when_a_secondary_source_fails() {
        let f = Fixture::new(&["cam.mp4"], "cam.mp4");
        let mut prepared = f.run();
        prepared["addSources"] = json!([{"command":"podcast.episode.addSource","params":{"id":"secondary","path":f.root.join("unknown.wav"),"role":"audio","sync":"offset","offsetSeconds":0}}]);
        let mut s = import_session();
        let before = s.project.clone();
        let state = s.state.clone();
        assert!(activate_prepared(&mut s, prepared).is_err());
        assert_eq!(s.project, before);
        assert_eq!(serde_json::to_value(&s.state).unwrap(), serde_json::to_value(&state).unwrap());
        assert!(s.history.undo.is_empty());
    }

    #[test]
    fn activation_refuses_manual_timeline_and_unknown_recording_without_mutations() {
        let f = Fixture::new(&["unknown.mp4"], "unknown.mp4");
        let mut s = import_session();
        let before = s.project.clone();
        let out = activate(&mut s, &f.params).unwrap();
        assert_eq!(out["imported"], false);
        assert_eq!(s.project, before);
        std::sync::Arc::make_mut(&mut s.project).new_sequence("Manual", Default::default(), 1, 1, None);
        let manual = s.project.clone();
        assert!(activate(&mut s, &f.params).is_err());
        assert_eq!(s.project, manual);
    }

    #[test]
    fn intake_add_then_activate_uses_placed_primary_with_tracks_and_transcript() {
        let f = Fixture::new(&["cam.mp4", "mic.wav"], "cam.mp4");
        f.map("cam,confirmed,,mic,0.375,9,30\n");
        let mut s = import_session();
        s.path = Some(f.root.join("episode.assembly").to_string_lossy().into_owned());
        let originals = Path::new(f.params["folder"].as_str().unwrap());
        let added = s.execute("project.intake.add", json!({"paths":[originals.join("cam.mp4"),originals.join("mic.wav")]})).unwrap();
        let preimported = assembly_project::ItemId(added["sources"][0]["item"].as_u64().unwrap());
        let intake_project = s.project.clone();
        let undo_before = s.history.undo.len();
        assert!(s.project.sequences().next().is_none());
        let activated = s.execute("podcast.episode.activate", f.params.clone()).unwrap();
        assert_eq!(activated["imported"], true);
        assert_eq!(s.history.undo.len(), undo_before + 1);
        let sequence = s.state.active_sequence.unwrap();
        let sources = crate::podcast_sources::sources(&s, sequence).unwrap();
        let primary = sources.iter().find(|source| source.id == "main").unwrap();
        assert_ne!(primary.item, preimported, "the older unplaced intake item is not the episode clock");
        let timeline = s.project.sequence(sequence).unwrap();
        for track in [primary.video_track, primary.audio_track] {
            let track = timeline.track(track.expect("primary bars-and-tone contains video and audio")).unwrap();
            assert!(track.items.iter().any(|clip| clip.item == primary.item));
            assert!(track.items.iter().all(|clip| clip.item != preimported));
        }
        let transcript = s.project.transcripts.get(&primary.item).unwrap();
        assert_eq!(transcript.words.len(), 2);
        assert_eq!(transcript.words[0].text, "Hello,");
        assert_eq!(sources.len(), 2);
        s.undo().unwrap();
        assert_eq!(s.project, intake_project);
    }
}
