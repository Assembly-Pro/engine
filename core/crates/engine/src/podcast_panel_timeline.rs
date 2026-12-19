//! Timeline operations used by the original control panel, published as one native edit.
use crate::{
    EngineError, Result, Session,
    commands::{CommandSpec, always, bad},
};
use assembly_project::{ItemId, ItemKind};
use assembly_time::{Tick, TimeRange};
use serde_json::{Value, json};
const CMD: &str = "podcast.episode.applyStructure";

fn seconds(value: &Value, name: &str) -> Result<Tick> {
    value.as_f64().filter(|v| v.is_finite() && (0.0..=43_200.0).contains(v)).map(Tick::from_seconds_f64).ok_or_else(|| bad(CMD, format!("Invalid {name}")))
}
fn rows<'a>(p: &'a Value, key: &str) -> Result<&'a [Value]> {
    match p.get(key) {
        None => Ok(&[]),
        Some(v) => v.as_array().filter(|a| a.len() <= 2000).map(Vec::as_slice).ok_or_else(|| bad(CMD, format!("{key} must contain at most 2000 entries"))),
    }
}
fn original(s: &Session) -> Result<ItemId> {
    let id = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let r = s.project.podcast_episodes.get(&id).ok_or_else(|| bad(CMD, "Import an episode first"))?;
    if r.source_sequence.is_some() {
        return Err(bad(CMD, "Open Original recording before assembling a new version"));
    }
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    if q.all_tracks().any(|t| !t.items.is_empty() && (t.locked || !t.sync_lock))
        || q.caption_tracks.iter().any(|t| !t.captions.is_empty() && (t.locked || !t.sync_lock))
    {
        return Err(bad(CMD, "Unlock populated tracks and enable sync lock before assembling a version"));
    }
    Ok(id)
}
fn snap(s: &Session, time: Tick) -> Result<Tick> {
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    Ok(if q.video_tracks.iter().any(|t| !t.items.is_empty()) { q.settings.frame_rate.snap_nearest(time) } else { time })
}
fn trimmed(s: &mut Session, ranges: &[TimeRange]) -> Result<ItemId> {
    let value = crate::podcast_episode::create_version(s, true)?;
    let id = ItemId(value["sequence"].as_u64().ok_or(EngineError::NoSequence)?);
    let mut q = s.active_sequence().ok_or(EngineError::NoSequence)?.clone();
    let video = q.video_tracks.iter().any(|t| !t.items.is_empty());
    let media = s.media.clone();
    s.edit("Assemble podcast ranges", |project, _| {
        crate::podcast_episode::ripple(project, &mut q, ranges, &media, video)?;
        q.check().map_err(EngineError::Other)?;
        *project.sequence_mut(id).ok_or(EngineError::NoSequence)? = q;
        project.podcast_episodes.get_mut(&id).ok_or(EngineError::NoSequence)?.applied_cuts = ranges.to_vec();
        Ok(())
    })?;
    Ok(id)
}
fn insert_asset(s: &mut Session, p: &Value, at: Tick) -> Result<Tick> {
    if p["placeholder"] == true {
        return Err(bad(CMD, "Generate the placeholder asset before inserting it"));
    }
    let path = p["path"]
        .as_str()
        .filter(|v| !v.is_empty() && v.len() <= 4096 && std::path::Path::new(v).is_absolute())
        .ok_or_else(|| bad(CMD, "Choose an existing local media file"))?;
    let id = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let package = &s.project.podcast_episodes.get(&id).ok_or(EngineError::NoSequence)?.package_path;
    let path = crate::project_manager::collected_asset(&s.project, package, path).unwrap_or_else(|| path.to_owned());
    let bin = s.project.root.parent_of(id);
    let item = crate::commands::import_streamed(s, &path, bin)?;
    let media = s.project.item(item).ok_or_else(|| bad(CMD, "Imported media is missing"))?;
    let duration = if let Some(value) = p.get("durationSeconds") { seconds(value, "asset duration")? } else { media.duration() };
    let still = matches!(&media.kind, ItemKind::Media(m) if matches!(m.info.kind, assembly_media::MediaKind::Still));
    if duration <= Tick::ZERO || duration > Tick::from_seconds_f64(43_200.0) || (!still && duration > media.duration()) {
        return Err(bad(CMD, "Asset duration exceeds its media or is empty"));
    }
    let duration = snap(s, duration)?;
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    if duration <= Tick::ZERO || q.duration() + duration > Tick::from_seconds_f64(43_200.0) {
        return Err(bad(CMD, "Result must be between one frame and 12 hours"));
    }
    let v = q.video_tracks.iter().find(|t| !t.locked).map(|t| t.id);
    let a = q.audio_tracks.iter().find(|t| !t.locked).map(|t| t.id);
    if (media.has_video() && v.is_none()) || (media.has_audio() && a.is_none()) {
        return Err(bad(CMD, "Add an unlocked destination track for every media stream"));
    }
    // Sequence annotations must follow the same insertion as all synced tracks.
    let annotations = (q.markers.clone(), q.mark_in, q.mark_out, q.work_area);
    crate::commands::place_item(s, item, TimeRange::new(Tick::ZERO, duration), at, v, a, true, "Insert podcast segment", None)?;
    s.edit("Move podcast annotations", |project, _| {
        let q = project.sequence_mut(id).ok_or(EngineError::NoSequence)?;
        q.markers = annotations.0;
        crate::sequence_tools::ripple_markers(&mut q.markers, at, duration);
        let shifted = |t: Tick| if t >= at { t + duration } else { t };
        q.mark_in = annotations.1.map(shifted);
        q.mark_out = annotations.2.map(shifted);
        q.work_area = annotations.3.map(|r| TimeRange::from_bounds(shifted(r.start), shifted(r.end())));
        q.check().map_err(EngineError::Other)
    })?;
    Ok(duration)
}
fn structure(s: &mut Session, p: &Value) -> Result<Value> {
    let source = original(s)?;
    let end = s.active_sequence().ok_or(EngineError::NoSequence)?.duration();
    let mut ranges = Vec::new();
    for trim in rows(p, "trims")? {
        let a = seconds(&trim["start"], "trim start")?;
        let b = if trim["toEnd"] == true { end } else { seconds(&trim["end"], "trim end")? };
        if a >= b || b > end {
            return Err(bad(CMD, "Trim is outside the recording"));
        }
        let range = TimeRange::from_bounds(snap(s, a)?, snap(s, b)?.min(end));
        if range.duration <= Tick::ZERO {
            return Err(bad(CMD, "Trim is shorter than one frame"));
        }
        ranges.push(range);
    }
    let ranges = assembly_edit::transcript::merge_ranges(ranges);
    let removed = Tick(ranges.iter().map(|r| r.duration.0).sum());
    if removed >= end {
        return Err(bad(CMD, "Structure would remove the whole recording"));
    }
    let mut inserts = Vec::new();
    for asset in rows(p, "inserts")? {
        let at = seconds(&asset["at"], "insert position")?;
        if at > end {
            return Err(bad(CMD, "Insert is outside the recording"));
        }
        let at = snap(s, at)?.min(end);
        let offset = Tick(ranges.iter().map(|r| (at - r.start).max(Tick::ZERO).min(r.duration).0).sum());
        inserts.push((at - offset, asset.clone()));
    }
    if ranges.is_empty() && inserts.is_empty() {
        return Err(bad(CMD, "No structure changes selected"));
    }
    let segment_ids: std::collections::BTreeSet<_> = rows(p, "trims")?.iter().chain(rows(p, "inserts")?).filter_map(|v| v["segId"].as_str()).collect();
    let raw = s.project.podcast_episodes[&source].documents.get("edits.json").ok_or_else(|| bad(CMD, "Episode sheet is missing"))?;
    let sheet: Value = serde_json::from_str(raw).map_err(|e| bad(CMD, e.to_string()))?;
    let segments: Vec<_> = sheet["structure"]["segments"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|seg| seg["id"].as_str().is_some_and(|id| segment_ids.contains(id)))
        .cloned()
        .collect();
    // Reverse insertion preserves original order, including two assets at the same boundary.
    inserts.sort_by_key(|(at, _)| *at);
    crate::podcast_sources::atomic(s, "Apply podcast structure", |work| {
        let id = trimmed(work, &ranges)?;
        let mut added = Tick::ZERO;
        for (at, asset) in inserts.iter().rev() {
            added += insert_asset(work, asset, *at)?;
        }
        work.edit("Record applied podcast structure", |project, _| {
            let record = project.podcast_episodes.get_mut(&id).ok_or(EngineError::NoSequence)?;
            record.documents.insert(
                "native-panel-structure.json".into(),
                json!({"version":1,"segments":segments,"trims":p["trims"],"inserts":p["inserts"]}).to_string().into(),
            );
            Ok(())
        })?;
        Ok(json!({"ok":true,"sequence":id.0,"sourceSequence":source.0,"ranges":ranges.len(),
            "shrankSecs":removed.seconds(),"insertedSeconds":added.seconds(),"inserted":inserts.len(),"failed":[]}))
    })
}
fn clip(s: &mut Session, p: &Value) -> Result<Value> {
    let source = original(s)?;
    let mut name = p["name"]
        .as_str()
        .filter(|v| !v.trim().is_empty() && v.len() <= 256)
        .ok_or_else(|| bad(CMD, "Clip needs a name of at most 256 characters"))?
        .to_owned();
    let base = name.clone();
    let mut suffix = 2;
    while s.project.items.values().any(|i| i.name == name) {
        name = format!("{base} {suffix}");
        suffix += 1;
    }

    let end = s.active_sequence().ok_or(EngineError::NoSequence)?.duration();
    let segments = rows(p, "segments")?;
    if segments.is_empty() {
        return Err(bad(CMD, "Choose at least one clip segment"));
    }
    let mut kept = Vec::new();
    let mut total = Tick::ZERO;
    for segment in segments {
        let a = seconds(&segment["start"], "clip start")?;
        let b = seconds(&segment["end"], "clip end")?;
        if a >= b || b > end {
            return Err(bad(CMD, "Clip segment is outside the recording"));
        }
        let range = TimeRange::from_bounds(snap(s, a)?, snap(s, b)?.min(end));
        if range.duration <= Tick::ZERO {
            return Err(bad(CMD, "Clip segment is shorter than one frame"));
        }
        total += range.duration;
        if total > Tick::from_seconds_f64(43_200.0) {
            return Err(bad(CMD, "Assembled clip exceeds 12 hours"));
        }
        kept.push(range);
    }
    crate::podcast_sources::atomic(s, "Build podcast clip", |work| {
        // Clip assembly reads the native source timeline, including camera edits. The
        // cut-version validator rejects duplicated Picture camera items, so create
        // this independent version directly without altering the source sequence.
        let id = work.edit("Create podcast clip", |project, state| {
            let sequence = project.sequence(source).ok_or(EngineError::NoSequence)?.clone();
            let mut record = project.podcast_episodes.get(&source).ok_or(EngineError::NoSequence)?.clone();
            record.source_sequence = Some(source);
            let bin = project.root.parent_of(source);
            let id = project.add_item(&name, assembly_project::Label::Teal, ItemKind::Sequence(assembly_project::SharedSequence::new(sequence)), bin);
            project.podcast_episodes.insert(id, record);
            state.active_sequence = Some(id);
            state.open_sequences.push(id);
            state.project_selection = vec![id];
            Ok(id)
        })?;
        let mut original = work.project.sequence(source).ok_or(EngineError::NoSequence)?.clone();
        if p["rawSource"] == true {
            let docs = &work.project.podcast_episodes.get(&source).ok_or(EngineError::NoSequence)?.documents;
            let media: Value =
                docs.get("native-panel-media.json").map(|v| serde_json::from_str(v)).transpose().map_err(|e| bad(CMD, e.to_string()))?.unwrap_or_default();
            let picture: Value =
                docs.get("native-panel-picture.json").map(|v| serde_json::from_str(v)).transpose().map_err(|e| bad(CMD, e.to_string()))?.unwrap_or_default();
            let overlays: std::collections::BTreeSet<_> = media
                .as_object()
                .into_iter()
                .flat_map(|o| o.values())
                .flat_map(|v| v.as_array().into_iter().flatten())
                .flat_map(crate::podcast_panel_media::clip_ids)
                .collect();
            let generated: std::collections::BTreeSet<_> = picture["tracks"].as_array().into_iter().flatten().filter_map(Value::as_u64).collect();
            let cameras: std::collections::BTreeSet<_> = picture["recipe"]["layers"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|l| l["srcTrack"].as_u64())
                .filter_map(|i| original.video_tracks.get(i as usize).map(|t| t.id))
                .collect();
            original.video_tracks.retain(|t| !generated.contains(&t.id.0));
            for t in &mut original.video_tracks {
                t.items.retain(|c| !overlays.contains(&c.id.0));
                assembly_edit::remove_orphan_transitions(t);
                if cameras.contains(&t.id) {
                    t.enabled = true;
                }
            }
        }
        work.edit("Assemble ordered podcast scenes", |project, state| {
            let mut q = original.clone();
            for t in q.all_tracks_mut() {
                t.items.clear();
                t.transitions.clear();
            }
            for t in &mut q.caption_tracks {
                t.captions.clear();
            }
            q.markers.clear();
            q.mark_in = None;
            q.mark_out = None;
            q.work_area = None;
            let mut cursor = Tick::ZERO;
            for range in &kept {
                // Each occurrence gets fresh IDs, including repeated source ranges.
                let mut links = std::collections::HashMap::new();
                let mut groups = std::collections::HashMap::new();
                let mut ids = std::collections::HashMap::new();
                for (src, dst) in original.all_tracks().zip(q.all_tracks_mut()) {
                    for item in &src.items {
                        if let Some(mut copy) = assembly_edit::through::clip_item_to(item, *range) {
                            let new = assembly_project::ClipId(project.alloc_id());
                            ids.insert(item.id, new);
                            copy.id = new;
                            copy.start += cursor - range.start;
                            copy.link = copy.link.map(|v| *links.entry(v).or_insert_with(|| project.alloc_id()));
                            copy.group = copy.group.map(|v| *groups.entry(v).or_insert_with(|| project.alloc_id()));
                            dst.items.push(copy);
                        }
                    }
                    for transition in &src.transitions {
                        if transition.start < range.start
                            || transition.end() > range.end()
                            || transition.from.is_some_and(|c| !ids.contains_key(&c))
                            || transition.to.is_some_and(|c| !ids.contains_key(&c))
                        {
                            continue;
                        }
                        let mut copy = transition.clone();
                        copy.id = assembly_project::TransitionId(project.alloc_id());
                        copy.from = copy.from.and_then(|c| ids.get(&c).copied());
                        copy.to = copy.to.and_then(|c| ids.get(&c).copied());
                        copy.start += cursor - range.start;
                        dst.transitions.push(copy);
                    }
                }
                for (src, dst) in original.caption_tracks.iter().zip(&mut q.caption_tracks) {
                    for caption in &src.captions {
                        let a = caption.start.max(range.start);
                        let b = caption.end().min(range.end());
                        if b <= a {
                            continue;
                        }
                        let mut copy = caption.clone();
                        copy.id = assembly_project::ClipId(project.alloc_id());
                        copy.media = caption.media_window(a - caption.start, b - caption.start);
                        copy.crop_words(a - caption.start, b - caption.start);
                        copy.start = cursor + a - range.start;
                        copy.duration = b - a;
                        dst.captions.push(copy);
                    }
                }
                for marker in &original.markers {
                    if marker.start < range.start || marker.start >= range.end() {
                        continue;
                    }
                    let mut copy = marker.clone();
                    copy.id = assembly_project::MarkerId(project.alloc_id());
                    copy.start += cursor - range.start;
                    copy.duration = copy.duration.min(range.end() - marker.start);
                    q.markers.push(copy);
                }
                cursor += range.duration;
            }
            q.check().map_err(EngineError::Other)?;
            *project.sequence_mut(id).ok_or(EngineError::NoSequence)? = q;
            project.item_mut(id).ok_or(EngineError::NoSequence)?.name = name.clone();
            let record = project.podcast_episodes.get_mut(&id).ok_or(EngineError::NoSequence)?;
            record.applied_cuts.clear();
            if p["rawSource"] == true {
                record.documents.remove("native-panel-media.json");
                record.documents.remove("native-panel-picture.json");
            }
            record.documents.insert("native-clip-segments.json".into(), serde_json::to_string(&kept).map_err(|e| bad(CMD, e.to_string()))?.into());
            state.selection.clear();
            Ok(())
        })?;
        Ok(json!({"ok":true,"sequence":name,"sequenceId":id.0,"sourceSequence":source.0,
            "placed":kept.len(),"durationSecs":work.active_sequence().ok_or(EngineError::NoSequence)?.duration().seconds(),"duration":work.active_sequence().ok_or(EngineError::NoSequence)?.duration().seconds()}))
    })
}

