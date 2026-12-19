//! Safe file import for the Assistant and workflow steps: `media.importApproved`.
//!
//! `file.import` reads any path, recurses into folders, parses caption and interchange files and,
//! depending on preferences, starts proxy ingest and transcription jobs. This command does none of
//! that: every path must be a single video, audio or still file that resolves (no `..`, links
//! followed) inside an approved folder, which is Settings > Project & Media > Approved import
//! folders or the saved project's own folder. Only the file's header and fingerprint are read; the
//! items land in one Undo, and a file already in the project (same path and fingerprint) is reused.
use crate::{
    EngineError, Result, Session,
    commands::{CommandSpec, always, bad},
};
use assembly_project::{BinId, ItemId, MediaRef};
use serde_json::{Value, json};
use std::path::{Component, Path, PathBuf};

pub const CMD: &str = "media.importApproved";
/// Most files one call may import.
pub const MAX_FILES: usize = 64;

/// The saved project's folder, absolute (a project opened by a relative path, as over MCP, is
/// taken from the working folder), or None for an unsaved project.
pub fn project_folder(s: &Session) -> Option<PathBuf> {
    let p = std::path::absolute(s.path.as_deref()?).ok()?;
    p.parent().map(Path::to_path_buf)
}

/// The approved folders, resolved: the preference list plus the saved project's folder.
/// Entries that are not absolute or no longer exist are skipped.
pub fn approved_roots(s: &Session) -> Vec<PathBuf> {
    let project = project_folder(s);
    s.prefs
        .media
        .approved_import_folders
        .iter()
        .map(PathBuf::from)
        .chain(project)
        .filter(|d| d.is_absolute())
        .filter_map(|d| std::fs::canonicalize(d).ok())
        .filter(|d| d.is_dir())
        .collect()
}

/// `path` resolved inside `roots`: absolute, no `..`, links followed, an existing single file.
pub fn resolve(path: &str, roots: &[PathBuf]) -> std::result::Result<PathBuf, String> {
    let real = resolve_any(path, roots)?;
    if !real.is_file() {
        return Err(format!("{path}: only single files are imported, not folders"));
    }
    Ok(real)
}

/// `path` resolved inside `roots`: absolute, no `..`, links followed, an existing file or folder.
pub fn resolve_any(path: &str, roots: &[PathBuf]) -> std::result::Result<PathBuf, String> {
    let p = Path::new(path);
    if path.is_empty() || path.len() > 4096 || !p.is_absolute() {
        return Err(format!("{path}: use an absolute file path"));
    }
    if p.components().any(|c| c == Component::ParentDir) {
        return Err(format!("{path}: `..` is not allowed in import paths"));
    }
    let real = std::fs::canonicalize(p).map_err(|e| format!("{path}: {e}"))?;
    if !roots.iter().any(|r| real.starts_with(r)) {
        return Err(format!(
            "{path} is outside the approved import folders; use a path inside the project folder or one in Settings > Project & Media (the CLI also allows its working folder and the system temp folder)"
        ));
    }
    Ok(real)
}

/// A video, audio or still file inside `roots` (no captions, project or interchange files).
pub fn resolve_media(path: &str, roots: &[PathBuf]) -> std::result::Result<PathBuf, String> {
    let real = resolve(path, roots)?;
    if !assembly_media::is_importable(&real) {
        return Err(format!("{path}: not a video, audio or still image file"));
    }
    Ok(real)
}

/// One imported (or reused) file.
#[derive(Clone, Debug, PartialEq)]
pub struct Imported {
    pub path: String,
    pub item: ItemId,
    pub reused: bool,
}

