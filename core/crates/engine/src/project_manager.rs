//! File ▸ Project Manager…: make a self-contained copy of a project.
//!
//! - **Collect Files and Copy to New Location** copies every media file the chosen sequences use
//!   (optionally their proxies and render previews) into one folder, and writes the project there
//!   with its paths pointing at the copies.
//! - **Consolidate and Transcode** writes only the used part of each clip (plus handles) with a
//!   transcode preset, and re-bases the clips' media time so every edit, keyframe and marker stays
//!   where it was.
//!
//! Both can exclude unused clips. A dry run reports the disk space before and after. The copy
//! runs as a background job; the project file is written last, with the outputs' fingerprints.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::Ordering;

use assembly_media::MediaKind;
use assembly_project::{ItemId, ItemKind, MediaRef, Project};
use assembly_time::{Tick, TimeRange};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, bad, bool_p, str_p, u64_p};
use crate::proxies::{Preset, preset, unique_path};
use crate::{EngineError, Result, Session};

/// Media time used per item (min, max) across the sequences, following nested sequences.
pub fn used_ranges(p: &Project, seqs: &[ItemId]) -> (BTreeMap<ItemId, (Tick, Tick)>, BTreeSet<ItemId>) {
    let mut ranges: BTreeMap<ItemId, (Tick, Tick)> = BTreeMap::new();
    let mut used: BTreeSet<ItemId> = BTreeSet::new();
    let mut stack: Vec<ItemId> = seqs.to_vec();
    while let Some(sid) = stack.pop() {
        if !used.insert(sid) {
            continue;
        }
        let Some(seq) = p.sequence(sid) else { continue };
        for ti in seq
            .all_tracks()
            .flat_map(|track| &track.items)
            .chain(seq.caption_tracks.iter().flat_map(|track| &track.captions).flat_map(|caption| &caption.media))
        {
            let mut target = ti.item;
            match p.item(ti.item).map(|i| &i.kind) {
                Some(ItemKind::Sequence(_)) => {
                    stack.push(ti.item);
                    continue;
                }
                Some(ItemKind::Subclip { parent, .. }) => {
                    used.insert(ti.item);
                    target = *parent;
                }
                Some(_) => {}
                None => continue,
            }
            used.insert(target);
            let a = ti.source_time_at(ti.start);
            let b = ti.source_time_at(ti.end() - Tick(1));
            let (lo, hi) = (a.min(b), a.max(b) + Tick(1));
            // GFX-056: a graphic's media layers play its media time
            for target in std::iter::once(target).chain(assembly_project::graphic::media_items(&ti.effects)) {
                used.insert(target);
                let e = ranges.entry(target).or_insert((lo, hi));
                e.0 = e.0.min(lo);
                e.1 = e.1.max(hi);
            }
        }
    }
    (ranges, used)
}

struct Work {
    item: ItemId,
    src_path: String,
    out: String,
    frames: Vec<String>,
    /// Consolidate: the media range to write; None = copy the file.
    range: Option<TimeRange>,
    proxy: Option<(String, String)>,
}

const COLLECTED_MEDIA: &str = "native-collected-media.json";

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct CollectedMedia {
    items: Vec<ItemId>,
    expected: String,
    relative: String,
    identity: assembly_project::MediaIdentity,
}

fn valid_entry(entry: &CollectedMedia) -> bool {
    let relative = Path::new(&entry.relative);
    !entry.relative.is_empty()
        && relative.components().all(|part| matches!(part, std::path::Component::Normal(_)))
        && Path::new(&entry.expected).is_absolute()
        && Path::new(&entry.expected).ends_with(relative)
}

fn collected(record: &assembly_project::PodcastEpisode) -> BTreeMap<String, CollectedMedia> {
    record.documents.get(COLLECTED_MEDIA).and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or_default()
}

/// Resolve a validated provenance path through its collected item. A manual relink wins.
pub fn collected_asset(project: &Project, package: &str, source: &str) -> Option<String> {
    for record in project.podcast_episodes.values().filter(|record| record.package_path == package) {
        if !Path::new(source).is_absolute() {
            continue;
        }
        let entries = collected(record);
        let Some(entry) = entries.get(source).filter(|entry| valid_entry(entry)) else { continue };
        let paths: Vec<_> = entry
            .items
            .iter()
            .filter_map(|id| match project.item(*id).and_then(|item| item.as_media()).map(|media| &media.media) {
                Some(MediaRef::File { path }) => Some(path),
                _ => None,
            })
            .collect();
        // A relink of any duplicate takes precedence over unchanged collection paths.
        if let Some(path) = paths.iter().find(|path| path.as_str() != entry.expected).or_else(|| paths.first()) {
            return Some((*path).clone());
        }
    }
    None
}

