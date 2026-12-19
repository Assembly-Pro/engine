//! Interchange documents (CMX 3600 EDL, FCP7 XML, FCPXML, OTIO, AAF, OMF) ↔ the session's project.

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};

use assembly_interchange::{ExportOptions, Format, ImportOptions};
use assembly_media::SharedSource;
use assembly_project::{ItemId, ItemKind, MediaRef, Project};

use crate::{EngineError, Result, Session};

/// The interchange format of a file, if it is one (by content, with the extension as a hint).
pub fn detect(path: &str, bytes: &[u8]) -> Option<Format> {
    let ext = std::path::Path::new(path).extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
    if !matches!(ext.as_deref(), Some("edl" | "xml" | "fcpxml" | "otio" | "aaf" | "omf" | "omfi")) {
        return None;
    }
    assembly_interchange::detect(bytes, ext.as_deref())
}

fn report_json(r: &assembly_interchange::Report) -> Vec<String> {
    r.entries.iter().map(|e| if e.count > 1 { format!("{} (×{})", e.message, e.count) } else { e.message.clone() }).collect()
}

/// Import a document: merge its bins, media and sequences into the project (one undo step), then
/// link each media file that exists on disk. Returns the new sequences.
pub fn import(s: &mut Session, path: &str, bytes: &[u8], format: Format) -> Result<Value> {
    let p = std::path::Path::new(path);
    let opts = ImportOptions {
        base_dir: p.parent().map(|d| d.to_string_lossy().to_string()),
        name: p.file_stem().map(|n| n.to_string_lossy().to_string()),
        ..Default::default()
    };
    let (fragment, report) = match format {
        // AAF / OMF may embed audio: write it next to the document (the media items point there)
        Format::Aaf | Format::Omf => {
            let r = if format == Format::Aaf { assembly_interchange::aaf::import(bytes, &opts) } else { assembly_interchange::omf::import(bytes, &opts) };
            let (fragment, extracted, report) = r.map_err(|e| EngineError::Other(format!("{path}: {e}")))?;
            for m in extracted {
                if let Some(dir) = std::path::Path::new(&m.path).parent().filter(|_| !s.services.export_in_memory()) {
                    let _ = std::fs::create_dir_all(dir);
                }
                s.services.write_file(&m.path, &m.wav).map_err(|e| EngineError::Other(format!("{}: {e}", m.path)))?;
            }
            (fragment, report)
        }
        _ => assembly_interchange::import_with(bytes, format, &opts).map_err(|e| EngineError::Other(format!("{path}: {e}")))?,
    };
    let before: HashSet<ItemId> = s.project.items.keys().copied().collect();
    // Open each file the document links like File > Import does (streamed: only the container
    // index is read, never the whole file), before the merge so clips resolve against it.
    let mut sources: HashMap<String, SharedSource> = HashMap::new();
    for it in fragment.project.items.values() {
        if let ItemKind::Media(m) = &it.kind
            && let MediaRef::File { path } = &m.media
            && !sources.contains_key(path)
            && let Ok(src) = s.media.open_file(path, &*s.services)
        {
            sources.insert(path.clone(), src);
        }
    }
    let name = opts.name.clone().unwrap_or_else(|| format.name().to_string());
    let seqs = s.edit(&format!("Import {name}"), |proj, _| {
        let seqs = assembly_interchange::merge_into(proj, fragment, None);
        resolve_auto_points(proj, &before, &sources);
        Ok(seqs)
    })?;
    // Link media: probe each new file-backed item that exists.
    let new_media: Vec<(ItemId, String)> = s
        .project
        .items
        .values()
        .filter(|i| !before.contains(&i.id))
        .filter_map(|i| match &i.kind {
            ItemKind::Media(m) => match &m.media {
                MediaRef::File { path } => Some((i.id, path.clone())),
                _ => None,
            },
            _ => None,
        })
        .collect();
    let mut linked = 0;
    let mut offline = Vec::new();
    for (id, mpath) in new_media {
        match sources.get(&mpath).cloned() {
            Some(src) => {
                let info = src.info().clone();
                let identity = crate::relink::identity_of(&*s.services, &mpath).ok();
                let rebase = (format == Format::Edl).then_some(info.start_timecode).flatten();
                s.edit("Link Media", |proj, _| {
                    if let Some(item) = proj.items.get_mut(&id)
                        && let ItemKind::Media(m) = &mut item.kind
                    {
                        let rate = info.video.as_ref().map(|v| v.frame_rate);
                        m.info = info.clone();
                        m.offline = false;
                        m.identity = identity;
                        if let (Some(tc), Some(rate)) = (rebase, rate) {
                            assembly_interchange::rebase_source_timecode(proj, id, tc, rate);
                        }
                    }
                    Ok(())
                })?;
                s.media.insert_file(id, &mpath, src);
                linked += 1;
            }
            None => offline.push(mpath),
        }
    }
    if let Some(&first) = seqs.first() {
        s.state.active_sequence = Some(first);
        if !s.state.open_sequences.contains(&first) {
            s.state.open_sequences.push(first);
        }
    }
    Ok(json!({
        "format": format.name(),
        "sequences": seqs.iter().map(|i| i.0).collect::<Vec<_>>(),
        "linkedMedia": linked,
        "offlineMedia": offline,
        "report": report_json(&report),
    }))
}

