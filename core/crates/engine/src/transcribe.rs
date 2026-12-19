//! `media.transcribe`: the built-in speech-to-text (`assembly-speech`, NVIDIA Parakeet TDT 0.6B v3
//! int8 on the CPU). The model (~670 MB) and ONNX Runtime (~10 MB) download once, on first use,
//! into `<data dir>/models`; after that it runs offline. Words keep fillers ("um", "uh") as
//! spoken, with start and end times and sentence punctuation, and land on the item exactly as
//! `transcript.import` would put them.
//!
//! Audio is read through the media pool's decoders in bounded windows
//! ([`assembly_speech::chunks`]), so hour-long recordings never sit in memory whole.

// On the web only the command's stub is built (no model runtime there).
#![cfg_attr(target_arch = "wasm32", allow(unused_imports, dead_code))]

use std::sync::Arc;

use serde_json::{Value, json};

use assembly_project::{ItemId, ItemKind, Transcript, Word};
use assembly_time::Tick;

use crate::commands::{CommandSpec, always, bad, bool_p, str_p, u64_p};
use crate::{EngineError, Result, Session};

/// A failure that is not the caller's params (the CLI and Chat name the command already).
fn fail(e: impl std::fmt::Display) -> EngineError {
    EngineError::Other(e.to_string())
}

const ID: &str = "media.transcribe";

/// The models root: `<data dir>/models` (the session's `--data-dir`, else the per-user folder;
/// `ASSEMBLY_SPEECH_MODELS` points elsewhere, for machines that keep models on another disk).
pub fn models_root(s: &Session) -> Option<std::path::PathBuf> {
    if let Some(d) = std::env::var_os("ASSEMBLY_SPEECH_MODELS").filter(|v| !v.is_empty()) {
        return Some(d.into());
    }
    s.data_dir.clone().or_else(crate::autosave::default_data_dir).map(|d| d.join("models"))
}

/// The items to transcribe: `item`/`items`, a `path` imported first, else every media item with
/// audio that has no transcript yet. The flag says whether they were named (named ones are
/// transcribed again even when they have a transcript).
fn targets(s: &mut Session, p: &Value) -> Result<(Vec<ItemId>, bool)> {
    let not_ids = |k| p.get(k).is_some_and(|v| !v.is_u64() && !v.as_array().is_some_and(|a| a.iter().all(Value::is_u64)));
    if not_ids("item") || not_ids("items") {
        return Err(bad(ID, "`item` is a number id (or `items` a list of them), e.g. {\"item\": 3}; project.items lists them"));
    }
    let mut named: Vec<ItemId> = u64_p(p, "item").map(ItemId).into_iter().collect();
    named.extend(p.get("items").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_u64).map(ItemId));
    if let Some(path) = str_p(p, "path").or_else(|| str_p(p, "file")) {
        let r = s.execute("file.import", json!({"paths": [path]}))?;
        let ids: Vec<ItemId> = r.get("items").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_u64).map(ItemId).collect();
        if ids.is_empty() {
            return Err(bad(ID, format!("could not import {path}: {r}")));
        }
        named.extend(ids);
    }
    if !named.is_empty() {
        let mut out = Vec::new();
        for i in named {
            let m = crate::transcript::media_item(s, i).ok_or_else(|| bad(ID, format!("item {} is not a media item (project.items lists the ids)", i.0)))?;
            if !out.contains(&m) {
                out.push(m);
            }
        }
        return Ok((out, true));
    }
    let all: Vec<ItemId> = s
        .project
        .items
        .iter()
        .filter(|(_, it)| matches!(&it.kind, ItemKind::Media(m) if m.info.has_audio() && !m.offline))
        .map(|(id, _)| *id)
        .filter(|i| !s.project.transcripts.contains_key(i))
        .collect();
    Ok((all, false))
}

/// One item's words, decoded and recognised window by window.
#[cfg(not(target_arch = "wasm32"))]
fn transcribe_item(s: &Session, item: ItemId, paths: &assembly_speech::download::Paths) -> Result<Transcript> {
    use assembly_speech::{SAMPLE_RATE, chunks};
    let media = s.project.item(item).and_then(|i| i.as_media()).ok_or_else(|| bad(ID, format!("item {} is not a media item", item.0)))?;
    if !media.info.has_audio() {
        return Err(bad(ID, format!("item {} has no audio", item.0)));
    }
    let source = s.source(item).ok_or_else(|| bad(ID, format!("cannot open item {} (offline? relink it first)", item.0)))?;
    let rate = SAMPLE_RATE;
    let total = u64::try_from(media.duration().to_units_floor(i64::from(rate))).unwrap_or(0);
    if total > 12 * 3600 * u64::from(rate) {
        return Err(bad(ID, "recordings over 12 hours are not transcribed in one go; split the file first"));
    }
    // read at the file's own rate and convert here (band-limited; see assembly_speech::resample)
    let native = media.info.audio.as_ref().map_or(rate, |a| a.sample_rate).clamp(8_000, 384_000);
    let to_native = |x: u64| u64::try_from(u128::from(x) * u128::from(native) / u128::from(rate)).unwrap_or(u64::MAX);
    let mut words = Vec::new();
    for c in chunks::plan(total, rate, chunks::CORE_SECONDS, chunks::OVERLAP_SECONDS) {
        let (a, b) = (to_native(c.start), to_native(c.end));
        let n = usize::try_from(b.saturating_sub(a)).unwrap_or(0);
        let buf = source.audio(i64::try_from(a).unwrap_or(0), n, native).map_err(|e| fail(format!("cannot decode the audio of item {}: {e}", item.0)))?;
        let mono = assembly_speech::resample::resample(&assembly_speech::downmix(&buf.channels), native, rate);
        let offset = c.start as f64 / f64::from(rate);
        let got = assembly_speech::parakeet::with_model(&paths.model_dir, &paths.runtime_lib, |m| m.transcribe(&mono)).map_err(fail)?;
        for w in got {
            let (a, b) = (w.start + offset, w.end + offset);
            if c.owns(a, b, rate) {
                let tick = |sec: f64| Tick::from_seconds_f64(sec).max(Tick::ZERO);
                words.push(Word { text: w.text, start: tick(a), end: tick(b), speaker: None, confidence: w.confidence });
            }
        }
    }
    let mut t = Transcript { language: String::new(), source: assembly_speech::MODEL_ID.into(), speakers: Vec::new(), words };
    t.normalize();
    t.check().map_err(fail)?;
    Ok(t)
}