/// Only fingerprinted, explicitly collected files may follow a relocated project.
pub(crate) fn restore_collected(project: &mut Project, project_path: &str, services: &dyn crate::Services) -> Result<()> {
    let Some(folder) = Path::new(project_path).parent() else { return Ok(()) };
    let entries: Vec<_> = project.podcast_episodes.values().flat_map(|record| collected(record).into_values()).collect();
    let mut moved = BTreeMap::new();
    let mut moved_items = BTreeMap::new();
    for entry in entries {
        let relative = Path::new(&entry.relative);
        if !valid_entry(&entry) {
            continue;
        }
        for item in &entry.items {
            let Some(media) = project.item_mut(*item).and_then(|item| item.as_media_mut()) else { continue };
            if media.media != (MediaRef::File { path: entry.expected.clone() })
                || media.identity != Some(entry.identity)
                || services.file_size(&entry.expected).is_ok()
            {
                continue;
            }
            let candidate = folder.join(relative).to_string_lossy().into_owned();
            if crate::relink::identity_of(services, &candidate).ok() != Some(entry.identity) {
                continue;
            }
            media.media = MediaRef::File { path: candidate.clone() };
            moved.insert(entry.expected.clone(), candidate.clone());
            moved_items.insert(item.0, (entry.expected.clone(), candidate));
        }
    }
    for record in project.podcast_episodes.values_mut() {
        if let Some(path) = moved.get(&record.media_path) {
            record.media_path = path.clone();
        }
        let mut entries = collected(record);
        for entry in entries.values_mut() {
            if let Some(path) = moved.get(&entry.expected) {
                entry.expected = path.clone();
            }
        }
        if !entries.is_empty() {
            let serialized = serde_json::to_string(&entries).map_err(|e| EngineError::Other(format!("Restore collected media metadata: {e}")))?;
            record.documents.insert(COLLECTED_MEDIA.into(), serialized.into());
        }
        if let Some(raw) = record.documents.get("native-panel-media.json")
            && let Ok(mut receipts) = serde_json::from_str::<Value>(raw)
        {
            for asset in
                receipts.as_object_mut().into_iter().flat_map(|groups| groups.values_mut()).flat_map(|group| group.as_array_mut().into_iter().flatten())
            {
                let item = asset.get("rasterItem").or_else(|| asset.get("item")).and_then(Value::as_u64);
                if let Some((from, to)) = item.and_then(|item| moved_items.get(&item))
                    && asset["assetPath"].as_str() == Some(from.as_str())
                {
                    asset["assetPath"] = json!(to);
                }
            }
            record.documents.insert("native-panel-media.json".into(), receipts.to_string().into());
        }
    }
    Ok(())
}