/// Import `paths` (all or nothing) inside `roots` into `bin` as one Undo. Already imported files
/// (same resolved path and fingerprint) are reused.
pub fn import(s: &mut Session, paths: &[String], bin: Option<BinId>, roots: &[PathBuf]) -> Result<Vec<Imported>> {
    if paths.is_empty() || paths.len() > MAX_FILES {
        return Err(bad(CMD, format!("give 1 to {MAX_FILES} file paths")));
    }
    if let Some(b) = bin
        && s.project.root.find_bin(b).is_none()
    {
        return Err(bad(CMD, format!("bin {} does not exist", b.0)));
    }
    let resolved = paths.iter().map(|p| resolve_media(p, roots).map(|r| r.to_string_lossy().into_owned())).collect::<std::result::Result<Vec<_>, _>>();
    let resolved = resolved.map_err(|e| bad(CMD, e))?;
    let mut out: Vec<Imported> = Vec::new();
    let mut new = Vec::new();
    for path in resolved {
        let identity = crate::relink::identity_of(&*s.services, &path).map_err(|e| EngineError::Other(format!("{path}: {e}")))?;
        let existing = s
            .project
            .items
            .values()
            .find(|i| i.as_media().is_some_and(|m| matches!(&m.media, MediaRef::File { path: p } if *p == path) && m.identity == Some(identity)))
            .map(|i| i.id);
        if let Some(item) = existing.or_else(|| out.iter().find(|o| o.path == path).map(|o| o.item)) {
            out.push(Imported { path, item, reused: true });
            continue;
        }
        let src = s.media.open_file(&path, &*s.services).map_err(|e| EngineError::Other(format!("{path}: {e}")))?;
        let (label, kind) = crate::commands::media_item(s, &path, &src, identity);
        let name = Path::new(&path).file_name().map_or_else(|| path.clone(), |n| n.to_string_lossy().into_owned());
        new.push((path.clone(), name, label, kind, src));
        out.push(Imported { path, item: ItemId(0), reused: false });
    }
    if new.is_empty() {
        return Ok(out);
    }
    let label = if new.len() == 1 { format!("Import {}", new[0].1) } else { format!("Import {} files", new.len()) };
    let ids = s.edit(&label, |p, _| Ok(new.iter().map(|(_, name, label, kind, _)| p.add_item(name, *label, kind.clone(), bin)).collect::<Vec<_>>()))?;
    for ((path, _, _, _, src), id) in new.into_iter().zip(&ids) {
        s.media.insert_file(*id, &path, src);
        // Every entry with this path came from this call (a project match never reaches `new`).
        for o in out.iter_mut().filter(|o| o.path == path) {
            o.item = *id;
        }
    }
    Ok(out)
}

fn run(s: &mut Session, p: &Value) -> Result<Value> {
    let object = p.as_object().ok_or_else(|| bad(CMD, "expected {paths, bin?}"))?;
    if let Some(key) = object.keys().find(|k| !matches!(k.as_str(), "paths" | "bin" | "imageSequence")) {
        return Err(bad(CMD, format!("unknown parameter `{key}`")));
    }
    if !matches!(p.get("imageSequence"), None | Some(Value::Bool(_))) {
        return Err(bad(CMD, "`imageSequence` must be true or false"));
    }
    let paths = p["paths"]
        .as_array()
        .ok_or_else(|| bad(CMD, "need `paths`, a list of file paths"))?
        .iter()
        .map(|v| v.as_str().map(str::to_owned).ok_or_else(|| bad(CMD, "every path must be text")))
        .collect::<Result<Vec<_>>>()?;
    let bin = match p.get("bin") {
        None | Some(Value::Null) => None,
        Some(v) => Some(BinId(v.as_u64().ok_or_else(|| bad(CMD, "`bin` must be a bin id"))?)),
    };
    let roots = approved_roots(s);
    if p["imageSequence"] == true {
        return import_sequences(s, &paths, bin, &roots);
    }
    let done = import(s, &paths, bin, &roots)?;
    Ok(json!({
        "items": done.iter().map(|d| d.item.0).collect::<Vec<_>>(),
        "files": done.iter().map(|d| json!({"path":d.path,"item":d.item.0,"reused":d.reused})).collect::<Vec<_>>(),
    }))
}