/// Fill the "auto" (NaN) points of the new sequences' video clips the way a native edit does
/// (frame centre; anchor at the source centre): the project file cannot store NaN.
fn resolve_auto_points(proj: &mut Project, before: &HashSet<ItemId>, sources: &HashMap<String, SharedSource>) {
    let size_of = |id: ItemId| -> Option<(u32, u32)> {
        match &proj.item(id)?.kind {
            ItemKind::Media(m) => {
                let linked = match &m.media {
                    MediaRef::File { path } => sources.get(path).map(|src| src.info().video.clone()),
                    _ => None,
                };
                linked.unwrap_or_else(|| m.info.video.clone()).map(|v| (v.width, v.height))
            }
            ItemKind::Sequence(q) => Some((q.settings.width, q.settings.height)),
            ItemKind::AdjustmentLayer { width, height, .. } => Some((*width, *height)),
            _ => None,
        }
    };
    let mut sizes: HashMap<ItemId, (u32, u32)> = HashMap::new();
    let mut seqs = Vec::new();
    for it in proj.items.values().filter(|i| !before.contains(&i.id)) {
        if let Some(q) = it.as_sequence() {
            seqs.push(it.id);
            for ti in q.video_tracks.iter().flat_map(|t| &t.items) {
                if let Some(sz) = size_of(ti.item) {
                    sizes.insert(ti.item, sz);
                }
            }
        }
    }
    for id in seqs {
        let Some(q) = proj.sequence_mut(id) else { continue };
        let frame = (q.settings.width, q.settings.height);
        for ti in q.video_tracks.iter_mut().flat_map(|t| &mut t.items) {
            let src = sizes.get(&ti.item).copied().unwrap_or(frame);
            for e in &mut ti.effects {
                assembly_project::resolve_auto_points(e, frame, src);
            }
        }
    }
}

/// `file.exportInterchange {format: "edl"|"xml"|"fcpxml"|"otio", path, sequence?}`
pub fn export(s: &mut Session, p: &Value) -> Result<Value> {
    let format = match p.get("format").and_then(Value::as_str).unwrap_or("xml") {
        "edl" => Format::Edl,
        "fcpxml" => Format::Fcpxml,
        "otio" => Format::Otio,
        "aaf" => Format::Aaf,
        "omf" => Format::Omf,
        _ => Format::Fcp7Xml,
    };
    let path = p.get("path").and_then(Value::as_str).ok_or_else(|| EngineError::Other("need `path`".into()))?.to_string();
    let seq = p.get("sequence").and_then(Value::as_u64).map(ItemId).or(s.state.active_sequence).ok_or(EngineError::NoSequence)?;
    let mut opts = ExportOptions {
        relative_to: std::path::Path::new(&path).parent().map(|d| d.to_string_lossy().to_string()),
        name: p.get("title").and_then(Value::as_str).filter(|t| !t.is_empty()).map(str::to_string).or_else(|| s.project.item(seq).map(|i| i.name.clone())),
        ..Default::default()
    };
    // EDL settings (File ▸ Export ▸ EDL… dialog); absent keys keep the defaults.
    let e = &mut opts.edl;
    if let Some(v) = p.get("videoTrack") {
        e.video_track = v.as_u64().and_then(|t| usize::try_from(t).ok());
    }
    if let Some(a) = p.get("audioTracks").and_then(Value::as_array) {
        e.audio_tracks = a.iter().filter_map(|t| t.as_u64().and_then(|t| usize::try_from(t).ok())).take(4).collect();
    }
    match p.get("reelMode").and_then(Value::as_str) {
        Some("clipName") => e.reel_mode = assembly_interchange::ReelMode::ClipName,
        Some("ax") => e.reel_mode = assembly_interchange::ReelMode::Ax,
        Some("fileName") => e.reel_mode = assembly_interchange::ReelMode::FileName,
        _ => {}
    }
    if let Some(n) = p.get("reelLen").and_then(Value::as_u64) {
        e.reel_len = if n > 8 { 32 } else { 8 };
    }
    match p.get("audioProcessing").and_then(Value::as_str) {
        Some("separately") => e.audio_processing = assembly_interchange::AudioProcessing::Separately,
        Some("atEnd") => e.audio_processing = assembly_interchange::AudioProcessing::AtEnd,
        Some("followsVideo") => e.audio_processing = assembly_interchange::AudioProcessing::FollowsVideo,
        _ => {}
    }
    for (k, f) in [
        ("clipNames", &mut e.clip_names),
        ("sourceFiles", &mut e.source_files),
        ("effectNames", &mut e.effect_names),
        ("videoLevels", &mut e.video_levels),
        ("audioLevels", &mut e.audio_levels),
    ] {
        if let Some(b) = p.get(k).and_then(Value::as_bool) {
            *f = b;
        }
    }
    // Start Timecode: "01:00:00:00" (the sequence's rate and drop-frame setting) or frames.
    match (p.get("startTimecode"), s.project.sequence(seq)) {
        (Some(Value::String(tc)), Some(q)) => {
            let df = q.settings.drop_frame;
            let f = assembly_time::parse_timecode(tc, q.settings.frame_rate, df, q.start_timecode)
                .map_err(|e| EngineError::Other(format!("start timecode: {}", e.0)))?;
            opts.edl.start_timecode = Some(f.max(0));
        }
        (Some(v), _) if v.is_i64() => opts.edl.start_timecode = v.as_i64().map(|f| f.max(0)),
        _ => {}
    }
    let (bytes, report) = assembly_interchange::export(&s.project, seq, format, &opts).map_err(|e| EngineError::Other(e.to_string()))?;
    s.services.write_file(&path, &bytes).map_err(|e| EngineError::Other(e.to_string()))?;
    Ok(json!({"path": path, "bytes": bytes.len(), "report": report_json(&report)}))
}