/// Plan, estimate and (unless `dryRun`) run the Project Manager.
pub fn run(s: &mut Session, p: &Value) -> Result<Value> {
    let dest = str_p(p, "destination").ok_or_else(|| bad("file.projectManager", "need `destination`"))?.to_string();
    let consolidate = match str_p(p, "mode").unwrap_or("collect") {
        "collect" => false,
        "consolidate" | "transcode" => true,
        m => return Err(bad("file.projectManager", format!("unknown mode `{m}` (collect | consolidate)"))),
    };
    let exclude_unused = bool_p(p, "excludeUnused").unwrap_or(true);
    let handles = u64_p(p, "handles").unwrap_or(30) as i64;
    let include_proxies = bool_p(p, "includeProxies").unwrap_or(!consolidate) && !consolidate;
    let include_previews = bool_p(p, "includePreviews").unwrap_or(false);
    let rename_to_clips = bool_p(p, "renameToClipNames").unwrap_or(false);
    // Convert Image Sequences to Clips (consolidate only): a used image sequence is transcoded
    // into one movie file like any other clip instead of having its frames copied
    let convert_sequences = consolidate && bool_p(p, "convertImageSequences").unwrap_or(false);
    let pr: &'static Preset =
        preset(str_p(p, "preset").unwrap_or(crate::proxies::DEFAULT_TRANSCODE_PRESET)).ok_or_else(|| bad("file.projectManager", "unknown preset"))?;
    let seqs: Vec<ItemId> = match p.get("sequences").and_then(Value::as_array) {
        Some(a) => a.iter().filter_map(Value::as_u64).map(ItemId).collect(),
        None => s.project.sequences().map(|i| i.id).collect(),
    };
    if seqs.iter().any(|q| s.project.sequence(*q).is_none()) {
        return Err(bad("file.projectManager", "`sequences` must list sequence ids"));
    }
    let (ranges, used) = used_ranges(&s.project, &seqs);
    let name = str_p(p, "projectName")
        .map(str::to_string)
        .or_else(|| s.path.as_deref().and_then(|x| Path::new(x).file_stem()).map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_else(|| s.project.name.clone());
    if name.is_empty()
        || name.contains('/')
        || name.contains('\\')
        || !matches!(Path::new(&name).components().next(), Some(Component::Normal(_)))
        || Path::new(&name).components().count() != 1
    {
        return Err(bad("file.projectManager", "`projectName` must be a single file name"));
    }
    let dest_dir = PathBuf::from(&dest);
    let dest_dir = if dest_dir.is_absolute() { dest_dir } else { std::env::current_dir().map_err(|e| EngineError::Other(e.to_string()))?.join(dest_dir) };
    let project_path = dest_dir.join(format!("{name}.assembly")).to_string_lossy().into_owned();
    let prev_dst = crate::previews::dir_for_project(&project_path);

    // ---- the new project
    let mut proj = (*s.project).clone();
    // Applied raster recipes retain image inputs needed to regenerate their flattened media.
    let mut recipe_images = BTreeSet::new();
    if !consolidate {
        for (id, record) in &proj.podcast_episodes {
            if !used.contains(id) {
                continue;
            }
            let mut files = Vec::new();
            if let Some(raw) = record.documents.get("premiere-overrides.json") {
                let overrides: Value = serde_json::from_str(raw).map_err(|e| bad("file.projectManager", e.to_string()))?;
                if let Some(file) = overrides["sidebarStyle"]["frameLogoPath"].as_str().filter(|file| !file.trim().is_empty()) {
                    files.push(file.to_owned());
                }
            }
            if let Some(raw) = record.documents.get("native-panel-media.json") {
                let receipts: Value = serde_json::from_str(raw).map_err(|e| bad("file.projectManager", e.to_string()))?;
                for receipt in receipts["broll"].as_array().into_iter().flatten() {
                    if !receipt["item"].as_u64().is_some_and(|id| used.contains(&ItemId(id))) {
                        continue;
                    }
                    if let Some(file) = receipt["recipe"]["hostImage"]["asset"].as_str().filter(|file| !file.trim().is_empty()) {
                        let suffix = Path::new(file).extension().and_then(|v| v.to_str()).unwrap_or("").to_ascii_lowercase();
                        if !matches!(suffix.as_str(), "png" | "jpg" | "jpeg" | "webp" | "svg") {
                            return Err(bad("file.projectManager", "applied host image must be a PNG, JPEG, WebP or SVG"));
                        }
                        files.push(file.to_owned());
                    }
                }
            }
            for file in files {
                let path = if Path::new(&file).is_absolute() { file } else { crate::podcast_sources::relative(&record.package_path, &file)? };
                recipe_images.insert(collected_asset(&proj, &record.package_path, &path).unwrap_or(path));
            }
        }
    }
    if exclude_unused {
        let keep: BTreeSet<ItemId> = proj
            .items
            .values()
            .filter(|i| {
                used.contains(&i.id)
                    || i.as_media().is_some_and(|media| matches!(&media.media, MediaRef::File { path } if recipe_images.contains(path)))
                    || matches!(i.kind, ItemKind::Graphic { .. })
                    || (!matches!(i.kind, ItemKind::Media(_) | ItemKind::Subclip { .. } | ItemKind::Sequence(_)))
            })
            .map(|i| i.id)
            .collect();
        let drop: Vec<ItemId> = proj.items.keys().filter(|i| !keep.contains(i)).copied().collect();
        for i in drop {
            proj.items.remove(&i);
            proj.podcast_graphics.remove(&i);
            proj.podcast_episodes.remove(&i);
            proj.root.remove_item(i);
        }
    }
    // Censor recipes are immutable provenance; keep their referenced sounds available
    // even when the editor has not applied them to a timeline yet.
    if !consolidate {
        let mut sounds = BTreeSet::new();
        for record in proj.podcast_episodes.values() {
            let Some(raw) = record.documents.get("premiere-overrides.json") else { continue };
            let overrides: Value = serde_json::from_str(raw).map_err(|e| bad("file.projectManager", e.to_string()))?;
            for file in overrides["censorAssets"]
                .as_object()
                .into_iter()
                .flat_map(|assets| assets.values())
                .filter_map(Value::as_str)
                .chain(overrides["censorCustomPath"].as_str())
                .filter(|file| !file.trim().is_empty())
            {
                let path = if Path::new(file).is_absolute() { file.to_owned() } else { crate::podcast_sources::relative(&record.package_path, file)? };
                sounds.insert(collected_asset(&proj, &record.package_path, &path).unwrap_or(path));
            }
        }
        for path in sounds {
            if proj
                .items
                .values()
                .any(|item| item.as_media().is_some_and(|media| matches!(&media.media, MediaRef::File { path: existing } if existing == &path)))
            {
                continue;
            }
            let source = s.media.open_file(&path, &*s.services)?;
            if source.info().audio.is_none() {
                return Err(bad("file.projectManager", "censor asset has no audio"));
            }
            proj.add_item(
                "Collected censor sound",
                assembly_project::Label::Blue,
                ItemKind::Media(assembly_project::MediaClip {
                    media: MediaRef::File { path },
                    info: source.info().clone(),
                    interpret: Default::default(),
                    mark_in: None,
                    mark_out: None,
                    markers: Vec::new(),
                    offline: false,
                    proxy: None,
                    identity: None,
                }),
                None,
            );
        }
    }
    for path in recipe_images {
        if proj.items.values().any(|item| item.as_media().is_some_and(|media| matches!(&media.media, MediaRef::File { path: existing } if existing == &path))) {
            continue;
        }
        let source = s.media.open_file(&path, &*s.services)?;
        if source.info().kind != MediaKind::Still {
            return Err(bad("file.projectManager", "recipe input must be an image"));
        }
        proj.add_item(
            "Collected recipe image",
            assembly_project::Label::Blue,
            ItemKind::Media(assembly_project::MediaClip {
                media: MediaRef::File { path },
                info: source.info().clone(),
                interpret: Default::default(),
                mark_in: None,
                mark_out: None,
                markers: Vec::new(),
                offline: false,
                proxy: None,
                identity: None,
            }),
            None,
        );
    }
    // ---- work list and estimate
    let mut work = Vec::new();
    let mut taken: Vec<String> = Vec::new();
    let mut sequence_dirs = BTreeSet::new();
    let mut collected_paths: BTreeMap<String, String> = BTreeMap::new();
    let mut original_bytes = 0u64;
    let mut result_bytes = 0u64;
    let fd_handles = |rate: assembly_time::FrameRate| Tick(rate.frame_duration().0 * handles);
    let ids: Vec<ItemId> = proj.items.keys().copied().collect();
    for id in ids {
        let Some(m) = proj.item(id).and_then(|i| i.as_media()).cloned() else { continue };
        let MediaRef::File { path } = &m.media else { continue };
        let frames: Vec<String> = if m.info.kind == MediaKind::ImageSequence {
            crate::media_pool::image_sequence_frames(path, &*s.services).map_err(|e| bad("file.projectManager", e.to_string()))?.into_iter().flatten().collect()
        } else {
            Vec::new()
        };
        let size =
            if frames.is_empty() { s.services.file_size(path).unwrap_or(0) } else { frames.iter().map(|frame| s.services.file_size(frame).unwrap_or(0)).sum() };
        let reused = if consolidate { None } else { collected_paths.get(path).cloned() };
        if reused.is_none() {
            original_bytes += size;
        }
        let file = Path::new(path);
        let ext = file.extension().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let mut stem = file.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| format!("media-{}", id.0));
        let transcode = consolidate
            && (matches!(m.info.kind, MediaKind::Movie | MediaKind::AudioOnly) || convert_sequences && !frames.is_empty())
            && ranges.contains_key(&id);
        // Rename Media Files to Match Clip Names (copied image sequences keep their numbered frames)
        if rename_to_clips
            && (frames.is_empty() || transcode)
            && let Some(it) = proj.item(id)
        {
            let clip: String = it.name.chars().map(|c| if c.is_alphanumeric() || " -_().".contains(c) { c } else { '_' }).collect();
            let clip = clip.trim().trim_start_matches('.');
            // a clip still named after its file ("Interview.mov") gets one extension, not two
            let clip = clip.strip_suffix(&format!(".{ext}")).unwrap_or(clip);
            if !clip.is_empty() {
                stem = clip.to_string();
            }
        }
        let (out, range) = if let Some(out) = &reused {
            (out.clone(), None)
        } else if transcode {
            let rate = m.frame_rate();
            let (lo, hi) = ranges[&id];
            let a = rate.snap((lo - fd_handles(rate)).max(Tick::ZERO));
            let b = (rate.snap(hi + fd_handles(rate) + rate.frame_duration() - Tick(1))).min(m.info.duration).max(a + rate.frame_duration());
            let ext = if m.info.video.is_some() { pr.extension } else { "wav" };
            let out = unique_path(&dest_dir, &stem, "", ext, &taken).to_string_lossy().into_owned();
            result_bytes += estimate_bytes(&m, b - a, pr);
            (out, Some(TimeRange::from_bounds(a, b)))
        } else {
            result_bytes += size;
            let out = if frames.is_empty() {
                unique_path(&dest_dir, &stem, "", &ext, &taken)
            } else {
                let mut n = 1u64;
                let folder = loop {
                    let name = if n == 1 { format!("sequence-{}", id.0) } else { format!("sequence-{} {n}", id.0) };
                    let folder = dest_dir.join(name);
                    let occupied = match std::fs::symlink_metadata(&folder) {
                        Ok(_) => true,
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
                        Err(e) => return Err(bad("file.projectManager", format!("{}: {e}", folder.display()))),
                    };
                    if !occupied && sequence_dirs.insert(folder.clone()) {
                        break folder;
                    }
                    n = n.checked_add(1).ok_or_else(|| bad("file.projectManager", "too many sequence folders"))?;
                };
                folder.join(file.file_name().unwrap_or_default())
            };
            (out.to_string_lossy().into_owned(), None)
        };
        if reused.is_none() {
            taken.push(out.clone());
            if !consolidate {
                collected_paths.insert(path.clone(), out.clone());
            }
        }
        let proxy = match (&m.proxy, include_proxies) {
            (Some(MediaRef::File { path: pp }), true) if s.services.file_size(pp).is_ok() => {
                let pf = Path::new(pp);
                let ps = pf.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let pe = pf.extension().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let o = unique_path(&dest_dir.join("Proxies"), &ps, "", &pe, &taken).to_string_lossy().into_owned();
                taken.push(o.clone());
                let b = s.services.file_size(pp).unwrap_or(0);
                original_bytes += b;
                result_bytes += b;
                Some((pp.clone(), o))
            }
            _ => None,
        };
        work.push(Work { item: id, src_path: path.clone(), out, frames, range, proxy });
    }
    let previews = s.path.as_deref().map(crate::previews::dir_for_project).filter(|d| include_previews && d.is_dir());
    if let Some(source) = &previews {
        let overlaps = destination_within(source, &dest_dir)
            .and_then(|inside| if inside { Ok(true) } else { destination_within(source, &prev_dst) })
            .map_err(|e| EngineError::Other(format!("checking preview destination: {e}")))?;
        if overlaps {
            return Err(bad("file.projectManager", "destination must be outside the source previews"));
        }
    }
    if let Some(d) = &previews {
        let b = dir_size(d);
        original_bytes += b;
        result_bytes += b;
    }
    let files: Vec<Value> = work
        .iter()
        .map(|w| json!({"item": w.item.0, "from": w.src_path, "to": w.out, "frames": w.frames.len(), "trim": w.range.map(|r| json!({"start": r.start.0, "end": r.end().0}))}))
        .collect();
    let summary = json!({
        "project": project_path,
        "mode": if consolidate { "consolidate" } else { "collect" },
        "originalBytes": original_bytes,
        "resultBytes": result_bytes,
        "files": files,
        "excluded": s.project.items.keys().filter(|id| !proj.items.contains_key(id)).count(),
    });
    if bool_p(p, "dryRun").unwrap_or(false) {
        return Ok(summary);
    }
    if Path::new(&project_path).exists() && !bool_p(p, "overwrite").unwrap_or(false) {
        return Err(EngineError::Other(format!("{project_path} already exists")));
    }
    std::fs::create_dir_all(&dest_dir).map_err(|e| EngineError::Other(format!("{dest}: {e}")))?;

    // ---- the job
    // in the background, from media of its own (docs/perf-lanes/decoders.md)
    let media = s.job_media(bool_p(p, "wait").unwrap_or(false));
    let sources: BTreeMap<ItemId, assembly_media::SharedSource> =
        work.iter().filter(|w| w.range.is_some()).filter_map(|w| media.full_res_source(&s.project, w.item, &*s.services).map(|src| (w.item, src))).collect();
    if let Some(w) = work.iter().find(|w| w.range.is_some() && s.media.offline_status(w.item).is_some()) {
        return Err(EngineError::Other(format!("{} is offline; link it before consolidating", w.src_path)));
    }
    let total: u64 = work
        .iter()
        .map(|w| w.range.map_or(1, |r| proj.item(w.item).and_then(|i| i.as_media()).map_or(1, |m| crate::proxies::frame_count(m, Some(r)))))
        .sum::<u64>()
        + 1;
    let id = s.jobs.iter().map(|j| j.id).max().unwrap_or(0) + 1;
    let job = crate::Job { id, label: format!("Project Manager: {name}"), progress: Default::default(), result: Default::default() };
    job.progress.total.store(total, Ordering::Relaxed);
    let (prog, res) = (job.progress.clone(), job.result.clone());
    let services = s.services.clone();
    let run = move || {
        let t0 = std::time::Instant::now();
        let r = execute(proj, work, sources, previews.map(|d| (d, prev_dst)), &project_path, pr, &prog, &*services);
        let secs = t0.elapsed().as_secs_f64();
        let r = r.map(|bytes| assembly_export::Report {
            renderer: String::new(),
            decode_ahead: None,
            path: project_path.clone(),
            frames: prog.done.load(Ordering::Relaxed),
            seconds: secs,
            bytes,
            render_fps: 0.0,
            extra_files: Vec::new(),
        });
        if let Err(e) = &r {
            *prog.error.lock().unwrap_or_else(|x| x.into_inner()) = Some(e.clone());
        }
        *prog.status.lock().unwrap_or_else(|e| e.into_inner()) = match &r {
            Ok(_) => format!("Done in {secs:.1}s"),
            Err(e) => e.clone(),
        };
        prog.finished.store(true, Ordering::Relaxed);
        *res.lock().unwrap_or_else(|x| x.into_inner()) = Some(r);
    };
    let run = crate::export_tools::guard_job(job.progress.clone(), job.result.clone(), run);
    s.jobs.push(job);
    if bool_p(p, "wait").unwrap_or(false) || cfg!(target_arch = "wasm32") {
        run();
    } else {
        std::thread::Builder::new().name("assembly-project-manager".into()).spawn(run).map_err(|e| EngineError::Other(e.to_string()))?;
    }
    let mut out = summary;
    out["job"] = json!(id);
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn execute(
    mut proj: Project,
    work: Vec<Work>,
    sources: BTreeMap<ItemId, assembly_media::SharedSource>,
    previews: Option<(PathBuf, PathBuf)>,
    project_path: &str,
    pr: &Preset,
    prog: &assembly_export::Progress,
    services: &dyn crate::Services,
) -> std::result::Result<u64, String> {
    let mut bytes = 0;
    let mut copied = BTreeSet::new();
    let openers = crate::media_pool::default_openers();
    for w in &work {
        if prog.cancel.load(Ordering::Relaxed) {
            return Err("cancelled".into());
        }
        *prog.status.lock().unwrap_or_else(|e| e.into_inner()) = format!("{}", Path::new(&w.out).file_name().map(|n| n.to_string_lossy()).unwrap_or_default());
        if let Some(d) = Path::new(&w.out).parent().filter(|_| w.frames.is_empty()) {
            std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
        }
        match w.range {
            None => {
                if copied.insert(w.out.clone()) {
                    if w.frames.is_empty() {
                        bytes += std::fs::copy(&w.src_path, &w.out).map_err(|e| format!("copying {}: {e}", w.src_path))?;
                    } else {
                        let folder = Path::new(&w.out).parent().ok_or("image sequence destination has no folder")?;
                        if let Some(parent) = folder.parent() {
                            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
                        }
                        std::fs::create_dir(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
                        for frame in &w.frames {
                            let file = Path::new(frame).file_name().ok_or_else(|| format!("image sequence frame has no file name: {frame}"))?;
                            let mut source = std::fs::File::open(frame).map_err(|e| format!("copying {frame}: {e}"))?;
                            let mut target = std::fs::OpenOptions::new()
                                .write(true)
                                .create_new(true)
                                .open(folder.join(file))
                                .map_err(|e| format!("copying {frame}: {e}"))?;
                            bytes += std::io::copy(&mut source, &mut target).map_err(|e| format!("copying {frame}: {e}"))?;
                            target
                                .set_permissions(source.metadata().map_err(|e| format!("copying {frame}: {e}"))?.permissions())
                                .map_err(|e| format!("copying {frame}: {e}"))?;
                        }
                    }
                }
                prog.done.fetch_add(1, Ordering::Relaxed);
            }
            Some(r) => {
                let m = proj.item(w.item).and_then(|i| i.as_media()).cloned().ok_or("item vanished")?;
                let name = proj.item(w.item).map(|i| i.name.clone()).unwrap_or_default();
                let src = sources.get(&w.item).cloned().ok_or_else(|| format!("{name}: no source"))?;
                let rep = crate::proxies::transcode(&m, &name, src, Some(r), &w.out, pr, prog)?;
                bytes += rep.bytes;
                // the clip now starts at the range start: shift its uses, take the new file's info
                proj.shift_media_time(w.item, r.start);
                let b = std::fs::read(&w.out).map_err(|e| format!("{}: {e}", w.out))?;
                let fname = Path::new(&w.out).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let info = assembly_media::open_bytes(&fname, b.into(), &openers).map_err(|e| format!("{}: {e}", w.out))?.info().clone();
                if let Some(mm) = proj.item_mut(w.item).and_then(|i| i.as_media_mut()) {
                    mm.info = info;
                    mm.proxy = None;
                }
            }
        }
        if let Some((from, to)) = &w.proxy {
            bytes += std::fs::create_dir_all(Path::new(to).parent().unwrap_or(Path::new(".")))
                .and_then(|_| std::fs::copy(from, to))
                .map_err(|e| format!("copying {from}: {e}"))?;
        }
        // The collected project keeps episode records for the source and its
        // derived sequences. Their primary clock must follow the copied media.
        // Consolidation changes source coordinates, so a path update alone is
        // insufficient for that mode.
        let episodes: Vec<_> = if w.range.is_none() {
            proj.podcast_episodes
                .iter()
                .filter(|(id, record)| {
                    record.media_path == w.src_path
                        && (record.sources.iter().any(|source| source.item == w.item)
                            || proj.sequence(**id).is_some_and(|q| q.all_tracks().any(|t| t.items.iter().any(|c| c.item == w.item)))
                            || record.source_sequence.is_some_and(|source_id| {
                                proj.sequence(source_id).is_some_and(|q| q.all_tracks().any(|t| t.items.iter().any(|c| c.item == w.item)))
                            }))
                })
                .map(|(id, _)| *id)
                .collect()
        } else {
            Vec::new()
        };
        let identity = crate::relink::identity_of(services, &w.out).ok();
        if w.range.is_none()
            && let Some(identity) = identity
        {
            let folder = Path::new(project_path).parent().ok_or("project has no folder")?;
            let relative = Path::new(&w.out).strip_prefix(folder).map_err(|e| e.to_string())?.to_string_lossy().into_owned();
            for record in proj.podcast_episodes.values_mut() {
                let mut entries = collected(record);
                for entry in entries.values_mut().filter(|entry| entry.items.contains(&w.item)) {
                    entry.expected = w.out.clone();
                    entry.relative = relative.clone();
                    entry.identity = identity;
                }
                let entry = entries.entry(w.src_path.clone()).or_insert_with(|| CollectedMedia {
                    items: Vec::new(),
                    expected: w.out.clone(),
                    relative: relative.clone(),
                    identity,
                });
                if !entry.items.contains(&w.item) {
                    entry.items.push(w.item);
                }
                record.documents.insert(COLLECTED_MEDIA.into(), serde_json::to_string(&entries).map_err(|e| e.to_string())?.into());
            }
        }

        if let Some(mm) = proj.item_mut(w.item).and_then(|i| i.as_media_mut()) {
            mm.media = MediaRef::File { path: w.out.clone() };
            mm.offline = false;
            mm.identity = identity;
            mm.proxy = match (&w.proxy, w.range) {
                (Some((_, to)), None) => Some(MediaRef::File { path: to.clone() }),
                _ => None,
            };
        }
        for id in episodes {
            if let Some(record) = proj.podcast_episodes.get_mut(&id) {
                record.media_path = w.out.clone();
            }
        }
        for record in proj.podcast_episodes.values_mut() {
            let Some(raw) = record.documents.get("native-panel-media.json") else { continue };
            let Ok(mut receipts) = serde_json::from_str::<Value>(raw) else { continue };
            let mut changed = false;
            for asset in
                receipts.as_object_mut().into_iter().flat_map(|groups| groups.values_mut()).flat_map(|group| group.as_array_mut().into_iter().flatten())
            {
                let item = asset.get("rasterItem").or_else(|| asset.get("item")).and_then(Value::as_u64);
                if item == Some(w.item.0) && asset["assetPath"].as_str() == Some(w.src_path.as_str()) {
                    asset["assetPath"] = json!(w.out);
                    changed = true;
                }
            }
            if changed {
                record.documents.insert("native-panel-media.json".into(), receipts.to_string().into());
            }
        }
    }
    if let Some((from, to)) = previews {
        bytes += copy_dir(&from, &to).map_err(|e| format!("copying previews: {e}"))?;
    }
    let data = assembly_format::encode(&proj, false).map_err(|e| format!("{project_path}: {e}"))?;
    assembly_format::atomic_write(Path::new(project_path), &data).map_err(|e| format!("{project_path}: {e}"))?;
    prog.done.fetch_add(1, Ordering::Relaxed);
    Ok(bytes + data.len() as u64)
}

fn estimate_bytes(m: &assembly_project::MediaClip, dur: Tick, pr: &Preset) -> u64 {
    let secs = dur.seconds().max(0.0);
    let audio = m.info.audio.as_ref().map_or(0.0, |a| a.sample_rate as f64 * 2.0 * 2.0 * secs);
    let Some(v) = &m.info.video else { return audio as u64 };
    let fps = v.frame_rate.num as f64 / v.frame_rate.den.max(1) as f64;
    let px = (v.width * v.height) as f64 * (pr.scale * pr.scale) as f64;
    let mbps = match pr.format {
        assembly_export::Format::ProRes => assembly_export::prores_profile(pr.profile).nominal_mbps_1080p30() * px / (1920.0 * 1080.0) * fps / 29.97,
        _ => (px / 200.0).max(800.0) / 1000.0,
    };
    (mbps * 1e6 / 8.0 * secs + audio) as u64
}

fn dir_size(d: &Path) -> u64 {
    std::fs::read_dir(d)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .map(|e| match e.file_type() {
                    Ok(t) if t.is_dir() => dir_size(&e.path()),
                    Ok(t) if t.is_symlink() && std::fs::metadata(e.path()).is_ok_and(|m| m.is_dir()) => 0,
                    _ => std::fs::metadata(e.path()).map_or(0, |m| m.len()),
                })
                .sum()
        })
        .unwrap_or(0)
}

