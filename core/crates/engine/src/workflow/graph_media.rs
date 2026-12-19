//! `media.import`: brings supplied files (B-roll, music, logos) into the project as a reviewed step.
//! Files come from the `paths` setting and/or a JSON `manifest` (`[{"path","name"?}]`, `{"assets":[..]}`
//! or plain path strings; relative paths are next to the manifest). Every file must sit inside an
//! approved import folder (`crate::media_import`). Deterministic, no AI. Apply runs
//! `media.importApproved` (and `file.newBin` for a new bin) through `review.native` -> `native.apply`
//! as one Undo; its result maps each name to its project item for later steps. Rerunning reuses the
//! items and the bin already there instead of duplicating them.
use crate::{Session, media_import};
use assembly_project::BinEntry;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

type Result<T> = std::result::Result<T, String>;

const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;

fn manifest_entries(path: &str, roots: &[PathBuf]) -> Result<Vec<(Option<String>, String)>> {
    let real = media_import::resolve(path, roots).map_err(|e| format!("Manifest: {e}"))?;
    let size = std::fs::metadata(&real).map_err(|e| format!("{path}: {e}"))?.len();
    if size > MAX_MANIFEST_BYTES {
        return Err(format!("{path}: the manifest is larger than 1 MiB"));
    }
    let text = std::fs::read_to_string(&real).map_err(|e| format!("{path}: {e}"))?;
    let value: Value = serde_json::from_str(&text).map_err(|e| format!("{path}: not valid JSON: {e}"))?;
    let list = value.as_array().or_else(|| value["assets"].as_array()).ok_or_else(|| format!("{path}: expected a list of files or {{\"assets\": [...]}}"))?;
    let dir = real.parent().unwrap_or(Path::new("/"));
    list.iter()
        .map(|entry| {
            let (name, file) = match entry {
                Value::String(file) => (None, file.as_str()),
                _ => (entry["name"].as_str().map(str::to_owned), entry["path"].as_str().ok_or_else(|| format!("{path}: every asset needs a \"path\""))?),
            };
            let file = if Path::new(file).is_absolute() { PathBuf::from(file) } else { dir.join(file) };
            Ok((name, file.to_string_lossy().into_owned()))
        })
        .collect()
}

/// The reviewed proposal: which files, under which names, into which bin.
pub fn plan(s: &Session, binding: &Value, settings: &Value) -> Result<Value> {
    let roots = media_import::approved_roots(s);
    let mut entries: Vec<(Option<String>, String)> =
        settings["paths"].as_array().into_iter().flatten().filter_map(Value::as_str).map(|p| (None, p.to_owned())).collect();
    if let Some(manifest) = settings["manifest"].as_str().filter(|m| !m.trim().is_empty()) {
        entries.extend(manifest_entries(manifest, &roots)?);
    }
    if entries.is_empty() {
        return Err("Add files to Files or choose a manifest".into());
    }
    if entries.len() > media_import::MAX_FILES {
        return Err(format!("At most {} files per step", media_import::MAX_FILES));
    }
    let mut files: Vec<Value> = Vec::new();
    for (name, path) in entries {
        let real = media_import::resolve_media(&path, &roots)?;
        let name = name.filter(|n| !n.trim().is_empty()).unwrap_or_else(|| real.file_stem().map_or_else(|| path.clone(), |n| n.to_string_lossy().into_owned()));
        if files.iter().any(|f| f["name"] == name.as_str()) {
            return Err(format!("Two files are named \"{name}\"; give them names in the manifest"));
        }
        files.push(json!({"name":name,"path":real}));
    }
    let bin = settings["bin"].as_str().map(str::trim).unwrap_or("");
    let into = if bin.is_empty() { "the project".to_owned() } else { format!("bin \"{bin}\"") };
    let n = files.len();
    Ok(json!({
        "kind":"media_import","binding":binding,"bin":bin,"files":files,
        "summary":format!("Import {n} file(s) into {into}"),
        "before":"Not in the project",
        "after":files.iter().filter_map(|f| f["name"].as_str()).collect::<Vec<_>>().join(", "),
    }))
}

/// Apply in the candidate session: find or make the bin, then import (reusing what is already there).
pub fn apply(c: &mut Session, proposal: &Value) -> Result<Value> {
    if proposal["binding"]["project_path"].as_str().is_none() || proposal["binding"]["project_path"].as_str() != c.path.as_deref() {
        return Err("This import was planned for another project".into());
    }
    let files = proposal["files"].as_array().filter(|f| !f.is_empty() && f.len() <= media_import::MAX_FILES).ok_or("The import has no files")?;
    let paths: Vec<&str> = files.iter().map(|f| f["path"].as_str().ok_or_else(|| "File path missing".to_owned())).collect::<Result<_>>()?;
    let name = proposal["bin"].as_str().unwrap_or("");
    let bin = if name.is_empty() {
        None
    } else {
        let existing = c.project.root.children.iter().find_map(|e| match e {
            BinEntry::Bin(b) if b.name == name => Some(b.id.0),
            _ => None,
        });
        Some(match existing {
            Some(id) => id,
            None => c.execute("file.newBin", json!({"name":name})).map_err(|e| e.to_string())?["bin"].as_u64().ok_or("Bin not created")?,
        })
    };
    let done = c.execute(media_import::CMD, json!({"paths":paths,"bin":bin})).map_err(|e| e.to_string())?;
    let mut items = Map::new();
    let mut reused = 0;
    for (f, d) in files.iter().zip(done["files"].as_array().into_iter().flatten()) {
        items.insert(f["name"].as_str().unwrap_or_default().to_owned(), d["item"].clone());
        reused += usize::from(d["reused"] == true);
    }
    // The bound sequence travels on (unchanged), so a result context after the import continues the chain.
    Ok(
        json!({"operation":"media-import","sequence":proposal["binding"]["sequence"],"items":items,"bin":bin,"imported":files.len().saturating_sub(reused),"reused":reused}),
    )
}
