//! Explicit episode project creation and media intake. Inspection never imports or analyzes;
//! adding files uses the existing atomic, reference-only importer without ingest preferences.
//! New projects reserve `<project.assembly>.appa/` for their Assistant data, so adjacent episodes
//! cannot inherit each other's conversations or offers. Legacy projects keep their existing root.
use crate::{
    Result, Session,
    commands::{CommandSpec, always, bad},
    media_import,
};
use assembly_media::MediaKind;
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, VecDeque},
    fs,
    path::{Component, Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

const CREATE: &str = "project.intake.create";
const INSPECT: &str = "project.intake.inspect";
const ADD: &str = "project.intake.add";
const MAX_ENTRIES: usize = 512;
const MAX_DEPTH: usize = 4;

fn object<'a>(p: &'a Value, cmd: &str, fields: &[&str]) -> Result<&'a serde_json::Map<String, Value>> {
    let object = p.as_object().ok_or_else(|| bad(cmd, "expected a parameter object"))?;
    if let Some(key) = object.keys().find(|key| !fields.contains(&key.as_str())) {
        return Err(bad(cmd, format!("unknown parameter `{key}`")));
    }
    Ok(object)
}

fn absolute<'a>(value: &'a Value, cmd: &str) -> Result<&'a Path> {
    let path = value
        .as_str()
        .filter(|p| !p.is_empty() && p.len() <= 4096 && !p.chars().any(char::is_control))
        .ok_or_else(|| bad(cmd, "paths must be nonempty text of at most 4096 bytes"))?;
    let path = Path::new(path);
    if !path.is_absolute() || path.components().any(|c| c == Component::ParentDir) {
        return Err(bad(cmd, "use absolute paths without `..`"));
    }
    Ok(path)
}

fn paths(p: &Value, cmd: &str) -> Result<Vec<PathBuf>> {
    object(p, cmd, &["paths"])?;
    let paths = p["paths"]
        .as_array()
        .filter(|v| !v.is_empty() && v.len() <= media_import::MAX_FILES)
        .ok_or_else(|| bad(cmd, format!("give 1 to {} explicit paths", media_import::MAX_FILES)))?;
    paths.iter().map(|p| absolute(p, cmd).map(Path::to_path_buf)).collect()
}

/// Existing native identity, including the epoch that changes even when the same path is reopened.
pub fn project(s: &Session) -> Value {
    json!({"name":s.project.name,"path":s.path,"session_id":s.assistant_session_id,
        "project_epoch":s.assistant_project_epoch,"revision":s.revision})
}