fn destination_within(source: &Path, destination: &Path) -> std::io::Result<bool> {
    let source = std::fs::canonicalize(source)?;
    let mut missing = Vec::new();
    let mut ancestor = destination;
    let mut resolved = loop {
        match std::fs::canonicalize(ancestor) {
            Ok(path) => break path,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let Some(component) = ancestor.components().next_back() else { return Err(e) };
                missing.push(component);
                ancestor = ancestor.parent().ok_or(e)?;
            }
            Err(e) => return Err(e),
        }
    };
    for component in missing.into_iter().rev() {
        match component {
            Component::Normal(name) => resolved.push(name),
            Component::ParentDir => {
                resolved.pop();
            }
            Component::CurDir => {}
            _ => return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid preview destination")),
        }
    }
    Ok(resolved.starts_with(source))
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<u64> {
    std::fs::create_dir_all(to)?;
    let mut n = 0;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let p = e.path();
        let ty = e.file_type()?;
        if ty.is_dir() {
            n += copy_dir(&p, &to.join(e.file_name()))?;
        } else if ty.is_symlink() && std::fs::metadata(&p).is_ok_and(|m| m.is_dir()) {
            continue;
        } else {
            n += std::fs::copy(&p, to.join(e.file_name()))?;
        }
    }
    Ok(n)
}

pub fn commands() -> Vec<CommandSpec> {
    vec![CommandSpec {
        id: "file.projectManager",
        label: "Project Manager…",
        menu: &["File"],
        shortcut: None,
        params: r#"{"destination":str,"mode":"collect|consolidate","sequences":[id]?,"excludeUnused":bool=true,"handles":frames=30,"preset":"prores_lt|prores_hq|h264|…","includeProxies":bool,"includePreviews":bool=false,"renameToClipNames":bool=false,"projectName":str?,"dryRun":bool=false,"overwrite":bool=false,"wait":bool=false}"#,
        enabled: |s| if s.project.sequences().next().is_some() { Ok(()) } else { Err("the project has no sequences".into()) },
        run,
        journal: false,
    }]
}