/// `imageSequence: true`: each path is the first numbered still of a frame sequence inside `roots`; each becomes one
/// clip (File > Import with Image Sequence), at Settings > Media > Indeterminate Media Timebase.
fn import_sequences(s: &mut Session, paths: &[String], bin: Option<BinId>, roots: &[PathBuf]) -> Result<Value> {
    if paths.is_empty() || paths.len() > MAX_FILES {
        return Err(bad(CMD, format!("give 1 to {MAX_FILES} file paths")));
    }
    let resolved = paths.iter().map(|p| resolve_media(p, roots).map(|r| r.to_string_lossy().into_owned())).collect::<std::result::Result<Vec<_>, _>>();
    let mut items = Vec::new();
    for path in resolved.map_err(|e| bad(CMD, e))? {
        let (item, frames, _) = crate::commands::import_image_sequence(s, &path, bin)?;
        items.push(json!({"path":path,"item":item.0,"frames":frames,"reused":false}));
    }
    Ok(json!({"items": items.iter().map(|i| i["item"].clone()).collect::<Vec<_>>(), "files": items}))
}

/// Add or remove an approved folder (Settings > Project & Media). Never on the Assistant's list.
fn edit_folders(s: &mut Session, p: &Value, add: bool) -> Result<Value> {
    let id = if add { "media.approvedFolders.add" } else { "media.approvedFolders.remove" };
    let path = p["path"].as_str().filter(|t| !t.is_empty() && t.len() <= 4096).ok_or_else(|| bad(id, "need `path`"))?;
    let mut prefs = s.prefs.clone();
    let list = &mut prefs.media.approved_import_folders;
    if add {
        if !Path::new(path).is_absolute() {
            return Err(bad(id, "use an absolute folder path"));
        }
        let real = std::fs::canonicalize(path).map_err(|e| bad(id, format!("{path}: {e}")))?;
        if !real.is_dir() {
            return Err(bad(id, format!("{path} is not a folder")));
        }
        let real = real.to_string_lossy().into_owned();
        if !list.contains(&real) {
            list.push(real);
        }
    } else {
        let real = std::fs::canonicalize(path).ok().map(|r| r.to_string_lossy().into_owned());
        list.retain(|f| f != path && Some(f) != real.as_ref());
    }
    s.set_prefs(prefs).map_err(|e| EngineError::Other(format!("saving preferences: {e}")))?;
    Ok(json!({"folders": s.prefs.media.approved_import_folders}))
}

/// Most folder entries one `media.approvedFolders.find` walks, and how deep it goes below each approved folder.
const FIND_SCAN: usize = 20_000;
const FIND_DEPTH: usize = 6;

/// "video", "audio" or "still" by extension; None for anything that is not importable media.
fn media_kind(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    let has = |list: &[&str]| list.contains(&ext.as_str());
    if has(assembly_media::AUDIO_EXTENSIONS) {
        Some("audio")
    } else if has(assembly_media::VIDEO_EXTENSIONS) {
        Some("video")
    } else if has(assembly_media::STILL_EXTENSIONS) {
        Some("still")
    } else {
        None
    }
}

