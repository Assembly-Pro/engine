//! Named, persistent project snapshots. Branches have separate working files and share source media.
//! The sidecar is optional: existing projects remain ordinary `.assembly` files until first use.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use assembly_project::{MediaRef, Project};
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::commands::{bad, str_p};
use crate::{EngineError, Result, Session};

const FORMAT: &str = "assembly.project-versions.v1";
const MAX_INDEX: u64 = 8 * 1024 * 1024;
const MAX_PROJECT: u64 = 512 * 1024 * 1024;

#[derive(Clone, Serialize, Deserialize)]
struct Branch {
    file: u64,
    tip: u64,
}

#[derive(Clone, Serialize, Deserialize)]
struct Commit {
    id: u64,
    parent: Option<u64>,
    branch: String,
    label: String,
    created: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    restored_from: Option<u64>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Index {
    format: String,
    next: u64,
    next_branch: u64,
    branches: BTreeMap<String, Branch>,
    commits: Vec<Commit>,
}

impl Default for Index {
    fn default() -> Self {
        Self { format: FORMAT.into(), next: 1, next_branch: 1, branches: BTreeMap::from([("main".into(), Branch { file: 0, tip: 0 })]), commits: Vec::new() }
    }
}

fn io(context: &str, error: impl std::fmt::Display) -> EngineError {
    EngineError::Other(format!("Project versions {context}: {error}"))
}

pub(crate) fn is_branch_path(path: &str) -> bool {
    let path = Path::new(path);
    path.parent().is_some_and(|parent| {
        parent.file_name().is_some_and(|n| n == "branches") && parent.parent().and_then(|p| p.to_str()).is_some_and(|p| p.ends_with(".fcversions"))
    })
}

fn paths(s: &Session) -> Result<(PathBuf, PathBuf, String)> {
    let current = PathBuf::from(s.path.as_ref().ok_or_else(|| bad("version", "Save the project before using versions"))?);
    let parent = current.parent().ok_or_else(|| bad("version", "Project has no parent folder"))?;
    if parent.file_name().is_some_and(|n| n == "branches")
        && let Some(store) = parent.parent()
        && let Some(root) = store.to_str().and_then(|p| p.strip_suffix(".fcversions"))
    {
        return Ok((PathBuf::from(root), store.to_path_buf(), current.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()));
    }
    let store = PathBuf::from(format!("{}.fcversions", current.display()));
    Ok((current, store, String::new()))
}

fn active(index: &Index, file: &str) -> Result<String> {
    index
        .branches
        .iter()
        .find(|(_, b)| {
            (b.file == 0 && file.is_empty())
                || (b.file != 0 && assembly_format::strip_project_extension(file) == Some(format!("branch-{:016}", b.file).as_str()))
        })
        .map(|(name, _)| name.clone())
        .ok_or_else(|| bad("version", "This project file is not a branch in its version history"))
}

fn index_path(store: &Path) -> PathBuf {
    store.join("index.json")
}

fn load(store: &Path) -> Result<Option<Index>> {
    let path = index_path(store);
    let bytes = match std::fs::metadata(&path) {
        Ok(meta) if meta.len() <= MAX_INDEX => std::fs::read(&path).map_err(|e| io("read", e))?,
        Ok(_) => return Err(bad("version", "Version index is too large")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            for folder in [store.join("snapshots"), store.join("branches")] {
                match std::fs::read_dir(folder) {
                    Ok(mut entries) => {
                        if entries.next().is_some() {
                            return Err(bad("version", "Version index is missing; existing checkpoints were left untouched"));
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(io("inspect version folder", e)),
                }
            }
            return Ok(None);
        }
        Err(e) => return Err(io("read", e)),
    };
    let index: Index = serde_json::from_slice(&bytes).map_err(|e| io("index is damaged", e))?;
    if index.format != FORMAT || index.next == 0 || index.next_branch == 0 || index.branches.is_empty() || index.commits.len() > 100_000 {
        return Err(bad("version", "Unsupported or damaged version index"));
    }
    if index.branches.get("main").is_none_or(|b| b.file != 0)
        || index.branches.iter().any(|(name, branch)| !valid_name(name) || (branch.tip != 0 && !index.commits.iter().any(|c| c.id == branch.tip)))
    {
        return Err(bad("version", "Version index has an invalid branch"));
    }
    let mut ids = BTreeSet::new();
    let mut files = BTreeSet::new();
    let mut names = BTreeSet::new();
    if index.commits.iter().any(|c| c.id == 0 || c.id >= index.next || !ids.insert(c.id) || !valid_name(&c.branch))
        || index.commits.iter().any(|c| {
            c.parent.is_some_and(|parent| parent >= c.id || !ids.contains(&parent))
                || c.restored_from.is_some_and(|id| id >= c.id || !ids.contains(&id))
                || c.label.is_empty()
                || c.label.chars().any(char::is_control)
        })
        || index.branches.keys().any(|name| !names.insert(name.to_ascii_lowercase()))
        || index.branches.values().any(|b| b.file >= index.next_branch || !files.insert(b.file))
    {
        return Err(bad("version", "Version index has an invalid graph"));
    }
    Ok(Some(index))
}

fn write_index(s: &Session, store: &Path, index: &Index) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(index).map_err(|e| io("encode", e))?;
    let path = index_path(store);
    s.services.write_file(&path.to_string_lossy(), &bytes).map_err(|e| io("write index", e))
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 64 && name.trim() == name && !name.chars().any(|c| c.is_control() || c == '/' || c == '\\')
}

fn snapshot_path(store: &Path, id: u64) -> PathBuf {
    existing_or_new(store.join("snapshots"), &format!("{id:016}"), ".gz")
}

fn working_path(root: &Path, store: &Path, branch: &Branch) -> PathBuf {
    if branch.file == 0 { root.to_path_buf() } else { existing_or_new(store.join("branches"), &format!("branch-{:016}", branch.file), "") }
}

/// `<dir>/<stem>.assembly<suffix>`, or the same file with the extension of stores written before the rename
/// when only that one exists (old version histories keep working unchanged).
fn existing_or_new(dir: PathBuf, stem: &str, suffix: &str) -> PathBuf {
    let new = dir.join(format!("{stem}.assembly{suffix}"));
    let old = dir.join(format!("{stem}.{}{suffix}", assembly_format::PROJECT_EXTENSIONS[1]));
    if !new.exists() && old.exists() { old } else { new }
}

fn read_snapshot(store: &Path, id: u64) -> Result<Vec<u8>> {
    let path = snapshot_path(store, id);
    if std::fs::metadata(&path).map_err(|e| io("inspect checkpoint", e))?.len() > MAX_PROJECT {
        return Err(bad("version", "Compressed checkpoint is too large"));
    }
    let compressed = std::fs::read(&path).map_err(|e| io("read checkpoint", e))?;
    let mut bytes = Vec::new();
    GzDecoder::new(compressed.as_slice()).take(MAX_PROJECT + 1).read_to_end(&mut bytes).map_err(|e| io("decompress checkpoint", e))?;
    if bytes.len() as u64 > MAX_PROJECT {
        return Err(bad("version", "Checkpoint is too large"));
    }
    assembly_format::decode(&bytes).map_err(|e| io("checkpoint is damaged", e))?;
    Ok(bytes)
}

fn pin_path(path: &str, generated: &Path, assets: &Path, copied: &mut BTreeSet<PathBuf>) -> Result<Option<String>> {
    let source = Path::new(path);
    if !source.starts_with(generated) {
        return Ok(None);
    }
    let relative = source.strip_prefix(generated).map_err(|e| io("asset path", e))?;
    if !relative.components().all(|c| matches!(c, std::path::Component::Normal(_))) {
        return Err(bad("version", "Generated asset path is invalid"));
    }
    let source_root = std::fs::canonicalize(generated).map_err(|e| io("generated media directory", e))?;
    let real = std::fs::canonicalize(source).map_err(|e| io("generated asset is missing", e))?;
    if !real.starts_with(&source_root) || !real.is_file() {
        return Err(bad("version", "Generated asset is not a regular file inside Panel Media"));
    }
    let folder = source.parent().ok_or_else(|| bad("version", "Generated asset has no folder"))?;
    let target_folder = assets.join(relative.parent().ok_or_else(|| bad("version", "Generated asset has no relative folder"))?);
    std::fs::create_dir_all(&target_folder).map_err(|e| io("create asset archive", e))?;
    if copied.insert(folder.to_path_buf()) {
        let entries = std::fs::read_dir(folder).map_err(|e| io("list generated asset frames", e))?;
        for entry in entries {
            let entry = entry.map_err(|e| io("list generated asset frames", e))?;
            let source_file = entry.path();
            let kind = entry.file_type().map_err(|e| io("inspect generated asset", e))?;
            if !kind.is_file() {
                return Err(bad("version", "Generated media folder contains a non-file entry"));
            }
            let dest = target_folder.join(entry.file_name());
            // Copies keep checkpoints immutable when the renderer rewrites an original frame.
            if dest.exists() {
                return Err(bad("version", "Archived generated asset already exists"));
            }
            std::fs::copy(&source_file, &dest).map_err(|e| io("archive generated asset", e))?;
        }
    }
    Ok(Some(assets.join(relative).to_string_lossy().into_owned()))
}

fn pin_json(value: &mut Value, generated: &Path, store: &Path, copied: &mut BTreeSet<PathBuf>) -> Result<()> {
    match value {
        Value::String(path) => {
            if let Some(pinned) = pin_path(path, generated, store, copied)? {
                *path = pinned;
            }
        }
        Value::Array(items) => {
            for item in items {
                pin_json(item, generated, store, copied)?;
            }
        }
        Value::Object(fields) => {
            for item in fields.values_mut() {
                pin_json(item, generated, store, copied)?;
            }
        }
        _ => {}
    }
    Ok(())
}

// A project and its sidecar can move together; source media remain shared at their original paths.
pub(crate) fn rebase_assets(project: &mut Project, path: &str) {
    let current = Path::new(path);
    let store = if is_branch_path(path) {
        // is_branch_path already requires both ancestors; keep their use panic-free.
        let Some(store) = current.parent().and_then(Path::parent) else { return };
        store.to_path_buf()
    } else {
        PathBuf::from(format!("{path}.fcversions"))
    };
    fn rebase(path: &mut String, store: &Path) {
        let source = Path::new(path);
        let Some(old_store) = source.ancestors().find(|p| p.file_name().is_some_and(|n| n.to_string_lossy().ends_with(".fcversions"))) else { return };
        let Ok(relative) = source.strip_prefix(old_store.join("assets")) else { return };
        if !relative.components().all(|c| matches!(c, std::path::Component::Normal(_))) {
            return;
        }
        let destination = store.join("assets").join(relative);
        if destination.is_file() {
            *path = destination.to_string_lossy().into_owned();
        }
    }
    fn visit(value: &mut Value, store: &Path) {
        match value {
            Value::String(path) => rebase(path, store),
            Value::Array(items) => items.iter_mut().for_each(|item| visit(item, store)),
            Value::Object(fields) => fields.values_mut().for_each(|item| visit(item, store)),
            _ => {}
        }
    }
    for item in project.items.values_mut() {
        if let Some(media) = item.as_media_mut()
            && let MediaRef::File { path } = &mut media.media
        {
            rebase(path, &store);
        }
    }
    for record in project.podcast_episodes.values_mut() {
        if let Some(raw) = record.documents.get("native-panel-media.json")
            && let Ok(mut value) = serde_json::from_str::<Value>(raw)
        {
            visit(&mut value, &store);
            if let Ok(encoded) = serde_json::to_string(&value) {
                record.documents.insert("native-panel-media.json".into(), encoded.into());
            }
        }
    }
}

fn snapshot_project(s: &Session, source: &Project, store: &Path, id: u64) -> Result<Project> {
    let mut project = source.clone();
    let assets = store.join("assets").join(format!("{id:016}"));
    let Some(generated) = s.persistence.as_ref().map(|p| p.data_dir.join("Panel Media")) else { return Ok(project) };
    let mut copied = BTreeSet::new();
    for item in project.items.values_mut() {
        if let Some(media) = item.as_media_mut()
            && let MediaRef::File { path } = &mut media.media
            && let Some(pinned) = pin_path(path, &generated, &assets, &mut copied)?
        {
            *path = pinned;
        }
    }
    for record in project.podcast_episodes.values_mut() {
        if let Some(raw) = record.documents.get("native-panel-media.json") {
            let mut value: Value = serde_json::from_str(raw).map_err(|e| io("panel media receipts are damaged", e))?;
            pin_json(&mut value, &generated, &assets, &mut copied)?;
            let encoded = serde_json::to_string(&value).map_err(|e| io("encode panel media receipts", e))?;
            record.documents.insert("native-panel-media.json".into(), encoded.into());
        }
    }
    Ok(project)
}

fn current_project(s: &Session) -> Project {
    let mut project = (*s.project).clone();
    project.last_active_sequence = s.state.active_sequence.filter(|id| project.sequence(*id).is_some());
    project
}

fn needs_checkpoint(s: &Session, store: &Path, index: &Index, file: &str) -> Result<bool> {
    let name = active(index, file)?;
    let tip = index.branches[&name].tip;
    if tip == 0 || s.is_dirty() {
        return Ok(true);
    }
    let mut previous = assembly_format::decode(&read_snapshot(store, tip)?).map_err(|e| io("checkpoint is damaged", e))?;
    if let Some(path) = &s.path {
        rebase_assets(&mut previous.project, path);
    }
    Ok(current_project(s) != previous.project)
}

fn capture(s: &Session, label: &str, restored_from: Option<u64>) -> Result<u64> {
    capture_project(s, &current_project(s), label, restored_from)
}

fn capture_project(s: &Session, source: &Project, label: &str, restored_from: Option<u64>) -> Result<u64> {
    let (_, store, file) = paths(s)?;
    std::fs::create_dir_all(store.join("snapshots")).map_err(|e| io("create snapshot folder", e))?;
    std::fs::create_dir_all(store.join("branches")).map_err(|e| io("create branch folder", e))?;
    let mut index = load(&store)?.unwrap_or_default();
    let name = active(&index, &file)?;
    let mut id = index.next;
    // Unindexed files can survive an interrupted write. Never overwrite recovery material.
    while snapshot_path(&store, id).exists() || store.join("assets").join(format!("{id:016}")).exists() {
        id = id.checked_add(1).ok_or_else(|| bad("version", "Checkpoint ID limit reached"))?;
    }
    index.next = id.checked_add(1).ok_or_else(|| bad("version", "Checkpoint ID limit reached"))?;
    let project = snapshot_project(s, source, &store, id)?;
    let raw = assembly_format::encode(&project, false).map_err(|e| bad("version", e.to_string()))?;
    if raw.len() as u64 > MAX_PROJECT {
        return Err(bad("version", "Project is too large to checkpoint"));
    }
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&raw).map_err(|e| io("compress checkpoint", e))?;
    let compressed = encoder.finish().map_err(|e| io("finish checkpoint", e))?;
    let path = snapshot_path(&store, id);
    s.services.write_file(&path.to_string_lossy(), &compressed).map_err(|e| io("write checkpoint", e))?;
    let branch = index.branches.get_mut(&name).ok_or_else(|| bad("version", "Active branch is missing"))?;
    let parent = (branch.tip != 0).then_some(branch.tip);
    branch.tip = id;
    index.commits.push(Commit {
        id,
        parent,
        branch: name,
        label: label.to_owned(),
        created: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(|e| io("system time", e))?.as_secs(),
        restored_from,
    });
    write_index(s, &store, &index)?;
    Ok(id)
}

pub fn record_save(s: &mut Session) {
    let Ok((_, store, _)) = paths(s) else { return };
    if !index_path(&store).exists() {
        return;
    }
    if let Err(error) = capture(s, "Saved", None) {
        s.log.push(crate::panels::Level::Warning, "version.save", error.to_string());
        s.toast(format!("Project saved; version history could not be updated: {error}"));
    }
}

pub fn list(s: &mut Session, _: &Value) -> Result<Value> {
    let (_, store, file) = paths(s)?;
    let index = load(&store)?.unwrap_or_default();
    let name = active(&index, &file)?;
    Ok(
        json!({"active":name,"dirty":s.is_dirty(),"branches":index.branches.iter().map(|(name,b)| json!({"name":name,"tip":b.tip})).collect::<Vec<_>>(),"commits":index.commits}),
    )
}

pub fn checkpoint(s: &mut Session, p: &Value) -> Result<Value> {
    let label = str_p(p, "label").unwrap_or("Checkpoint").trim();
    if label.is_empty() || label.len() > 120 || label.chars().any(char::is_control) {
        return Err(bad("version.checkpoint", "Checkpoint name must be 1–120 printable characters"));
    }
    let path = s.path.clone().ok_or_else(|| bad("version.checkpoint", "Save the project first"))?;
    crate::commands::write_project(s, &path, true)?;
    Ok(json!({"id":capture(s, label, None)?}))
}

pub fn branch(s: &mut Session, p: &Value) -> Result<Value> {
    let name = str_p(p, "name").ok_or_else(|| bad("version.branch", "Name the new branch"))?.trim();
    if !valid_name(name) {
        return Err(bad("version.branch", "Branch name must be 1–64 characters without slashes or control characters"));
    }
    let (root, store, file) = paths(s)?;
    let existing = load(&store)?.unwrap_or_default();
    if existing.branches.keys().any(|old| old.eq_ignore_ascii_case(name)) {
        return Err(bad("version.branch", "A branch with that name already exists"));
    }
    let requested_from = match p.get("from") {
        Some(value) => Some(value.as_u64().ok_or_else(|| bad("version.branch", "Choose an existing checkpoint"))?),
        None => None,
    };
    if requested_from.is_some_and(|id| !existing.commits.iter().any(|c| c.id == id)) {
        return Err(bad("version.branch", "Choose an existing checkpoint"));
    }
    if needs_checkpoint(s, &store, &existing, &file)? {
        checkpoint(s, &json!({"label":"Before branching"}))?;
    }
    let mut index = load(&store)?.ok_or_else(|| bad("version.branch", "Create a checkpoint first"))?;
    let (_, _, file) = paths(s)?;
    let current = active(&index, &file)?;
    let from = requested_from.unwrap_or_else(|| index.branches.get(&current).map_or(0, |b| b.tip));
    if from == 0 || !index.commits.iter().any(|c| c.id == from) {
        return Err(bad("version.branch", "Choose an existing checkpoint"));
    }
    let bytes = read_snapshot(&store, from)?;
    let mut file_id = index.next_branch;
    while working_path(&root, &store, &Branch { file: file_id, tip: from }).exists() {
        file_id = file_id.checked_add(1).ok_or_else(|| bad("version.branch", "Branch ID limit reached"))?;
    }
    index.next_branch = file_id.checked_add(1).ok_or_else(|| bad("version.branch", "Branch ID limit reached"))?;
    let destination = working_path(&root, &store, &Branch { file: file_id, tip: from });
    s.services.write_file(&destination.to_string_lossy(), &bytes).map_err(|e| io("create branch", e))?;
    index.branches.insert(name.to_owned(), Branch { file: file_id, tip: from });
    write_index(s, &store, &index)?;
    crate::commands::open_project_bytes(s, &destination.to_string_lossy(), &bytes)?;
    Ok(json!({"name":name,"from":from,"path":destination}))
}

pub fn switch(s: &mut Session, p: &Value) -> Result<Value> {
    let name = str_p(p, "name").ok_or_else(|| bad("version.switch", "Choose a branch"))?;
    let (root, store, file) = paths(s)?;
    let index = load(&store)?.ok_or_else(|| bad("version.switch", "This project has no branches"))?;
    if active(&index, &file)? == name {
        return Ok(json!({"name":name,"unchanged":true}));
    }
    let branch = index.branches.get(name).ok_or_else(|| bad("version.switch", "Unknown branch"))?;
    let destination = working_path(&root, &store, branch);
    let bytes = s.services.read_file(&destination.to_string_lossy()).map_err(|e| io("read branch", e))?;
    assembly_format::decode(&bytes).map_err(|e| io("branch project is damaged", e))?;
    if needs_checkpoint(s, &store, &index, &file)? {
        checkpoint(s, &json!({"label":"Before switching branches"}))?;
    }
    crate::commands::open_project_bytes(s, &destination.to_string_lossy(), &bytes)?;
    Ok(json!({"name":name,"path":destination}))
}

pub fn restore(s: &mut Session, p: &Value) -> Result<Value> {
    let id = p.get("id").and_then(Value::as_u64).ok_or_else(|| bad("version.restore", "Choose a checkpoint"))?;
    let (_, store, file) = paths(s)?;
    let index = load(&store)?.ok_or_else(|| bad("version.restore", "This project has no checkpoints"))?;
    let commit = index.commits.iter().find(|c| c.id == id).ok_or_else(|| bad("version.restore", "Unknown checkpoint"))?;
    let bytes = read_snapshot(&store, id)?;
    if needs_checkpoint(s, &store, &index, &file)? {
        checkpoint(s, &json!({"label":"Before restore"}))?;
    }
    let path = s.path.clone().ok_or_else(|| bad("version.restore", "Save the project first"))?;
    let previous = s.services.read_file(&path).map_err(|e| io("read branch before restore", e))?;
    let restored = assembly_format::decode(&bytes).map_err(|e| io("checkpoint is damaged", e))?;
    s.services.write_file(&path, &bytes).map_err(|e| io("restore branch", e))?;
    let label = format!("Restored: {}", commit.label);
    let new_id = match capture_project(s, &restored.project, &label, Some(id)) {
        Ok(id) => id,
        Err(error) => {
            s.services
                .write_file(&path, &previous)
                .map_err(|rollback| io("restore failed and original branch could not be put back", format!("{error}; {rollback}")))?;
            return Err(error);
        }
    };
    crate::commands::open_project_bytes(s, &path, &bytes)?;
    Ok(json!({"id":new_id,"restoredFrom":id,"path":path}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(tag: &str) -> (Session, PathBuf) {
        let folder = std::env::temp_dir().join(format!(
            "assembly-versions-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&folder).unwrap();
        let mut session = Session::default();
        session.open_test_fixture().unwrap();
        session.execute("file.saveAs", json!({"path":folder.join("episode.assembly").to_string_lossy()})).unwrap();
        (session, folder)
    }

    #[test]
    fn branch_switch_restore_and_reopen_preserve_both_lines() {
        let (mut s, folder) = project("lines");
        let initial = s.execute("version.checkpoint", json!({"label":"Initial"})).unwrap()["id"].as_u64().unwrap();
        s.execute("sequence.addEdit", json!({"seconds":1.0})).unwrap();
        let main_edit = s.project.clone();
        let branch = s.execute("version.branch", json!({"name":"Alternate"})).unwrap();
        assert_eq!(branch["from"], initial + 1);
        assert_eq!(s.execute("version.list", json!({})).unwrap()["active"], "Alternate");
        assert_eq!(*s.project, *main_edit);
        s.execute("sequence.addEdit", json!({"seconds":2.0})).unwrap();
        let alternate_edit = s.project.clone();
        s.execute("version.switch", json!({"name":"main"})).unwrap();
        assert_eq!(*s.project, *main_edit);
        let history = s.execute("version.list", json!({})).unwrap();
        assert_eq!(history["branches"].as_array().unwrap().len(), 2);
        assert_eq!(history["commits"].as_array().unwrap().len(), 3);
        s.execute("version.switch", json!({"name":"Alternate"})).unwrap();
        assert_eq!(*s.project, *alternate_edit);

        let before_restore =
            s.execute("version.list", json!({})).unwrap()["branches"].as_array().unwrap().iter().find(|b| b["name"] == "Alternate").unwrap()["tip"]
                .as_u64()
                .unwrap();
        let result = s.execute("version.restore", json!({"id":initial})).unwrap();
        let restored_id = result["id"].as_u64().unwrap();
        assert_eq!(result["restoredFrom"], initial);
        let history = s.execute("version.list", json!({})).unwrap();
        let restored = history["commits"].as_array().unwrap().iter().find(|c| c["id"] == restored_id).unwrap();
        assert_eq!(restored["parent"], before_restore);
        assert_eq!(restored["restored_from"], initial);

        let path = s.path.clone().unwrap();
        let mut reopened = Session::default();
        reopened.execute("file.open", json!({"path":path})).unwrap();
        assert_eq!(reopened.execute("version.list", json!({})).unwrap()["active"], "Alternate");
        reopened.execute("version.switch", json!({"name":"main"})).unwrap();
        assert_eq!(*reopened.project, *main_edit);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn old_checkpoint_can_fork_and_invalid_names_do_not_change_history() {
        let (mut s, folder) = project("fork");
        let first = s.execute("version.checkpoint", json!({"label":"Take one"})).unwrap()["id"].as_u64().unwrap();
        s.execute("sequence.addEdit", json!({"seconds":1.0})).unwrap();
        s.execute("version.checkpoint", json!({"label":"Take two"})).unwrap();
        let history = s.execute("version.list", json!({})).unwrap();
        assert!(s.execute("version.branch", json!({"name":"../escape"})).is_err());
        assert!(s.execute("version.branch", json!({"name":"main"})).is_err());
        assert!(s.execute("version.restore", json!({"id":99999})).is_err());
        assert_eq!(s.execute("version.list", json!({})).unwrap(), history);
        s.execute("version.branch", json!({"name":"Fresh take","from":first})).unwrap();
        let branched = s.execute("version.list", json!({})).unwrap();
        let branch = branched["branches"].as_array().unwrap().iter().find(|b| b["name"] == "Fresh take").unwrap();
        assert_eq!(branch["tip"], first);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn ordinary_project_does_not_create_versions_until_requested() {
        let (mut s, folder) = project("optional");
        let store = folder.join("episode.assembly.fcversions");
        assert!(!store.exists());
        s.execute("file.save", json!({})).unwrap();
        assert!(!store.exists());
        s.execute("version.checkpoint", json!({"label":"Start"})).unwrap();
        assert!(store.join("index.json").exists());
        s.execute("file.save", json!({})).unwrap();
        assert_eq!(s.execute("version.list", json!({})).unwrap()["commits"].as_array().unwrap().len(), 2);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn generated_frames_are_pinned_but_source_files_are_shared() {
        let folder = std::env::temp_dir().join(format!("assembly-versions-assets-{}", std::process::id()));
        let generated = folder.join("Panel Media");
        let source_folder = generated.join("render-1");
        let store = folder.join("project.assembly.fcversions");
        std::fs::create_dir_all(&source_folder).unwrap();
        let frame = source_folder.join("frame-0.png");
        std::fs::write(&frame, b"frame").unwrap();
        std::fs::write(source_folder.join("frame-1.png"), b"frame 1").unwrap();
        let source_media = folder.join("original.mov");
        std::fs::write(&source_media, b"video").unwrap();
        let mut copied = BTreeSet::new();
        assert!(pin_path(&source_media.to_string_lossy(), &generated, &store.join("assets"), &mut copied).unwrap().is_none());
        let archived = pin_path(&frame.to_string_lossy(), &generated, &store.join("assets"), &mut copied).unwrap().unwrap();
        std::fs::write(&frame, b"new!!").unwrap();
        assert_eq!(std::fs::read(archived).unwrap(), b"frame");
        let later = pin_path(&frame.to_string_lossy(), &generated, &store.join("later-assets"), &mut BTreeSet::new()).unwrap().unwrap();
        assert_eq!(std::fs::read(later).unwrap(), b"new!!");
        assert_eq!(std::fs::read(store.join("assets/render-1/frame-1.png")).unwrap(), b"frame 1");
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn missing_index_never_overwrites_existing_checkpoints() {
        let (mut s, folder) = project("missing-index");
        s.execute("version.checkpoint", json!({"label":"Keep"})).unwrap();
        let store = folder.join("episode.assembly.fcversions");
        std::fs::remove_file(store.join("index.json")).unwrap();
        assert!(s.execute("version.checkpoint", json!({"label":"Do not replace"})).is_err());
        assert!(store.join("snapshots/0000000000000001.assembly.gz").exists());
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn clean_autosaved_changes_are_preserved_before_fork_and_restore() {
        let (mut s, folder) = project("autosaved");
        let first = checkpoint(&mut s, &json!({"label":"Initial"})).unwrap()["id"].as_u64().unwrap();
        s.execute("sequence.addEdit", json!({"seconds":1.0})).unwrap();
        let path = s.path.clone().unwrap();
        crate::commands::write_project(&mut s, &path, true).unwrap();
        assert!(!s.is_dirty());
        let autosaved = s.project.clone();
        let fork = branch(&mut s, &json!({"name":"Alternate"})).unwrap();
        assert_eq!(fork["from"], first + 1);
        assert_eq!(*s.project, *autosaved);
        s.execute("sequence.addEdit", json!({"seconds":2.0})).unwrap();
        let path = s.path.clone().unwrap();
        crate::commands::write_project(&mut s, &path, true).unwrap();
        let before_restore = s.project.clone();
        restore(&mut s, &json!({"id":first})).unwrap();
        let (_, store, _) = paths(&s).unwrap();
        let index = load(&store).unwrap().unwrap();
        let safeguard = index.commits.iter().find(|c| c.label == "Before restore").unwrap();
        assert_eq!(assembly_format::decode(&read_snapshot(&store, safeguard.id).unwrap()).unwrap().project, *before_restore);
        std::fs::remove_dir_all(folder).unwrap();
    }

    struct RejectIndex;

    impl crate::Services for RejectIndex {
        fn read_file(&self, path: &str) -> std::io::Result<Vec<u8>> {
            crate::Services::read_file(&crate::FsServices, path)
        }
        fn write_file(&self, path: &str, data: &[u8]) -> std::io::Result<()> {
            if Path::new(path).file_name().is_some_and(|name| name == "index.json") {
                return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "test index write failure"));
            }
            crate::Services::write_file(&crate::FsServices, path, data)
        }
    }

    #[test]
    fn failed_restore_keeps_session_and_working_file_and_retry_preserves_orphan() {
        let (mut s, folder) = project("rollback");
        let first = checkpoint(&mut s, &json!({"label":"Initial"})).unwrap()["id"].as_u64().unwrap();
        s.execute("sequence.addEdit", json!({"seconds":1.0})).unwrap();
        checkpoint(&mut s, &json!({"label":"Current"})).unwrap();
        let path = s.path.clone().unwrap();
        let before = s.project.clone();
        let bytes = std::fs::read(&path).unwrap();
        s.services = std::sync::Arc::new(RejectIndex);
        assert!(restore(&mut s, &json!({"id":first})).is_err());
        assert_eq!(*s.project, *before);
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        let store = folder.join("episode.assembly.fcversions");
        let orphan = snapshot_path(&store, 3);
        let orphan_bytes = std::fs::read(&orphan).unwrap();
        s.services = std::sync::Arc::new(crate::FsServices);
        assert_eq!(restore(&mut s, &json!({"id":first})).unwrap()["id"], 4);
        assert_eq!(std::fs::read(orphan).unwrap(), orphan_bytes);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn damaged_destination_does_not_save_or_discard_current_edits() {
        let (mut s, folder) = project("damaged-branch");
        branch(&mut s, &json!({"name":"Alternate"})).unwrap();
        s.execute("sequence.addEdit", json!({"seconds":1.0})).unwrap();
        let project = s.project.clone();
        let history = list(&mut s, &json!({})).unwrap();
        std::fs::write(folder.join("episode.assembly"), b"damaged").unwrap();
        assert!(switch(&mut s, &json!({"name":"main"})).is_err());
        assert!(s.is_dirty());
        assert_eq!(*s.project, *project);
        assert_eq!(list(&mut s, &json!({})).unwrap(), history);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn invalid_graphs_and_case_duplicate_branches_are_rejected() {
        let (mut s, folder) = project("graph");
        checkpoint(&mut s, &json!({"label":"Initial"})).unwrap();
        let (_, store, _) = paths(&s).unwrap();
        let index = load(&store).unwrap().unwrap();
        let mut invalid = index.clone();
        invalid.commits[0].restored_from = Some(99);
        write_index(&s, &store, &invalid).unwrap();
        assert!(load(&store).is_err());
        let mut invalid = index;
        invalid.branches.insert("Main".into(), Branch { file: 1, tip: 1 });
        invalid.next_branch = 2;
        write_index(&s, &store, &invalid).unwrap();
        assert!(load(&store).is_err());
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn moving_project_with_sidecar_rebases_archived_media() {
        let (mut s, folder) = project("relocation");
        let archive = folder.join("episode.assembly.fcversions/assets/0000000000000001/render/frame-0.png");
        std::fs::create_dir_all(archive.parent().unwrap()).unwrap();
        std::fs::write(&archive, b"frame").unwrap();
        let media = std::sync::Arc::make_mut(&mut s.project).items.values_mut().find_map(|item| item.as_media_mut()).unwrap();
        media.media = MediaRef::File { path: archive.to_string_lossy().into_owned() };
        let path = s.path.clone().unwrap();
        crate::commands::write_project(&mut s, &path, true).unwrap();
        let moved = folder.with_extension("moved");
        std::fs::rename(&folder, &moved).unwrap();
        let mut reopened = Session::default();
        reopened.execute("file.open", json!({"path":moved.join("episode.assembly").to_string_lossy()})).unwrap();
        let expected = moved.join("episode.assembly.fcversions/assets/0000000000000001/render/frame-0.png").to_string_lossy().into_owned();
        assert!(
            reopened
                .project
                .items
                .values()
                .any(|item| item.as_media().is_some_and(|media| matches!(&media.media, MediaRef::File { path } if path == &expected)))
        );
        std::fs::remove_dir_all(moved).unwrap();
    }
}
