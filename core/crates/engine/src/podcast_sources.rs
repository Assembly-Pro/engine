//! Podcast source preparation uses one explicit episode clock and the native sync engine.
use crate::commands::{CommandSpec, always, bad};
use crate::{EngineError, Result, Session};
use assembly_project::{ItemId, ItemKind, Label, MediaClip, MediaRef, PodcastSource, Track, TrackId, TrackKind};
use assembly_time::{Tick, TimeRange};
use serde_json::{Value, json};
use std::{
    path::{Component, Path},
    sync::Arc,
};
const COMMAND: &str = "podcast.episode.addSource";

pub(crate) fn string<'a>(p: &'a Value, key: &str) -> Result<&'a str> {
    p.get(key).and_then(Value::as_str).filter(|v| !v.trim().is_empty() && v.len() <= 4096).ok_or_else(|| bad(COMMAND, format!("{key} must be nonempty text")))
}
pub(crate) fn relative(package: &str, file: &str) -> Result<String> {
    let path = Path::new(file);
    if path.components().any(|c| !matches!(c, Component::Normal(_) | Component::CurDir)) {
        return Err(bad(COMMAND, "asset path must be relative to the episode folder without parent traversal"));
    }
    Ok(Path::new(package).parent().unwrap_or(Path::new(".")).join(path).to_string_lossy().into_owned())
}
/// Isolate a multi-command preparation in memory, then publish one undoable snapshot.
/// The shared media cache is keyed by both item id and file reference, including after rollback.
pub(crate) fn atomic(s: &mut Session, label: &str, f: impl FnOnce(&mut Session) -> Result<Value>) -> Result<Value> {
    let mut work = Session::new(s.services.clone());
    work.project = s.project.clone();
    work.state = s.state.clone();
    work.media = s.media.clone();
    work.prefs = s.prefs.clone();
    work.markers_enabled = s.markers_enabled;
    let result = f(&mut work)?;
    if s.history.gesture.is_none() {
        // the scratch session's project becomes the new state as it is (no copy of the project)
        let project = std::mem::replace(&mut work.project, std::sync::Arc::new(assembly_project::Project::new("")));
        s.commit_edit(label, std::sync::Arc::unwrap_or_clone(project), std::mem::take(&mut work.state));
        return Ok(result);
    }
    s.edit(label, |p, state| {
        *p = (*work.project).clone();
        *state = work.state.clone();
        Ok(())
    })?;
    Ok(result)
}
pub fn sources(s: &Session, sequence: ItemId) -> Result<Vec<PodcastSource>> {
    let record = s.project.podcast_episodes.get(&sequence).ok_or_else(|| bad(COMMAND, "no imported episode"))?;
    if !record.sources.is_empty() {
        return Ok(record.sources.clone());
    }
    let q = s.project.sequence(sequence).ok_or(EngineError::NoSequence)?;
    let item = q
        .all_tracks()
        .flat_map(|track| &track.items)
        .find_map(|clip| {
            s.project
                .item(clip.item)
                .filter(|item| matches!(&item.kind, ItemKind::Media(m) if matches!(&m.media, MediaRef::File{path} if path==&record.media_path)))
                .map(|item| item.id)
        })
        .ok_or_else(|| bad(COMMAND, "primary recording is missing from the source timeline"))?;
    let track = |kind| q.all_tracks().find(|t| t.kind == kind && t.items.iter().any(|c| c.item == item)).map(|t| t.id);
    Ok(vec![PodcastSource {
        id: "main".into(),
        item,
        offset: Tick::ZERO,
        video_track: track(TrackKind::Video),
        audio_track: track(TrackKind::Audio),
        sync_method: "episode origin".into(),
    }])
}
pub(crate) fn import(s: &mut Session, p: &Value) -> Result<Value> {
    let Some(list) = p.get("sources") else { return crate::podcast_episode::import_one(s, p) };
    let list = list.as_array().filter(|a| !a.is_empty() && a.len() <= 12).ok_or_else(|| bad(COMMAND, "sources must contain 1–12 source definitions"))?;
    if p.get("media").is_some() {
        return Err(bad(COMMAND, "choose media or sources, not both"));
    }
    // A dedicated mix is the preferred episode clock. Otherwise keep the supplied first source.
    let reference = list.iter().position(|v| v["role"] == "audio").unwrap_or(0);
    let main = list.get(reference).ok_or_else(|| bad(COMMAND, "missing reference source"))?;
    if main.get("offsetSeconds").is_some_and(|v| v.as_f64() != Some(0.0)) {
        return Err(bad(COMMAND, "the reference source must start at the episode origin"));
    }
    atomic(s, "Import synchronized podcast", |work| {
        let mut args = p.clone();
        args.as_object_mut().ok_or_else(|| bad(COMMAND, "invalid import"))?.remove("sources");
        args["media"] = json!(string(main, "path")?);
        let result = crate::podcast_episode::import_one(work, &args)?;
        let sequence = ItemId(result["sequence"].as_u64().ok_or(EngineError::NoSequence)?);
        let mut refs = sources(work, sequence)?;
        if let Some(first) = refs.first_mut() {
            first.id = string(main, "id")?.into();
        }
        work.edit("Identify primary source", |project, _| {
            project.podcast_episodes.get_mut(&sequence).ok_or(EngineError::NoSequence)?.sources = refs;
            Ok(())
        })?;
        for (index, source) in list.iter().enumerate() {
            if index != reference {
                add_inner(work, source)?;
            }
        }
        crate::podcast_episode::inspect(work, &json!({}))
    })
}
fn add(s: &mut Session, p: &Value) -> Result<Value> {
    atomic(s, "Add synchronized podcast source", |work| add_inner(work, p))
}
fn add_inner(s: &mut Session, p: &Value) -> Result<Value> {
    let sequence = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let record = s.project.podcast_episodes.get(&sequence).cloned().ok_or_else(|| bad(COMMAND, "open an imported source sequence"))?;
    if record.source_sequence.is_some() {
        return Err(bad(COMMAND, "add sources to the original sequence before creating an edit"));
    }
    let mut refs = sources(s, sequence)?;
    let id = string(p, "id")?.to_string();
    if refs.len() >= 12 || refs.iter().any(|r| r.id == id) {
        return Err(bad(COMMAND, "source id already exists or the episode has 12 sources"));
    }
    let path = string(p, "path")?.to_string();
    if refs.iter().any(|r| {
        s.project.item(r.item).is_some_and(|i| matches!(&i.kind, ItemKind::Media(m) if matches!(&m.media, MediaRef::File{path:existing} if existing==&path)))
    }) {
        return Err(bad(COMMAND, "recording is already in this episode"));
    }
    let source = s.media.open_file(&path, &*s.services)?;
    let info = source.info().clone();
    if info.duration <= Tick::ZERO
        || info.duration > Tick::from_seconds_f64(43_200.0)
        || matches!(info.kind, assembly_media::MediaKind::Still | assembly_media::MediaKind::ImageSequence)
    {
        return Err(bad(COMMAND, "choose a recording up to 12 hours"));
    }
    let role = p.get("role").and_then(Value::as_str).unwrap_or(if info.has_video() { "video" } else { "audio" });
    if !matches!(role, "audio" | "video") || (role == "video" && !info.has_video()) || (role == "audio" && !info.has_audio()) {
        return Err(bad(COMMAND, "source does not contain the requested audio/video stream"));
    }
    let identity = crate::relink::identity_of(&*s.services, &path).map_err(|e| bad(COMMAND, e.to_string()))?;
    let label = p.get("label").and_then(Value::as_str).unwrap_or(&id).to_string();
    let bin = s.project.root.parent_of(sequence);
    let item = s.edit("Prepare source", |project, _| {
        Ok(project.add_item(
            &label,
            Label::Blue,
            ItemKind::Media(MediaClip {
                media: MediaRef::File { path: path.clone() },
                info: info.clone(),
                interpret: Default::default(),
                mark_in: None,
                mark_out: None,
                markers: vec![],
                offline: false,
                proxy: None,
                identity: Some(identity),
            }),
            bin,
        ))
    })?;
    s.media.insert_file(item, &path, source);
    let reference = refs.first().ok_or_else(|| bad(COMMAND, "missing reference source"))?;
    let method = p.get("sync").and_then(Value::as_str).unwrap_or("offset");
    let (offset, confidence) = if method == "offset" {
        let sec = p
            .get("offsetSeconds")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && v.abs() <= 43_200.0)
            .ok_or_else(|| bad(COMMAND, "supply offsetSeconds explicitly (0 for already aligned recordings), or sync: audio/timecode"))?;
        (Tick::from_seconds_f64(sec), Value::Null)
    } else if method == "audio" || method == "timecode" {
        let clips = [reference.item, item]
            .iter()
            .map(|id| crate::sync::project_clip(&s.project, *id).ok_or_else(|| bad(COMMAND, "source cannot be synchronized")))
            .collect::<Result<Vec<_>>>()?;
        if method == "timecode" && clips.iter().any(|c| s.project.item(c.item).and_then(|i| i.as_media()).is_none_or(|m| m.info.start_timecode.is_none())) {
            return Err(bad(COMMAND, "both recordings need embedded timecode"));
        }
        let anchors =
            crate::sync::anchors(s, &clips, 0, &crate::sync::Method::from_params(&json!({"method":method})).map_err(|e| bad(COMMAND, e))?, Tick::ZERO)?;
        let a = anchors.first().ok_or_else(|| bad(COMMAND, "no reference anchor"))?;
        let b = anchors.get(1).ok_or_else(|| bad(COMMAND, "no source anchor"))?;
        if b.audio.as_ref().is_some_and(|r| !r.reliable()) {
            return Err(bad(COMMAND, "audio match is ambiguous; use a verified explicit offset"));
        }
        (a.anchor - b.anchor + reference.offset, b.audio.map(|r| json!({"confidence":r.confidence,"distinct":r.distinct})).unwrap_or(Value::Null))
    } else {
        return Err(bad(COMMAND, "sync must be offset, audio or timecode"));
    };
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let end = q.duration();
    let first_video = role == "video" && q.video_tracks.iter().all(|t| t.items.is_empty());
    let first_audio = q.audio_tracks.iter().all(|t| t.items.is_empty());
    let use_audio = match p.get("useAudio") {
        Some(v) => v.as_bool().ok_or_else(|| bad(COMMAND, "useAudio must be boolean"))?,
        None => first_audio,
    };
    if use_audio && !info.has_audio() {
        return Err(bad(COMMAND, "recording has no audio"));
    }
    let mut settings = q.settings.clone();
    if first_video && let Some(video) = &info.video {
        settings.width = video.width;
        settings.height = video.height;
        settings.frame_rate = video.frame_rate;
        settings.par = video.par;
    }
    if settings.width == 0 || settings.height == 0 || settings.width > 8192 || settings.height > 8192 {
        return Err(bad(COMMAND, "unsupported video dimensions"));
    }
    // Video anchors live on the sequence frame grid; audio anchors remain sample precise.
    let offset = if role == "video" { settings.frame_rate.snap_nearest(offset) } else { offset };
    let start = offset.max(Tick::ZERO);
    let source_in = (Tick::ZERO - offset).max(Tick::ZERO);
    let duration = (info.duration - source_in).min(end - start);
    if duration <= Tick::ZERO {
        return Err(bad(COMMAND, "recording has no overlap with the episode"));
    }
    let primary_transcript = if first_audio { s.project.transcripts.get(&reference.item).cloned() } else { None };
    let (video_track, audio_track) = s.edit("Place synchronized source", |project, _| {
        project.sequence_mut(sequence).ok_or(EngineError::NoSequence)?.settings = settings.clone();
        let link = project.alloc_id();
        let mut tracks = (None, None);
        for kind in [TrackKind::Video, TrackKind::Audio] {
            if (kind == TrackKind::Video && role != "video") || (kind == TrackKind::Audio && (!info.has_audio() || (role == "video" && !use_audio))) {
                continue;
            }
            let mut clip = project
                .make_track_item(item, kind, start, TimeRange::new(source_in, duration), settings.frame_rate)
                .ok_or_else(|| bad(COMMAND, "cannot place source"))?;
            // All streams use the same offset and bounded duration; avoid silent A/V rounding drift.
            clip.start = start;
            clip.source_in = source_in;
            clip.duration = if role == "video" { settings.frame_rate.snap(duration) } else { duration };
            if clip.duration <= Tick::ZERO {
                return Err(bad(COMMAND, "source overlap is shorter than one frame"));
            }
            clip.link = Some(link);
            for effect in &mut clip.effects {
                assembly_project::resolve_auto_points(
                    effect,
                    info.video.as_ref().map(|v| (v.width, v.height)).unwrap_or((settings.width, settings.height)),
                    (settings.width, settings.height),
                );
            }
            let empty = project.sequence(sequence).and_then(|q| q.all_tracks().find(|t| t.kind == kind && t.items.is_empty() && !t.locked).map(|t| t.id));
            let track = empty.unwrap_or_else(|| TrackId(project.alloc_id()));
            let q = project.sequence_mut(sequence).ok_or(EngineError::NoSequence)?;
            if q.track(track).is_none() {
                let t = Track::new(track, kind, label.clone());
                if kind == TrackKind::Video {
                    q.video_tracks.push(t);
                } else {
                    q.audio_tracks.push(t);
                }
            }
            let t = q.track_mut(track).ok_or_else(|| bad(COMMAND, "missing source track"))?;
            t.name = label.clone();
            t.enabled = if kind == TrackKind::Video { first_video } else { use_audio };
            if kind == TrackKind::Audio {
                // Native audio output is controlled by the mixer mute, not the
                // video-style output flag. Keep camera guide audio out of the mix.
                t.muted = !use_audio;
            }
            t.items.push(clip);
            if kind == TrackKind::Video {
                tracks.0 = Some(track);
            } else {
                tracks.1 = Some(track);
            }
        }
        if let Some(transcript) = &primary_transcript {
            let mut tr = (**transcript).clone();
            tr.words.retain_mut(|w| {
                w.start -= offset;
                w.end -= offset;
                w.end > Tick::ZERO && w.start < info.duration
            });
            for w in &mut tr.words {
                w.start = w.start.max(Tick::ZERO);
                w.end = w.end.min(info.duration);
            }
            project.transcripts.insert(item, Arc::new(tr));
        }
        refs.push(PodcastSource { id: id.clone(), item, offset, video_track: tracks.0, audio_track: tracks.1, sync_method: method.into() });
        project.podcast_episodes.get_mut(&sequence).ok_or(EngineError::NoSequence)?.sources = refs;
        Ok(tracks)
    })?;
    Ok(json!({"id":id,"item":item.0,"offsetSeconds":offset.seconds(),"videoTrack":video_track,"audioTrack":audio_track,"confidence":confidence}))
}
pub fn commands() -> Vec<CommandSpec> {
    vec![CommandSpec {
        id: COMMAND,
        label: "Add podcast camera or audio",
        menu: &[],
        shortcut: None,
        params: r#"{id,path,role?:audio|video,offsetSeconds?:number,sync?:offset|audio|timecode,useAudio?:bool,label?:str}"#,
        enabled: always,
        run: add,
        journal: true,
    }]
}