pub fn commands() -> Vec<CommandSpec> {
    [
        (CMD, "Apply podcast structure", "{trims?:[],inserts?:[]}", structure as fn(&mut Session, &Value) -> Result<Value>),
        ("podcast.episode.buildClip", "Build podcast clip", "{name,segments:[{start,end}]}", clip),
    ]
    .into_iter()
    .map(|(id, label, params, run)| CommandSpec { id, label, params, run, menu: &[], shortcut: None, enabled: always, journal: true })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::BTreeMap, sync::Arc};

    struct Files(BTreeMap<String, Vec<u8>>);
    impl crate::Services for Files {
        fn read_file(&self, path: &str) -> std::io::Result<Vec<u8>> {
            self.0.get(path).cloned().ok_or_else(|| std::io::ErrorKind::NotFound.into())
        }
        fn write_file(&self, _: &str, _: &[u8]) -> std::io::Result<()> {
            panic!("Stage edits must not write into the source package");
        }
    }
    fn episode() -> Session {
        let mut files = BTreeMap::new();
        files.insert(
            "/stage/edits.json".into(),
            serde_json::to_vec(&json!({"version":2,"episode":{"id":"stage","title":"Stage fixture","durationSeconds":6,
            "sources":[{"id":"main","role":"video","file":"video.camera"}]},"edits":[]}))
            .unwrap(),
        );
        files.insert("/stage/video.camera".into(), vec![1]);
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(32, 18, image::Rgba([20, 40, 60, 255])).write_to(&mut png, image::ImageFormat::Png).unwrap();
        files.insert("/stage/graphic.png".into(), png.into_inner());
        let mut s = Session::new(Arc::new(Files(files)));
        s.media.register_opener(|name, _| {
            name.ends_with(".camera").then(|| {
                Ok(Arc::new(assembly_media::generators::GeneratorSource::new(
                    assembly_media::Generator::BarsAndTone,
                    640,
                    360,
                    assembly_time::FrameRate::FPS_25,
                    Tick::from_seconds_f64(6.0),
                )) as assembly_media::SharedSource)
            })
        });
        s.execute("podcast.episode.import", json!({"path":"/stage"})).unwrap();
        s
    }

    #[test]
    fn clip_volume_rubber_band_keyframes_on_an_episode_sequence() {
        let mut s = episode();
        let it = s.active_sequence().unwrap().audio_tracks.iter().flat_map(|t| &t.items).find(|i| i.effect("volume").is_some()).unwrap().clone();
        let kf = |s: &Session| s.active_sequence().unwrap().find_item(it.id).unwrap().1.effect("volume").unwrap().param("level").unwrap().keyframes.clone();
        let p = |extra: Value| {
            let mut v = json!({"clip": it.id.0, "effect": "volume", "param": "level"});
            v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            v
        };
        let (a, b) = (it.source_in + Tick::from_seconds_f64(1.0), it.source_in + Tick::from_seconds_f64(2.0));
        s.execute("effects.addKeyframe", p(json!({"mediaTime": a.0}))).unwrap();
        s.execute("effects.addKeyframe", p(json!({"mediaTime": b.0}))).unwrap();
        let before = s.project.clone();
        s.execute("effects.shiftKeyframes", p(json!({"mediaTimes": [a.0, b.0], "dv": -6.0}))).unwrap();
        assert!(kf(&s).iter().all(|k| k.value.as_f64() == Some(-6.0)), "{:?}", kf(&s));
        s.execute("effects.setInterpolation", p(json!({"mediaTimes": [a.0, b.0], "interpolation": "hold"}))).unwrap();
        assert!(kf(&s).iter().all(|k| k.interp == assembly_project::Interpolation::Hold));
        assert!(s.execute("effects.setInterpolation", p(json!({"mediaTimes": [a.0 + 7], "interpolation": "hold"}))).is_err());
        s.execute("effects.deleteKeyframe", p(json!({"mediaTimes": [a.0, b.0]}))).unwrap();
        assert!(kf(&s).is_empty());
        s.undo().unwrap();
        s.undo().unwrap();
        s.undo().unwrap();
        assert_eq!(s.project, before);
        assert!(s.execute("podcast.episode.panelInspect", json!({})).is_ok(), "the episode still inspects");
    }

    #[test]
    fn track_keyframes_move_together_on_an_episode_sequence() {
        let mut s = episode();
        s.execute("mixer.setKeyframe", json!({"strip": "A1", "time": 1000, "value": -10.0})).unwrap();
        s.execute("mixer.setKeyframe", json!({"strip": "A1", "time": 2000, "value": -4.0})).unwrap();
        let before = s.project.clone();
        s.execute("mixer.shiftKeyframes", json!({"strip": "A1", "times": [1000, 2000], "dt": 500, "dv": -2.0})).unwrap();
        let ks: Vec<_> = s.active_sequence().unwrap().audio_tracks[0].lane_keyframes("volume").iter().map(|k| (k.time.0, k.value.as_f64())).collect();
        assert_eq!(ks, vec![(1500, Some(-12.0)), (2500, Some(-6.0))]);
        s.execute("mixer.setInterpolation", json!({"strip": "A1", "times": [1500, 2500], "interpolation": "easeIn"})).unwrap();
        assert!(s.active_sequence().unwrap().audio_tracks[0].lane_keyframes("volume").iter().all(|k| k.interp == assembly_project::Interpolation::EaseIn));
        s.execute("sequence.addTracks", json!({"video": 0, "audio": 0, "submix": 1})).unwrap();
        assert_eq!(s.active_sequence().unwrap().submix_tracks.len(), 1);
        assert!(s.execute("podcast.episode.panelInspect", json!({})).is_ok(), "the episode inspects with a submix");
        s.undo().unwrap();
        s.undo().unwrap();
        s.undo().unwrap();
        assert_eq!(s.project, before);
        assert!(s.execute("podcast.episode.panelInspect", json!({})).is_ok(), "the episode still inspects");
    }

    #[test]
    fn time_remapping_changes_the_clip_length_on_an_episode_sequence() {
        let mut s = episode();
        let it = s.active_sequence().unwrap().video_tracks.iter().flat_map(|t| &t.items).find(|i| i.effect("time_remap").is_some()).unwrap().clone();
        let before = s.project.clone();
        s.execute("effects.setParam", json!({"clip": it.id.0, "effect": "time_remap", "param": "speed", "value": 200.0})).unwrap();
        let now = s.active_sequence().unwrap().find_item(it.id).unwrap().1.duration;
        assert!(now < it.duration, "{:?} -> {now:?}", it.duration);
        s.undo().unwrap();
        assert_eq!(s.project, before);
        assert!(s.execute("podcast.episode.panelInspect", json!({})).is_ok(), "the episode still inspects");
    }

    #[test]
    fn razor_keeps_the_frames_of_a_time_remapped_clip_on_an_episode_sequence() {
        let mut s = episode();
        let c = s.active_sequence().unwrap().video_tracks.iter().flat_map(|t| &t.items).find(|i| i.effect("time_remap").is_some()).unwrap().id;
        crate::clip_ops_tests::assert_razor_keeps_remapped_frames(&mut s, c);
        assert!(s.execute("podcast.episode.panelInspect", json!({})).is_ok(), "the episode still inspects");
    }

    #[test]
    fn head_trim_keeps_the_frames_of_a_time_remapped_clip_on_an_episode_sequence() {
        let mut s = episode();
        let c = s.active_sequence().unwrap().video_tracks.iter().flat_map(|t| &t.items).find(|i| i.effect("time_remap").is_some()).unwrap().id;
        crate::clip_ops_tests::assert_head_trim_keeps_remapped_frames(&mut s, c);
        assert!(s.execute("podcast.episode.panelInspect", json!({})).is_ok(), "the episode still inspects");
    }

    #[test]
    fn speed_keyframe_gestures_on_an_episode_sequence() {
        let mut s = episode();
        let c = s.active_sequence().unwrap().video_tracks.iter().flat_map(|t| &t.items).find(|i| i.effect("time_remap").is_some()).unwrap().id;
        crate::keyframe_clipboard::assert_speed_gestures(&mut s, c);
        assert!(s.execute("podcast.episode.panelInspect", json!({})).is_ok(), "the episode still inspects");
    }
}