/// `media.approvedFolders.find {query?, kind?, limit?}`: the user's own media in the approved import folders (their
/// sound effects, overlays, logos), by file name. Reads folder listings only (no file is opened, nothing changes), so
/// "add a whoosh from my sounds" is find, then `media.importApproved`, then placing it. Every query word must appear
/// in the file name (case and `_`/`-` ignored); hidden files and folders are skipped.
fn find(s: &mut Session, p: &Value) -> Result<Value> {
    const ID: &str = "media.approvedFolders.find";
    let object = p.as_object().ok_or_else(|| bad(ID, "expected {query?, kind?, limit?}"))?;
    if let Some(key) = object.keys().find(|k| !matches!(k.as_str(), "query" | "kind" | "limit")) {
        return Err(bad(ID, format!("unknown parameter `{key}`")));
    }
    let words: Vec<String> = match p.get("query") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::String(q)) => {
            q.to_lowercase().split(|c: char| c.is_whitespace() || c == '_' || c == '-').filter(|w| !w.is_empty()).map(str::to_owned).collect()
        }
        Some(_) => return Err(bad(ID, "`query` must be text")),
    };
    let kind = match p.get("kind") {
        None | Some(Value::Null) => None,
        Some(Value::String(k)) if matches!(k.as_str(), "video" | "audio" | "still") => Some(k.as_str()),
        Some(_) => return Err(bad(ID, "`kind` is video, audio or still")),
    };
    let limit = match p.get("limit") {
        None | Some(Value::Null) => 30,
        Some(v) => v.as_u64().filter(|n| (1..=200).contains(n)).ok_or_else(|| bad(ID, "`limit` is 1 to 200"))? as usize,
    };
    let roots = approved_roots(s);
    let (mut files, mut scanned, mut total) = (Vec::new(), 0usize, 0usize);
    let mut stack: Vec<(PathBuf, usize)> = roots.iter().map(|r| (r.clone(), 0)).collect();
    let mut seen = std::collections::HashSet::new();
    while let Some((dir, depth)) = stack.pop() {
        if !seen.insert(dir.clone()) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            scanned += 1;
            if scanned > FIND_SCAN {
                break;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let Ok(kind_of) = entry.file_type() else { continue };
            let path = entry.path();
            if kind_of.is_dir() {
                if depth < FIND_DEPTH {
                    stack.push((path, depth + 1));
                }
                continue;
            }
            let Some(found) = media_kind(&path).filter(|k| kind.is_none_or(|want| want == *k)) else { continue };
            let plain = name.to_lowercase().replace(['_', '-'], " ");
            if !words.iter().all(|w| plain.contains(w.as_str())) {
                continue;
            }
            total += 1;
            if files.len() < limit {
                files.push(json!({"path":path.to_string_lossy(),"name":name,"kind":found}));
            }
        }
        if scanned > FIND_SCAN {
            break;
        }
    }
    let mut out = json!({
        "folders": roots.iter().map(|r| r.to_string_lossy().into_owned()).collect::<Vec<_>>(),
        "files": files, "count": total, "more": total > limit || scanned > FIND_SCAN,
    });
    if roots.is_empty() {
        out["hint"] = json!("No approved folders yet: ask which folder holds the user's media, then media.approvedFolders.add (asks first).");
    }
    Ok(out)
}

pub fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: CMD,
            label: "Import From Approved Folders",
            menu: &[],
            shortcut: None,
            params: r#"{"paths":[str],"bin":binId?,"imageSequence":bool?} single video/audio/still files inside approved import folders; no folders, captions or project files"#,
            enabled: always,
            run,
            journal: true,
        },
        CommandSpec {
            id: "media.approvedFolders.find",
            label: "Find In Approved Folders",
            menu: &[],
            shortcut: None,
            params: r#"{"query":str? (words in the file name),"kind":"video|audio|still"?,"limit":int? (1-200, default 30)} the user's own media files in the approved import folders, by name; reads folder listings only"#,
            enabled: always,
            run: find,
            journal: false,
        },
        CommandSpec {
            id: "media.approvedFolders.add",
            label: "Approve Import Folder",
            menu: &[],
            shortcut: None,
            params: r#"{"path":str} an existing folder"#,
            enabled: always,
            run: |s, p| edit_folders(s, p, true),
            journal: true,
        },
        CommandSpec {
            id: "media.approvedFolders.remove",
            label: "Remove Approved Import Folder",
            menu: &[],
            shortcut: None,
            params: r#"{"path":str}"#,
            enabled: always,
            run: |s, p| edit_folders(s, p, false),
            journal: true,
        },
    ]
}