struct Staging(PathBuf);
impl Drop for Staging {
    fn drop(&mut self) {
        // Only our private staging directory is removed. The published project is a separate link.
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct ProjectData {
    path: PathBuf,
    published: bool,
}
impl Drop for ProjectData {
    fn drop(&mut self) {
        if !self.published {
            // Remove only the empty directory we reserved. Never recurse into data another
            // process may have written while the project was being published.
            let _ = fs::remove_dir(&self.path);
        }
    }
}

fn create(s: &mut Session, p: &Value) -> Result<Value> {
    object(p, CREATE, &["name", "path"])?;
    let name = p["name"]
        .as_str()
        .filter(|n| !n.trim().is_empty() && n.len() <= 256 && !n.chars().any(char::is_control))
        .ok_or_else(|| bad(CREATE, "give a project name of 1 to 256 bytes"))?
        .trim();
    let path = absolute(&p["path"], CREATE)?;
    if path.extension().is_none_or(|ext| ext != "assembly") {
        return Err(bad(CREATE, "choose a new .assembly file"));
    }
    if s.is_dirty() {
        return Err(bad(CREATE, "save the current project's unsaved changes before creating an episode"));
    }
    // These callbacks/recording passes apply to item ids in the current project. Switching before
    // they settle could land an old episode's result on a freshly reused item id.
    if !s.media_jobs.is_empty()
        || !s.mask_jobs.is_empty()
        || !s.scene_jobs.is_empty()
        || !s.export_imports.is_empty()
        || s.voiceover.recording()
        || s.mixrec.active()
        || s.mcrec.active()
    {
        return Err(bad(CREATE, "finish or cancel the current project's pending media work and recording before creating an episode"));
    }
    let parent = path.parent().ok_or_else(|| bad(CREATE, "choose a project folder"))?;
    let parent = fs::canonicalize(parent).map_err(|e| bad(CREATE, format!("project folder: {e}")))?;
    if !parent.is_dir() {
        return Err(bad(CREATE, "the project folder must already exist"));
    }
    let path = parent.join(path.file_name().ok_or_else(|| bad(CREATE, "choose a project filename"))?);
    let text = path.to_string_lossy().into_owned();
    // A deleted project file may still have its workflow decisions and source references beside it.
    // Refuse that identity too, rather than silently attaching them to a new episode.
    for suffix in [
        "",
        ".fcversions",
        ".fcgraphs.json",
        ".fcgraph-workflow.json",
        ".fcgraph-workflow.json.lock",
        ".fcgraph-runs",
        ".fcgraph-jobs",
        ".fcgraph-archive",
        ".fcauthored-workflow.json",
        ".appa-show.json",
        ".appa",
        ".cutouts",
    ] {
        match fs::symlink_metadata(format!("{text}{suffix}")) {
            Ok(_) => return Err(bad(CREATE, "that project path or its saved workflow data already exists; choose a new filename")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(bad(CREATE, format!("cannot inspect project destination: {e}"))),
        }
    }
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let directory = parent.join(format!(".assembly-intake-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    fs::create_dir(&directory).map_err(|e| bad(CREATE, format!("cannot stage project: {e}")))?;
    let staging = Staging(directory);
    let stage = staging.0.join("episode.assembly");
    let mut candidate = Session::new(s.services.clone());
    candidate.project = Arc::new(assembly_project::Project::new(name));
    // Use the native format/save path; Save a Copy preserves the explicit project name.
    crate::commands::write_project(&mut candidate, &stage.to_string_lossy(), false)?;
    let data = PathBuf::from(format!("{text}.appa"));
    fs::create_dir(&data).map_err(|e| bad(CREATE, format!("cannot reserve fresh project data: {e}")))?;
    let mut data = ProjectData { path: data, published: false };
    // An exclusive publish: unlike rename/Save As, this cannot replace an existing destination,
    // including one another process created while the new project was being saved.
    fs::hard_link(&stage, &path).map_err(|e| bad(CREATE, format!("cannot create project without overwriting: {e}")))?;
    // Once the native file exists, keep its isolated data root even if opening it reports an error.
    data.published = true;
    crate::commands::install_project(s, (*candidate.project).clone(), Some(text), true)?;
    s.note_recent_project();
    Ok(json!({"project":project(s),"created":true,"analysis_started":false}))
}

fn finding(code: &str, path: &Path, message: impl AsRef<str>) -> Value {
    json!({"code":code,"path":path,"message":message.as_ref()})
}

struct Discovery {
    files: Vec<PathBuf>,
    seen: BTreeSet<PathBuf>,
    findings: Vec<Value>,
    visited: usize,
    truncated: bool,
}

impl Discovery {
    fn file(&mut self, path: PathBuf, explicit: bool) {
        if !self.seen.insert(path.clone()) {
            return;
        }
        // PDFs found in a folder are usually paperwork, not footage: they come in only when chosen
        let pdf = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf"));
        if !explicit && (!assembly_media::is_importable(&path) || pdf) {
            return;
        }
        if self.files.len() >= media_import::MAX_FILES {
            self.truncated = true;
            return;
        }
        self.files.push(path);
    }

    fn folder(&mut self, root: PathBuf) {
        let mut queue = VecDeque::from([(root, 0usize)]);
        while let Some((folder, depth)) = queue.pop_front() {
            if !self.seen.insert(folder.clone()) {
                continue;
            }
            let entries = match fs::read_dir(&folder) {
                Ok(entries) => entries,
                Err(e) => {
                    self.findings.push(finding("folder_unreadable", &folder, e.to_string()));
                    continue;
                }
            };
            // Cap enumeration before sorting; a huge directory cannot cause an unbounded allocation.
            let mut children = Vec::new();
            for entry in entries {
                if self.visited >= MAX_ENTRIES {
                    self.truncated = true;
                    break;
                }
                self.visited += 1;
                match entry {
                    Ok(entry) => children.push(entry),
                    Err(e) => self.findings.push(finding("entry_unreadable", &folder, e.to_string())),
                }
            }
            children.sort_by_key(|entry| entry.file_name());
            for entry in children {
                let path = entry.path();
                let kind = match entry.file_type() {
                    Ok(kind) => kind,
                    Err(e) => {
                        self.findings.push(finding("entry_unreadable", &path, e.to_string()));
                        continue;
                    }
                };
                if kind.is_symlink() {
                    self.findings.push(finding("symlink_skipped", &path, "Choose this source explicitly to inspect its target"));
                } else if kind.is_dir() {
                    if entry.file_name().to_string_lossy().starts_with('.') {
                        continue;
                    }
                    if depth >= MAX_DEPTH {
                        self.truncated = true;
                    } else {
                        queue.push_back((path, depth + 1));
                    }
                } else if kind.is_file() {
                    self.file(path, false);
                }
            }
            if self.visited >= MAX_ENTRIES || self.files.len() >= media_import::MAX_FILES {
                self.truncated |= !queue.is_empty();
                break;
            }
        }
    }
}

fn inspect(s: &mut Session, p: &Value) -> Result<Value> {
    let selected = paths(p, INSPECT)?;
    let mut discovery = Discovery { files: Vec::new(), seen: BTreeSet::new(), findings: Vec::new(), visited: 0, truncated: false };
    let mut analysis_folder = None;
    for path in &selected {
        match fs::canonicalize(path) {
            Ok(real) if real.is_dir() => {
                if selected.len() == 1 {
                    analysis_folder = Some(real.clone());
                }
                discovery.folder(real);
            }
            Ok(real) if real.is_file() => discovery.file(real, true),
            Ok(_) => discovery.findings.push(finding("unsupported_source", path, "Choose a regular media file or folder")),
            Err(e) => discovery.findings.push(finding("source_missing", path, format!("Cannot access selected source: {e}"))),
        }
    }
    let mut sources = Vec::new();
    let (mut audio, mut video, mut stills) = (0usize, 0usize, 0usize);
    let mut eligible_paths = Vec::new();
    let mut analysis_unreadable = false;
    for path in &discovery.files {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if !assembly_media::is_importable(path) {
            discovery.findings.push(finding("unsupported_media", path, "Choose video, audio or still image media"));
            sources.push(json!({"path":path,"name":name,"status":"unsupported","analysis_eligible":false}));
            continue;
        }
        // The current analysis helper reads only top-level MOV/MP4/WAV in one explicitly chosen
        // folder. Importable images/other codecs/nested files are not evidence it can analyze them.
        let analysis_eligible = analysis_folder.as_deref().is_some_and(|folder| path.parent() == Some(folder))
            && !name.starts_with('.')
            && path.extension().and_then(|ext| ext.to_str()).is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "mov" | "mp4" | "wav"));
        if analysis_folder.is_some() && !analysis_eligible {
            discovery.findings.push(finding(
                "analysis_scope_unsupported",
                path,
                "This source can be imported; current analysis supports only top-level MOV, MP4 and WAV in the chosen folder",
            ));
        }
        match s.media.open_file(&path.to_string_lossy(), &*s.services) {
            Ok(source) => {
                let info = source.info();
                audio += usize::from(info.audio.is_some());
                video += usize::from(info.kind == MediaKind::Movie);
                stills += usize::from(info.kind == MediaKind::Still);
                if analysis_eligible {
                    eligible_paths.push(path.clone());
                }
                sources.push(json!({"path":path,"name":name,"status":"ready","analysis_eligible":analysis_eligible,"bytes":fs::metadata(path).ok().map(|m|m.len()),"info":info}));
            }
            Err(e) => {
                analysis_unreadable |= analysis_eligible;
                discovery.findings.push(finding("media_unreadable", path, format!("Native media reader could not open this file: {e}")));
                sources.push(json!({"path":path,"name":name,"status":"unreadable","analysis_eligible":false}));
            }
        }
    }
    if audio == 0 && video == 0 && stills == 0 {
        discovery.findings.push(json!({"code":"no_media","message":"No readable media found in the selected paths"}));
    } else if audio == 0 {
        discovery.findings.push(json!({"code":"no_audio","message":"No audio stream found; speech analysis needs an audio recording"}));
    }
    if discovery.truncated {
        discovery.findings.push(json!({"code":"discovery_limit","message":"Inspection reached its folder or file limit; select narrower folders or individual files to inspect more"}));
    }
    if analysis_folder.is_none() {
        discovery.findings.push(json!({"code":"analysis_folder_required","message":"Current analysis needs one explicitly selected folder; individual files or multiple folders do not authorize scanning their siblings"}));
    }
    // Do not recommend a helper folder scan if discovery could not inspect its actual scope.
    // In particular the helper follows top-level symlink files, which discovery leaves untouched.
    let uncertain_scope = discovery.findings.iter().any(|f| matches!(f["code"].as_str(), Some("entry_unreadable" | "symlink_skipped")));
    let mut analysis_ready = !eligible_paths.is_empty() && !discovery.truncated && !analysis_unreadable && !uncertain_scope;
    let mut plugins = json!([]);
    if analysis_ready && let Some(folder) = &analysis_folder {
        match super::footage_log::recommend(folder) {
            Ok(recommendation) => {
                plugins = recommendation["recommended_plugins"].clone();
                discovery.findings.extend(recommendation["findings"].as_array().into_iter().flatten().cloned());
            }
            Err(message) => {
                analysis_ready = false;
                discovery.findings.push(finding("analysis_recommendation_failed", folder, message));
            }
        }
    }
    Ok(json!({"project":project(s),"paths":selected,"sources":sources,"findings":discovery.findings,
        "counts":{"audio":audio,"video":video,"stills":stills},"recommended_plugins":plugins,
        "analysis":{"folder":analysis_folder,"ready":analysis_ready,"eligible_paths":eligible_paths},
        "truncated":discovery.truncated,"limits":{"paths":media_import::MAX_FILES,"files":media_import::MAX_FILES,"entries":MAX_ENTRIES,"depth":MAX_DEPTH},
        "analysis_started":false}))
}

fn add(s: &mut Session, p: &Value) -> Result<Value> {
    let selected = paths(p, ADD)?;
    if s.path.as_deref().is_none_or(|path| !Path::new(path).is_absolute()) {
        return Err(bad(ADD, "create or save an episode project before adding sources"));
    }
    // Explicit source selection authorizes these files for this call only. Do not approve their
    // parent folders globally or honor ingest/image-sequence preferences that expand the selection.
    let roots = selected
        .iter()
        .map(|path| {
            let real = fs::canonicalize(path).map_err(|e| bad(ADD, format!("{}: {e}", path.display())))?;
            if !real.is_file() {
                return Err(bad(ADD, "choose individual source files from inspection; folders are not added"));
            }
            Ok(real)
        })
        .collect::<Result<Vec<_>>>()?;
    let files: Vec<_> = roots.iter().map(|path| path.to_string_lossy().into_owned()).collect();
    let done = media_import::import(s, &files, None, &roots)?;
    let imported = done.iter().filter(|file| !file.reused).count();
    // Smart import (Settings > Media > Make proxies on import): new sources that won't play
    // smoothly get a background proxy; it never copies or expands the selection
    let fresh: Vec<assembly_project::ItemId> = done.iter().filter(|file| !file.reused).map(|file| file.item).collect();
    let proxies = crate::proxies::smart_import(s, &fresh).unwrap_or_else(|e| json!({"error": e.to_string()}));
    Ok(json!({"project":project(s),"proxies":proxies,"items":done.iter().map(|file| file.item.0).collect::<Vec<_>>(),
        "sources":done.iter().map(|file|json!({"path":file.path,"item":file.item.0,"reused":file.reused})).collect::<Vec<_>>(),
        "imported":imported,"reused":done.len().saturating_sub(imported),"analysis_started":false}))
}

pub fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: CREATE,
            label: "Create Episode Project",
            menu: &[],
            shortcut: None,
            params: r#"{"name":str,"path":absolute-new-assembly}"#,
            enabled: always,
            run: create,
            journal: true,
        },
        CommandSpec {
            id: INSPECT,
            label: "Inspect Selected Sources",
            menu: &[],
            shortcut: None,
            params: r#"{"paths":[absolute-file-or-folder]} bounded read-only inspection; no analysis"#,
            enabled: always,
            run: inspect,
            journal: false,
        },
        CommandSpec {
            id: ADD,
            label: "Add Selected Episode Sources",
            menu: &[],
            shortcut: None,
            params: r#"{"paths":[absolute-file]} explicit reference-only import into the saved current project; no analysis"#,
            enabled: always,
            run: add,
            journal: true,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            Self(crate::media_test_util::tmp_dir("project-intake").canonicalize().unwrap())
        }
        fn path(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
        fn wav(&self, name: &str) -> PathBuf {
            let path = self.path(name);
            fs::write(&path, assembly_media::wav::write_wav16(&[0.0; 480], 1, 48_000)).unwrap();
            path
        }
        fn create(&self, s: &mut Session, name: &str) -> Value {
            create(s, &json!({"name":name,"path":self.path(&format!("{name}.assembly"))})).unwrap()
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn fresh_project_has_no_previous_episode_media_history_or_decisions() {
        let temp = Temp::new();
        let mut s = Session::default();
        let source = temp.wav("one.wav");
        let first = temp.create(&mut s, "Episode one");
        add(&mut s, &json!({"paths":[source]})).unwrap();
        s.execute("file.save", json!({})).unwrap();
        assert_eq!(s.project.items.len(), 1);
        assert!(s.media.open_sources() > 0);
        let second = create(&mut s, &json!({"name":"Explicit episode name","path":temp.path("two.assembly")})).unwrap();
        assert_eq!(s.project.name, "Explicit episode name");
        assert!(s.project.items.is_empty());
        assert!(s.project.root.children.is_empty());
        assert!(s.project.transcripts.is_empty());
        assert!(s.project.podcast_episodes.is_empty());
        assert!(s.history.undo.is_empty());
        assert!(s.state.active_sequence.is_none());
        assert_eq!(s.media.open_sources(), 0);
        assert!(!s.is_dirty());
        assert!(second["project"]["project_epoch"].as_u64().unwrap() > first["project"]["project_epoch"].as_u64().unwrap());
        assert_eq!(second["project"]["session_id"], first["project"]["session_id"]);
        let mut opened = Session::default();
        opened.execute("file.open", json!({"path":temp.path("two.assembly")})).unwrap();
        assert_eq!(*opened.project, *s.project, "ordinary native project roundtrip");
        assert_eq!(fs::read(&source).unwrap(), assembly_media::wav::write_wav16(&[0.0; 480], 1, 48_000));
    }

    #[test]
    fn neighboring_episode_projects_have_separate_conversations_and_offers() {
        let temp = Temp::new();
        let mut s = Session::default();
        temp.create(&mut s, "one");
        let first = super::super::footage_offer::store_path(s.path.as_deref()).unwrap();
        assert_eq!(first, temp.path("one.assembly.appa/assistant/offers.json"));
        fs::create_dir_all(first.parent().unwrap()).unwrap();
        let chat = first.with_file_name("conversation.json");
        fs::write(&first, b"first episode offers").unwrap();
        fs::write(&chat, b"first episode conversation").unwrap();
        temp.create(&mut s, "two");
        let second = super::super::footage_offer::store_path(s.path.as_deref()).unwrap();
        assert_eq!(second, temp.path("two.assembly.appa/assistant/offers.json"));
        assert_ne!(first, second);
        assert!(!second.exists());
        assert!(!second.with_file_name("conversation.json").exists());
        assert_eq!(fs::read(first).unwrap(), b"first episode offers");
        assert_eq!(fs::read(chat).unwrap(), b"first episode conversation");
        assert!(!temp.path("assistant").exists(), "new projects do not populate a shared parent store");
    }

    #[test]
    fn dirty_project_existing_file_and_orphaned_workflow_are_never_replaced() {
        let temp = Temp::new();
        let mut s = Session::default();
        temp.create(&mut s, "one");
        s.execute("file.newBin", json!({"name":"Manual work"})).unwrap();
        let before = s.project.clone();
        let epoch = s.assistant_project_epoch;
        let next = json!({"name":"two","path":temp.path("two.assembly")});
        assert!(create(&mut s, &next).is_err());
        assert!(!temp.path("two.assembly").exists());
        assert_eq!(*s.project, *before);
        assert_eq!(s.assistant_project_epoch, epoch);
        s.execute("file.save", json!({})).unwrap();
        fs::write(temp.path("two.assembly"), b"existing work").unwrap();
        assert!(create(&mut s, &next).is_err());
        assert_eq!(fs::read(temp.path("two.assembly")).unwrap(), b"existing work");
        fs::remove_file(temp.path("two.assembly")).unwrap();
        fs::write(temp.path("two.assembly.fcgraph-workflow.json"), b"previous episode decisions").unwrap();
        assert!(create(&mut s, &next).is_err());
        assert!(!temp.path("two.assembly").exists());
        fs::remove_file(temp.path("two.assembly.fcgraph-workflow.json")).unwrap();
        fs::create_dir(temp.path("two.assembly.appa")).unwrap();
        fs::write(temp.path("two.assembly.appa/previous-chat.json"), b"old episode conversation").unwrap();
        assert!(create(&mut s, &next).is_err());
        assert_eq!(fs::read(temp.path("two.assembly.appa/previous-chat.json")).unwrap(), b"old episode conversation");
        assert_eq!(s.path.as_deref(), Some(temp.path("one.assembly").to_str().unwrap()));
    }

    struct FailingWrites;
    impl crate::Services for FailingWrites {
        fn read_file(&self, path: &str) -> std::io::Result<Vec<u8>> {
            fs::read(path)
        }
        fn write_file(&self, _: &str, _: &[u8]) -> std::io::Result<()> {
            Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "simulated save failure"))
        }
    }

    #[test]
    fn failed_initial_save_leaves_current_project_and_destination_untouched() {
        let temp = Temp::new();
        let mut s = Session::default();
        temp.create(&mut s, "one");
        let before = s.project.clone();
        let epoch = s.assistant_project_epoch;
        s.services = Arc::new(FailingWrites);
        let error = create(&mut s, &json!({"name":"two","path":temp.path("two.assembly")})).unwrap_err().to_string();
        assert!(error.contains("simulated save failure"));
        assert_eq!(*s.project, *before);
        assert_eq!(s.assistant_project_epoch, epoch);
        assert!(!temp.path("two.assembly").exists());
        assert!(fs::read_dir(&temp.0).unwrap().all(|entry| !entry.unwrap().file_name().to_string_lossy().starts_with(".assembly-intake-")));
    }

    struct RacingWrites {
        destination: PathBuf,
    }
    impl crate::Services for RacingWrites {
        fn read_file(&self, path: &str) -> std::io::Result<Vec<u8>> {
            fs::read(path)
        }
        fn write_file(&self, path: &str, bytes: &[u8]) -> std::io::Result<()> {
            fs::write(&self.destination, b"another project's saved file")?;
            assembly_format::atomic_write(Path::new(path), bytes)
        }
    }

    #[test]
    fn publish_race_preserves_other_file_and_cleans_only_our_empty_data_root() {
        let temp = Temp::new();
        let mut s = Session::default();
        temp.create(&mut s, "one");
        let before = s.project.clone();
        let epoch = s.assistant_project_epoch;
        s.services = Arc::new(RacingWrites { destination: temp.path("two.assembly") });
        let error = create(&mut s, &json!({"name":"two","path":temp.path("two.assembly")})).unwrap_err().to_string();
        assert!(error.contains("without overwriting"));
        assert_eq!(fs::read(temp.path("two.assembly")).unwrap(), b"another project's saved file");
        assert!(!temp.path("two.assembly.appa").exists());
        assert_eq!(*s.project, *before);
        assert_eq!(s.assistant_project_epoch, epoch);
    }

    #[test]
    fn pending_media_callbacks_cannot_cross_into_a_fresh_episode() {
        let temp = Temp::new();
        let mut s = Session::default();
        temp.create(&mut s, "one");
        let epoch = s.assistant_project_epoch;
        s.media_jobs.push(crate::proxies::PendingJob {
            job: 1,
            on_done: crate::proxies::OnDone::AttachProxies,
            outputs: Arc::new(std::sync::Mutex::new(Vec::new())),
            items: Vec::new(),
        });
        assert!(create(&mut s, &json!({"name":"two","path":temp.path("two.assembly")})).is_err());
        assert!(!temp.path("two.assembly").exists());
        assert_eq!(s.assistant_project_epoch, epoch);
        assert_eq!(s.media_jobs.len(), 1, "do not discard another episode's pending work");
        s.media_jobs.clear();
        s.export_imports.push((2, "old-episode-output.mov".into()));
        assert!(create(&mut s, &json!({"name":"two","path":temp.path("two.assembly")})).is_err());
        s.export_imports.clear();
        temp.create(&mut s, "two");
    }

    #[test]
    fn inspecting_one_file_never_lists_siblings_or_mutates_the_project() {
        let temp = Temp::new();
        let source = temp.wav("selected.wav");
        temp.wav("sibling.wav");
        let mut s = Session::default();
        let before = s.project.clone();
        let revision = s.revision;
        let result = inspect(&mut s, &json!({"paths":[source.clone(),source]})).unwrap();
        assert_eq!(result["sources"].as_array().unwrap().len(), 1);
        assert_eq!(result["sources"][0]["status"], "ready");
        assert_eq!(result["sources"][0]["info"]["audio"]["sample_rate"], 48_000);
        assert!(result["analysis"]["folder"].is_null(), "a file is not permission to analyze its parent folder");
        assert_eq!(result["analysis"]["ready"], false);
        assert!(result["recommended_plugins"].as_array().unwrap().is_empty());
        assert_eq!(result["analysis_started"], false);
        assert_eq!(*s.project, *before);
        assert_eq!(s.revision, revision);
        assert_eq!(s.media.open_sources(), 0);
        assert!(s.jobs.is_empty());
        assert!(s.media_jobs.is_empty());
    }

    #[test]
    fn folder_inspection_reports_partial_failure_and_actual_analysis_scope() {
        let temp = Temp::new();
        temp.wav("top.wav");
        fs::create_dir(temp.path("nested")).unwrap();
        temp.wav("nested/another.wav");
        fs::write(temp.path("broken.mp4"), b"not a movie").unwrap();
        let mut s = Session::default();
        let result = inspect(&mut s, &json!({"paths":[temp.0]})).unwrap();
        assert_eq!(result["sources"].as_array().unwrap().len(), 3);
        assert_eq!(result["analysis"]["eligible_paths"].as_array().unwrap().len(), 1);
        assert_eq!(result["analysis"]["ready"], false, "the unreadable top-level source needs a correction");
        assert!(result["findings"].as_array().unwrap().iter().any(|f| f["code"] == "media_unreadable"));
        assert!(result["findings"].as_array().unwrap().iter().any(|f| f["code"] == "analysis_scope_unsupported"));
        assert!(s.project.items.is_empty());
        let result = inspect(&mut s, &json!({"paths":[temp.path("missing.wav"),temp.path("top.wav")]})).unwrap();
        assert_eq!(result["sources"].as_array().unwrap().len(), 1);
        assert!(result["findings"].as_array().unwrap().iter().any(|f| f["code"] == "source_missing"));
    }

    #[test]
    fn discovery_caps_files_and_depth_and_never_follows_nested_symlinks() {
        let temp = Temp::new();
        for n in 0..=media_import::MAX_FILES {
            temp.wav(&format!("{n:03}.wav"));
        }
        let mut s = Session::default();
        let result = inspect(&mut s, &json!({"paths":[temp.0]})).unwrap();
        assert_eq!(result["sources"].as_array().unwrap().len(), media_import::MAX_FILES);
        assert_eq!(result["truncated"], true);
        assert_eq!(result["analysis"]["ready"], false);
        let deep = Temp::new();
        let mut directory = deep.0.clone();
        for _ in 0..MAX_DEPTH + 2 {
            directory = directory.join("nested");
            fs::create_dir(&directory).unwrap();
        }
        fs::write(directory.join("too-deep.wav"), assembly_media::wav::write_wav16(&[0.0; 480], 1, 48_000)).unwrap();
        let result = inspect(&mut s, &json!({"paths":[deep.0]})).unwrap();
        assert!(result["sources"].as_array().unwrap().is_empty());
        assert_eq!(result["truncated"], true);
        #[cfg(unix)]
        {
            let linked = Temp::new();
            std::os::unix::fs::symlink(&temp.0, linked.path("outside")).unwrap();
            let result = inspect(&mut s, &json!({"paths":[linked.0]})).unwrap();
            assert!(result["sources"].as_array().unwrap().is_empty());
            assert!(result["findings"].as_array().unwrap().iter().any(|f| f["code"] == "symlink_skipped"));
        }
    }

    #[test]
    fn add_is_atomic_reuses_selected_sources_and_ignores_ingest_preferences() {
        let temp = Temp::new();
        let source = temp.wav("source.wav");
        let original = fs::read(&source).unwrap();
        let mut s = Session::default();
        assert!(add(&mut s, &json!({"paths":[source]})).is_err(), "save a fresh project first");
        temp.create(&mut s, "episode");
        let before = s.project.clone();
        fs::write(temp.path("bad.wav"), b"invalid audio").unwrap();
        assert!(add(&mut s, &json!({"paths":[source,temp.path("bad.wav")]})).is_err());
        assert_eq!(*s.project, *before, "failed batch imports no partial media");
        assert!(add(&mut s, &json!({"paths":[temp.0]})).is_err(), "adding a folder must not discover sources");
        s.prefs.media.import_image_sequences = true;
        Arc::make_mut(&mut s.project).settings.ingest.enabled = true;
        Arc::make_mut(&mut s.project).settings.ingest.action = assembly_project::IngestAction::CopyAndCreateProxies;
        Arc::make_mut(&mut s.project).settings.ingest.destination = Some(temp.path("must-not-copy").to_string_lossy().into_owned());
        let folders = s.prefs.media.approved_import_folders.clone();
        let result = add(&mut s, &json!({"paths":[source.clone(),source.clone()]})).unwrap();
        assert_eq!(result["imported"], 1);
        assert_eq!(result["reused"], 1);
        assert_eq!(s.project.items.len(), 1);
        assert_eq!(result["sources"][0]["item"], result["sources"][1]["item"]);
        let result = add(&mut s, &json!({"paths":[source]})).unwrap();
        assert_eq!(result["imported"], 0);
        assert_eq!(result["reused"], 1);
        assert_eq!(fs::read(&source).unwrap(), original);
        assert!(s.jobs.is_empty());
        assert!(s.media_jobs.is_empty());
        assert!(!temp.path("must-not-copy").exists());
        assert_eq!(s.prefs.media.approved_import_folders, folders);
        s.execute("edit.undo", json!({})).unwrap();
        assert!(s.project.items.is_empty(), "the one source addition is one Undo");
    }

    #[test]
    fn hostile_parameters_fail_without_writes_or_project_changes() {
        let temp = Temp::new();
        let mut s = Session::default();
        let before = s.project.clone();
        for p in [
            Value::Null,
            json!({}),
            json!({"paths":[]}),
            json!({"paths":[false]}),
            json!({"paths":["relative.wav"]}),
            json!({"paths":[temp.path("../escape.wav")]}),
            json!({"paths":[temp.0],"analyze":true}),
            json!({"paths":vec![temp.path("x.wav");media_import::MAX_FILES+1]}),
        ] {
            assert!(inspect(&mut s, &p).is_err(), "{p}");
            assert!(add(&mut s, &p).is_err(), "{p}");
        }
        for p in [
            Value::Null,
            json!({"name":"","path":temp.path("x.assembly")}),
            json!({"name":"x","path":"relative.assembly"}),
            json!({"name":"x","path":temp.path("x.txt")}),
            json!({"name":"x","path":temp.path("x.assembly"),"force":true}),
        ] {
            assert!(create(&mut s, &p).is_err(), "{p}");
        }
        assert_eq!(*s.project, *before);
        assert_eq!(fs::read_dir(&temp.0).unwrap().count(), 0);
    }
}