#[cfg(not(target_arch = "wasm32"))]
fn transcribe(s: &mut Session, p: &Value) -> Result<Value> {
    use assembly_speech::download;
    let t0 = std::time::Instant::now();
    let (items, named) = targets(s, p)?;
    if items.is_empty() {
        return Err(bad(
            ID,
            "nothing to transcribe: every media item with audio already has a transcript (pass `item` to redo one) or there is none (pass `path`)",
        ));
    }
    let root = models_root(s).ok_or_else(|| fail("no data folder for the speech model (set ASSEMBLY_DATA_DIR)"))?;
    let paths = download::paths(&root).map_err(fail)?;
    let todo = download::missing(&root);
    let mb = download::download_size(&todo).div_ceil(1_000_000);
    let mut downloaded = Value::Null;
    if !todo.is_empty() {
        if bool_p(p, "download") == Some(false) {
            return Err(fail(format!(
                "the speech model is not on this machine yet: a one-time {mb} MB download into {}; run again without `download: false`",
                root.display()
            )));
        }
        // the size first, on the terminal, before anything is fetched
        if !cfg!(test) {
            eprintln!("assembly: downloading the speech model once ({mb} MB, NVIDIA Parakeet v3, CC-BY-4.0) into {}", root.display());
        }
        let d0 = std::time::Instant::now();
        download::ensure(&root, &mut |_, _| true).map_err(fail)?;
        downloaded = json!({"mb": mb, "seconds": (d0.elapsed().as_secs_f64() * 10.0).round() / 10.0, "folder": root.display().to_string()});
    }
    let mut done = Vec::new();
    let mut out = Vec::new();
    for item in items {
        let r0 = std::time::Instant::now();
        let t = transcribe_item(s, item, &paths)?;
        let audio = s.project.item(item).and_then(|i| i.as_media()).map_or(0.0, |m| m.duration().seconds());
        let fillers = t.words.iter().filter(|w| assembly_edit::transcript::DEFAULT_FILLERS.contains(&w.normalized().as_str())).count();
        out.push(json!({
            "item": item.0,
            "words": t.words.len(),
            "fillers": fillers,
            "audioSeconds": (audio * 10.0).round() / 10.0,
            "seconds": (r0.elapsed().as_secs_f64() * 10.0).round() / 10.0,
        }));
        done.push((item, Arc::new(t)));
    }
    s.edit("Transcribe", move |pr, _| {
        for (i, t) in done {
            pr.transcripts.insert(i, t);
        }
        Ok(())
    })?;
    let first = out.first().and_then(|o| o["item"].as_u64()).unwrap_or(0);
    Ok(json!({
        "transcribed": out,
        "model": assembly_speech::MODEL_ID,
        "downloaded": downloaded,
        "replaced": named,
        "seconds": (t0.elapsed().as_secs_f64() * 10.0).round() / 10.0,
        "next": format!("transcript.read {{\"item\":{first}}}"),
    }))
}

#[cfg(target_arch = "wasm32")]
fn transcribe(_: &mut Session, _: &Value) -> Result<Value> {
    Err(bad(ID, "speech-to-text runs in the desktop app and the CLI; on the web, import a transcript with transcript.import"))
}

pub fn commands() -> Vec<CommandSpec> {
    vec![CommandSpec {
        id: ID,
        label: "Transcribe",
        menu: &[],
        shortcut: None,
        params: r#"{"item":id|"items":[id]? (default: every media item with audio and no transcript yet),"path":file? (imported first, then transcribed),"download":bool=true? (false: fail instead of the one-time ~680 MB model download)} -> transcribed [{item, words, fillers, audioSeconds, seconds}], downloaded. Local, offline after the first run: words with start+end times, punctuation, fillers (um/uh) kept. Read the result with transcript.read"#,
        enabled: always,
        run: transcribe,
        journal: true,
    }]
}

#[cfg(test)]
#[path = "transcribe_tests.rs"]
mod tests;
