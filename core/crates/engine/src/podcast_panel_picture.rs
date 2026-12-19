//! Apply the original panel's explicit camera geometry without reinterpreting its layout recipes.
use crate::{
    EngineError, Result, Session,
    commands::{CommandSpec, always, bad},
};
use assembly_project::{MediaRef, Param, ParamValue, Track, TrackId, TrackKind};
use assembly_time::{Tick, TimeRange};
use serde_json::{Value, json};
const CMD: &str = "podcast.episode.applyPanelPicture";
fn number(v: &Value, key: &str, default: f64, min: f64, max: f64) -> Result<f64> {
    v.get(key)
        .map(|n| n.as_f64().filter(|n| n.is_finite() && *n >= min && *n <= max).ok_or_else(|| bad(CMD, format!("Invalid {key}"))))
        .transpose()
        .map(|n| n.unwrap_or(default))
}
fn set(c: &mut assembly_project::TrackItem, effect: &str, key: &str, value: ParamValue) -> Result<()> {
    if !c.effects.iter().any(|e| e.effect == effect) {
        c.effects.push(assembly_project::effect::find_effect(effect).ok_or_else(|| bad(CMD, "Picture effect unavailable"))?.instance());
    }
    c.effects.iter_mut().find(|e| e.effect == effect).ok_or_else(|| bad(CMD, "Picture effect unavailable"))?.params.insert(key.into(), Param::new(value));
    Ok(())
}
fn overlay_clip_ids(s: &Session, seq: assembly_project::ItemId) -> Result<std::collections::BTreeSet<u64>> {
    let receipts: Value = s
        .project
        .podcast_episodes
        .get(&seq)
        .and_then(|r| r.documents.get("native-panel-media.json"))
        .map(|raw| serde_json::from_str(raw))
        .transpose()
        .map_err(|e| bad(CMD, e.to_string()))?
        .unwrap_or_else(|| json!({}));
    Ok(receipts
        .as_object()
        .into_iter()
        .flat_map(|map| map.values())
        .flat_map(|group| group.as_array().into_iter().flatten())
        .flat_map(crate::podcast_panel_media::clip_ids)
        .collect())
}
fn refresh_picture_clip_ids(s: &mut Session, seq: assembly_project::ItemId) -> Result<()> {
    let overlays = overlay_clip_ids(s, seq)?;
    s.edit("Record Picture clips", |project, _| {
        let record = project.podcast_episodes.get(&seq).ok_or(EngineError::NoSequence)?;
        let mut receipt: Value = serde_json::from_str(record.documents.get("native-panel-picture.json").ok_or_else(|| bad(CMD, "Picture receipt missing"))?)
            .map_err(|e| bad(CMD, e.to_string()))?;
        let tracks: std::collections::BTreeSet<_> = receipt["tracks"].as_array().into_iter().flatten().filter_map(Value::as_u64).collect();
        let clips: Vec<_> = project
            .sequence(seq)
            .ok_or(EngineError::NoSequence)?
            .video_tracks
            .iter()
            .filter(|t| tracks.contains(&t.id.0))
            .flat_map(|t| t.items.iter().map(|clip| clip.id.0))
            .filter(|id| !overlays.contains(id))
            .collect();
        receipt["clipIds"] = json!(clips);
        project.podcast_episodes.get_mut(&seq).ok_or(EngineError::NoSequence)?.documents.insert("native-panel-picture.json".into(), receipt.to_string().into());
        Ok(())
    })
}
fn apply_bundle(s: &mut Session, p: &Value, bundle: &Value) -> Result<Value> {
    let seq = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    if bundle["expectedSequence"].as_u64() != Some(seq.0) || bundle["expectedRevision"].as_u64() != Some(s.revision) {
        return Err(bad(CMD, "The Picture project changed; refresh before applying"));
    }
    let active = bundle["activeComp"].as_str().filter(|v| matches!(*v, "layout" | "shots")).ok_or_else(|| bad(CMD, "Invalid Picture composition"))?;
    let mut groups = Vec::new();
    for (key, group) in [("sidebar", "sidebar"), ("frame", "frame"), ("chapters", "chapter")] {
        let overlays = bundle[key].as_array().filter(|a| a.len() <= 20000).ok_or_else(|| bad(CMD, format!("Invalid {key} assets")))?;
        groups.push((group, overlays.clone()));
    }
    let punches = bundle["punches"].as_array().filter(|a| a.len() <= 2000).ok_or_else(|| bad(CMD, "Invalid Picture punches"))?;
    let rate = s.active_sequence().ok_or(EngineError::NoSequence)?.settings.frame_rate;
    let mut occurrences = std::collections::BTreeMap::<&str, (f64, Vec<(Tick, Tick)>)>::new();
    for punch in punches {
        let id = punch["id"].as_str().filter(|v| !v.is_empty() && v.len() <= 256).ok_or_else(|| bad(CMD, "Invalid Picture punch ID"))?;
        let required = |key: &str, min: f64, max: f64| {
            punch[key].as_f64().filter(|n| n.is_finite() && *n >= min && *n <= max).ok_or_else(|| bad(CMD, format!("Invalid Picture punch {key}")))
        };
        // Validate the same frame boundaries used by spans_impl. Source-window
        // arithmetic can give adjoining pieces slightly different float seconds.
        let start = rate.snap_nearest(Tick::from_seconds_f64(required("start", 0.0, 43200.0)?));
        let end = rate.snap_nearest(Tick::from_seconds_f64(required("end", 0.0, 43200.0)?));
        let scale = required("scale", 1.0, 10000.0)?;
        if end <= start {
            return Err(bad(CMD, "Picture punch is empty"));
        }
        let entry = occurrences.entry(id).or_insert_with(|| (scale, Vec::new()));
        if entry.0 != scale || entry.1.iter().any(|(a, b)| start < *b && end > *a) {
            return Err(bad(CMD, "Repeated Picture punch ID"));
        }
        entry.1.push((start, end));
    }
    let mut camera = p.clone();
    camera.as_object_mut().ok_or_else(|| bad(CMD, "Invalid Picture request"))?.remove("bundle");
    crate::podcast_sources::atomic(s, "Apply original Picture", |work| {
        let result = apply_camera(work, &camera)?;
        for (group, overlays) in &groups {
            work.execute("podcast.episode.placePanelMedia", json!({"group":group,"mode":"replace","overlays":overlays}))?;
        }
        for punch in punches {
            spans_impl(
                work,
                &json!({"segments":[{"start":punch["start"],"end":punch["end"],"scale":punch["scale"]}],"multiply":true,"ids":[punch["id"]]}),
                true,
            )?;
        }
        refresh_picture_clip_ids(work, seq)?;
        work.execute("podcast.episode.savePanelState", json!({"overrides":{"activeComp":active}}))?;
        Ok(result)
    })
}
fn apply(s: &mut Session, p: &Value) -> Result<Value> {
    if let Some(bundle) = p.get("bundle") {
        return apply_bundle(s, p, bundle);
    }
    apply_camera(s, p)
}
fn apply_camera(s: &mut Session, p: &Value) -> Result<Value> {
    let seq = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    if !s.project.podcast_episodes.contains_key(&seq) {
        return Err(bad(CMD, "Import an episode first"));
    }
    let layers = p["layers"].as_array().filter(|a| !a.is_empty() && a.len() <= 24).ok_or_else(|| bad(CMD, "Picture requires 1–24 layers"))?;
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?.clone();
    let end = q.duration();
    let mut prepared = Vec::new();
    for layer in layers {
        let source_file = layer["srcFile"].as_str().filter(|s| !s.is_empty());
        let track = source_file
            .and_then(|name| {
                q.video_tracks.iter().find(|t| {
                    t.items.iter().any(|c| {
                        s.project.item(c.item).and_then(|i| i.as_media()).is_some_and(
                            |m| matches!(&m.media,MediaRef::File{path} if std::path::Path::new(path).file_name().and_then(|n|n.to_str())==Some(name)),
                        )
                    })
                })
            })
            .or_else(|| layer["srcTrack"].as_u64().and_then(|n| q.video_tracks.get(n as usize)))
            .ok_or_else(|| bad(CMD, "Camera track is missing"))?;
        if track.locked {
            return Err(bad(CMD, "Unlock camera tracks before applying Picture"));
        }
        if track.items.is_empty() {
            return Err(bad(CMD, "Camera track has no media"));
        }
        let spec = &layer["spec"];
        let scale = number(spec, "scale", 100.0, 1.0, 10000.0)?;
        let x = number(spec, "x", 0.5, -5.0, 5.0)?;
        let y = number(spec, "y", 0.5, -5.0, 5.0)?;
        let crop = [
            number(spec, "cropL", 0.0, 0.0, 100.0)?,
            number(spec, "cropR", 0.0, 0.0, 100.0)?,
            number(spec, "cropT", 0.0, 0.0, 100.0)?,
            number(spec, "cropB", 0.0, 0.0, 100.0)?,
        ];
        if crop[0] + crop[1] >= 100.0 || crop[2] + crop[3] >= 100.0 {
            return Err(bad(CMD, "Camera crop removes the whole picture"));
        }
        let intervals = layer["on"].as_array().filter(|a| a.len() <= 10000).ok_or_else(|| bad(CMD, "Invalid shot intervals"))?;
        let mut spans = Vec::new();
        let mut previous = Tick::ZERO;
        for interval in intervals {
            let vals = interval.as_array().filter(|a| a.len() == 2).ok_or_else(|| bad(CMD, "Shot requires start/end"))?;
            let a = vals[0].as_f64().filter(|n| n.is_finite() && *n >= 0.0 && *n <= 43200.0).ok_or_else(|| bad(CMD, "Invalid shot start"))?;
            let b = vals[1].as_f64().filter(|n| n.is_finite() && *n >= 0.0 && *n <= 43200.0).ok_or_else(|| bad(CMD, "Invalid shot end"))?;
            let a = q.settings.frame_rate.snap_nearest(Tick::from_seconds_f64(a)).min(end);
            let b = q.settings.frame_rate.snap_nearest(Tick::from_seconds_f64(b)).min(end);
            if b <= a || a < previous {
                return Err(bad(CMD, "Shot intervals overlap or are empty"));
            }
            previous = b;
            spans.push(TimeRange::from_bounds(a, b));
        }
        prepared.push((track.clone(), source_file.map(str::to_owned), scale, x, y, crop, spans, layer["background"].as_str().map(str::to_owned)));
    }
    crate::podcast_sources::atomic(s, "Apply original Picture composition", |work| {
        let old: Value = work
            .project
            .podcast_episodes
            .get(&seq)
            .and_then(|r| r.documents.get("native-panel-picture.json"))
            .map(|s| serde_json::from_str(s))
            .transpose()
            .map_err(|e| bad(CMD, e.to_string()))?
            .unwrap_or_else(|| json!({}));
        let old_tracks: Vec<_> = old["tracks"].as_array().into_iter().flatten().filter_map(Value::as_u64).map(TrackId).collect();
        if !old_tracks.is_empty() && old.get("clipIds").is_none() {
            return Err(bad(CMD, "Cannot identify older Picture clips safely; reapply stopped to preserve edits"));
        }
        let old_clips: std::collections::BTreeSet<_> = old["clipIds"].as_array().into_iter().flatten().filter_map(Value::as_u64).collect();
        let overlay_clips = overlay_clip_ids(work, seq)?;
        let mut images = std::collections::BTreeMap::new();
        for (_, _, _, _, _, _, _, path) in &prepared {
            if let Some(path) = path
                && !images.contains_key(path)
            {
                let record = work.project.podcast_episodes.get(&seq).ok_or(EngineError::NoSequence)?;
                let resolved = crate::project_manager::collected_asset(&work.project, &record.package_path, path);
                let item = crate::commands::import_streamed(work, resolved.as_deref().unwrap_or(path), None)?;
                if !work.project.item(item).is_some_and(|i| i.has_video()) {
                    return Err(bad(CMD, "Background has no image"));
                }
                images.insert(path.clone(), item);
            }
        }
        work.edit("Compose camera tracks", |pr, _| {
            let mut dest = pr.sequence(seq).ok_or(EngineError::NoSequence)?.clone();
            let previous_camera_names: Vec<_> = old["cameraTracks"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_u64)
                .map(|id| dest.video_tracks.iter().find(|track| track.id.0 == id).map(|track| track.name.clone()))
                .collect();
            if dest.video_tracks.iter().any(|t| t.locked && old_tracks.contains(&t.id)) {
                return Err(bad(CMD, "Unlock the previous Picture tracks"));
            }
            let mut retained = Vec::new();
            for mut track in dest.video_tracks.drain(..) {
                if old_tracks.contains(&track.id) {
                    if track.items.iter().any(|clip| !old_clips.contains(&clip.id.0) && !overlay_clips.contains(&clip.id.0)) {
                        return Err(bad(CMD, "The previous Picture track has unregistered clips; move them before reapplying"));
                    }
                    track.items.retain(|clip| overlay_clips.contains(&clip.id.0));
                    assembly_edit::remove_orphan_transitions(&mut track);
                    if track.items.is_empty() {
                        continue;
                    }
                }
                retained.push(track);
            }
            dest.video_tracks = retained;
            // A fresh single-camera sequence starts with an unused default V2.
            // Remove it only before the first Picture pass, when no other video
            // lanes or index-based camera references can be displaced.
            if old_tracks.is_empty()
                && prepared.len() == 1
                && dest.video_tracks.len() == 2
                && dest.video_tracks[0].id == prepared[0].0.id
                && dest.video_tracks[1] == Track::new(dest.video_tracks[1].id, TrackKind::Video, "Video 2".into())
            {
                dest.video_tracks.pop();
            }
            let mut tracks = Vec::new();
            let mut camera_tracks = Vec::new();
            let mut framed = 0;
            for (index, (source, source_file, scale, x, y, crop, spans, path)) in prepared.iter().enumerate() {
                if let Some(t) = dest.video_tracks.iter_mut().find(|t| t.id == source.id) {
                    if let Some(name) = source_file {
                        t.enabled = true;
                        for clip in &mut t.items {
                            if pr.item(clip.item).and_then(|item| item.as_media()).is_some_and(|media| {
                                matches!(&media.media, MediaRef::File { path } if std::path::Path::new(path).file_name().and_then(|part| part.to_str()) == Some(name))
                            }) {
                                clip.enabled = false;
                            }
                        }
                    } else {
                        t.enabled = false;
                    }
                    if !t.enabled || t.items.iter().all(|clip| !clip.enabled) {
                        let generated = if prepared.len() == 1 { "Camera — original backup".into() } else { format!("Camera {} — original backup", index + 1) };
                        let imported = source.items.iter().find_map(|clip| pr.item(clip.item).map(|item| item.name.as_str()));
                        if t.name == generated || imported == Some(t.name.as_str()) || t.name == format!("Video {}", index + 1) {
                            t.name = generated;
                        }
                    }
                }
                if let Some(path) = path {
                    let item = *images.get(path).ok_or_else(|| bad(CMD, "Background missing"))?;
                    let mut bg = Track::new(TrackId(pr.alloc_id()), TrackKind::Video, "Picture backdrop".into());
                    for range in spans {
                        let mut c = pr
                            .make_track_item(item, TrackKind::Video, range.start, TimeRange::new(Tick::ZERO, range.duration), dest.settings.frame_rate)
                            .ok_or_else(|| bad(CMD, "Invalid background"))?;
                        c.scale_to_frame = true;
                        let dimensions = pr
                            .item(item)
                            .and_then(|i| i.as_media())
                            .and_then(|m| m.info.video.as_ref())
                            .map(|v| (v.width, v.height))
                            .ok_or_else(|| bad(CMD, "Background dimensions missing"))?;
                        for effect in &mut c.effects {
                            assembly_project::resolve_auto_points(effect, (dest.settings.width, dest.settings.height), dimensions);
                        }
                        bg.items.push(c);
                    }
                    tracks.push(bg);
                }
                let generated = if prepared.len() == 1 { "Camera — edited".into() } else { format!("Camera {} — edited", index + 1) };
                let name = previous_camera_names.get(index).and_then(|name| name.as_ref()).filter(|name| *name != &generated).cloned().unwrap_or(generated);
                let mut t = Track::new(TrackId(pr.alloc_id()), TrackKind::Video, name);
                for span in spans {
                    for clip in &source.items {
                        if source_file.as_deref().is_some_and(|name| {
                            !pr.item(clip.item).and_then(|item| item.as_media()).is_some_and(|media| {
                                matches!(&media.media, MediaRef::File { path } if std::path::Path::new(path).file_name().and_then(|part| part.to_str()) == Some(name))
                            })
                        }) {
                            continue;
                        }
                        if let Some(mut c) = assembly_edit::through::clip_item_to(clip, *span) {
                            c.id = assembly_project::ClipId(pr.alloc_id());
                            c.link = None;
                            c.group = None;
                            c.enabled = true;
                            c.scale_to_frame = false;
                            let video = pr
                                .item(c.item)
                                .and_then(|i| i.as_media())
                                .and_then(|m| m.info.video.as_ref())
                                .ok_or_else(|| bad(CMD, "Camera media has no video"))?;
                            // in sequence pixels (footage with non-square pixels)
                            let (vw, vh) = assembly_render::layer_size(pr, &dest, c.item).unwrap_or((video.width, video.height));
                            let anchor = assembly_geom::Vec2::new(vw as f64 / 2.0, vh as f64 / 2.0);
                            set(&mut c, "motion", "anchor", ParamValue::Vec2(anchor))?;
                            set(&mut c, "motion", "scale", ParamValue::Float(*scale))?;
                            set(
                                &mut c,
                                "motion",
                                "position",
                                ParamValue::Vec2(assembly_geom::Vec2::new(*x * dest.settings.width as f64, *y * dest.settings.height as f64)),
                            )?;
                            for (key, value) in ["left", "right", "top", "bottom"].iter().zip(crop) {
                                set(&mut c, "crop", key, ParamValue::Float(*value))?;
                            }
                            t.items.push(c);
                            framed += 1;
                        }
                    }
                }
                t.sort();
                camera_tracks.push(t.id.0);
                tracks.push(t);
            }
            let track_ids: Vec<_> = tracks.iter().map(|t| t.id.0).collect();
            let clip_ids: Vec<_> = tracks.iter().flat_map(|t| t.items.iter().map(|clip| clip.id.0)).collect();
            // Composed cameras sit above source cameras and below existing panel overlays.
            let receipts: Value = pr
                .podcast_episodes
                .get(&seq)
                .and_then(|r| r.documents.get("native-panel-media.json"))
                .map(|s| serde_json::from_str(s))
                .transpose()
                .map_err(|e| bad(CMD, e.to_string()))?
                .unwrap_or_else(|| json!({}));
            let overlay_ids: Vec<_> = receipts
                .as_object()
                .into_iter()
                .flat_map(|o| o.values())
                .flat_map(|v| v.as_array().into_iter().flatten())
                .flat_map(crate::podcast_panel_media::clip_ids)
                .collect();
            let at = dest.video_tracks.iter().position(|t| t.items.iter().any(|c| overlay_ids.contains(&c.id.0))).unwrap_or(dest.video_tracks.len());
            dest.video_tracks.splice(at..at, tracks);
            dest.check().map_err(EngineError::Other)?;
            *pr.sequence_mut(seq).ok_or(EngineError::NoSequence)? = dest;
            pr.podcast_episodes.get_mut(&seq).ok_or(EngineError::NoSequence)?.documents.insert(
                "native-panel-picture.json".into(),
                json!({"tracks":track_ids,"clipIds":clip_ids,"cameraTracks":camera_tracks,"recipe":p,"framed":framed}).to_string().into(),
            );
            Ok(json!({"ok":true,"framed":framed,"tracksTouched":prepared.len(),"positioned":framed,"failed":0}))
        })
    })
}
fn spans(s: &mut Session, p: &Value) -> Result<Value> {
    spans_impl(s, p, false)
}
fn spans_impl(s: &mut Session, p: &Value, picture_only: bool) -> Result<Value> {
    let seq = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let rows = p["segments"].as_array().filter(|a| a.len() <= 2000).ok_or_else(|| bad(CMD, "Invalid camera spans"))?;
    let mut segments = Vec::new();
    let mut end = Tick::ZERO;
    for spec in rows {
        let a = number(spec, "start", 0.0, 0.0, 43200.0)?;
        let b = number(spec, "end", 0.0, 0.0, 43200.0)?;
        let a = q.settings.frame_rate.snap_nearest(Tick::from_seconds_f64(a));
        let b = q.settings.frame_rate.snap_nearest(Tick::from_seconds_f64(b)).min(q.duration());
        if a < end || b <= a {
            return Err(bad(CMD, "Camera spans overlap or are empty"));
        }
        end = b;
        let scale = number(spec, "scale", 100.0, 1.0, 10000.0)?;
        let x = number(spec, "x", 0.5, -5.0, 5.0)?;
        let y = number(spec, "y", 0.5, -5.0, 5.0)?;
        let crop = [
            number(spec, "cropL", 0.0, 0.0, 100.0)?,
            number(spec, "cropR", 0.0, 0.0, 100.0)?,
            number(spec, "cropT", 0.0, 0.0, 100.0)?,
            number(spec, "cropB", 0.0, 0.0, 100.0)?,
        ];
        if crop[0] + crop[1] >= 100.0 || crop[2] + crop[3] >= 100.0 {
            return Err(bad(CMD, "Camera crop removes the whole picture"));
        }
        segments.push((TimeRange::from_bounds(a, b), scale, x, y, crop));
    }
    let multiply = p["multiply"] == true;
    let ids: Vec<String> = p.get("ids").map(|v| serde_json::from_value(v.clone())).transpose().map_err(|_| bad(CMD, "Invalid punch IDs"))?.unwrap_or_default();
    if ids.len() > 2000 {
        return Err(bad(CMD, "Too many punch IDs"));
    }
    if !ids.is_empty() {
        let r = s.project.podcast_episodes.get(&seq).ok_or_else(|| bad(CMD, "Import an episode first"))?;
        let sheet: Value =
            serde_json::from_str(r.documents.get("edits.json").ok_or_else(|| bad(CMD, "Missing decisions"))?).map_err(|e| bad(CMD, e.to_string()))?;
        for id in &ids {
            if id.len() > 256
                || (!picture_only && r.applied_decisions.contains(id))
                || !sheet["edits"].as_array().into_iter().flatten().any(|e| e["id"] == *id && e["kind"] == "punch_in" && e["status"] == "approved")
            {
                return Err(bad(CMD, "Punch decision changed or was already applied"));
            }
        }
    }
    let receipts: Value = s
        .project
        .podcast_episodes
        .get(&seq)
        .and_then(|r| r.documents.get("native-panel-media.json"))
        .and_then(|v| serde_json::from_str(v).ok())
        .unwrap_or_default();
    let overlays: std::collections::BTreeSet<_> = receipts
        .as_object()
        .into_iter()
        .flat_map(|v| v.values())
        .flat_map(|v| v.as_array().into_iter().flatten())
        .flat_map(crate::podcast_panel_media::clip_ids)
        .collect();
    let picture_tracks: Option<std::collections::BTreeSet<_>> = if picture_only {
        let receipt: Value = s
            .project
            .podcast_episodes
            .get(&seq)
            .and_then(|r| r.documents.get("native-panel-picture.json"))
            .map(|s| serde_json::from_str(s))
            .transpose()
            .map_err(|e| bad(CMD, e.to_string()))?
            .ok_or_else(|| bad(CMD, "Picture tracks are missing"))?;
        Some(
            receipt["cameraTracks"]
                .as_array()
                .filter(|a| !a.is_empty())
                .ok_or_else(|| bad(CMD, "Picture camera tracks are missing"))?
                .iter()
                .map(|v| v.as_u64().ok_or_else(|| bad(CMD, "Invalid Picture camera track")))
                .collect::<Result<_>>()?,
        )
    } else {
        None
    };
    s.edit("Reframe original camera spans", |pr, _| {
        let mut q = pr.sequence(seq).ok_or(EngineError::NoSequence)?.clone();
        let mut posed = 0;
        for track in &mut q.video_tracks {
            if !track.enabled || picture_tracks.as_ref().is_some_and(|ids| !ids.contains(&track.id.0)) {
                continue;
            }
            let mut clips = Vec::new();
            for c in &track.items {
                if overlays.contains(&c.id.0) || pr.podcast_graphics.contains_key(&c.item) {
                    clips.push(c.clone());
                    continue;
                }
                let mut bounds = vec![c.start, c.end()];
                for (r, _, _, _, _) in &segments {
                    for t in [r.start, r.end()] {
                        if t > c.start && t < c.end() {
                            bounds.push(t);
                        }
                    }
                }
                bounds.sort();
                bounds.dedup();
                for pair in bounds.windows(2) {
                    let span = TimeRange::from_bounds(pair[0], pair[1]);
                    let mut part = assembly_edit::through::clip_item_to(c, span).ok_or_else(|| bad(CMD, "Invalid camera span"))?;
                    if bounds.len() > 2 {
                        part.id = assembly_project::ClipId(pr.alloc_id());
                        part.link = None;
                        part.group = None;
                    }
                    if let Some((_, scale, x, y, crop)) = segments.iter().find(|(r, _, _, _, _)| span.start >= r.start && span.end() <= r.end()) {
                        if track.locked {
                            return Err(bad(CMD, "Unlock camera tracks first"));
                        }
                        let video = pr
                            .item(c.item)
                            .and_then(|i| i.as_media())
                            .and_then(|m| m.info.video.as_ref())
                            .ok_or_else(|| bad(CMD, "Camera media unavailable"))?;
                        let (vw, vh) = pr.sequence(seq).and_then(|q0| assembly_render::layer_size(pr, q0, c.item)).unwrap_or((video.width, video.height));
                        if multiply {
                            let base = part.effect("motion").and_then(|e| e.param("scale")).and_then(|p| p.value.as_f64()).unwrap_or(100.0);
                            set(&mut part, "motion", "scale", ParamValue::Float(base * scale / 100.0))?;
                        } else {
                            part.scale_to_frame = false;
                            set(&mut part, "motion", "anchor", ParamValue::Vec2(assembly_geom::Vec2::new(vw as f64 / 2.0, vh as f64 / 2.0)))?;
                            set(&mut part, "motion", "scale", ParamValue::Float(*scale))?;
                            set(
                                &mut part,
                                "motion",
                                "position",
                                ParamValue::Vec2(assembly_geom::Vec2::new(x * q.settings.width as f64, y * q.settings.height as f64)),
                            )?;
                            for (key, value) in ["left", "right", "top", "bottom"].iter().zip(crop) {
                                set(&mut part, "crop", key, ParamValue::Float(*value))?;
                            }
                        }
                        posed += 1;
                    }
                    clips.push(part);
                }
            }
            track.items = clips;
            assembly_edit::remove_orphan_transitions(track);
        }
        q.check().map_err(EngineError::Other)?;
        *pr.sequence_mut(seq).ok_or(EngineError::NoSequence)? = q;
        if posed > 0
            && let Some(r) = pr.podcast_episodes.get_mut(&seq)
        {
            for id in &ids {
                if !r.applied_decisions.contains(id) {
                    r.applied_decisions.push(id.clone());
                }
            }
        }
        Ok(json!({"ok":true,"posed":posed,"scaled":posed,"failed":0}))
    })
}

pub fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: "podcast.episode.reframePanelSpans",
            label: "Reframe original camera spans",
            menu: &[],
            shortcut: None,
            params: "{segments,multiply?}",
            enabled: always,
            run: spans,
            journal: true,
        },
        CommandSpec {
            id: CMD,
            label: "Apply original Picture composition",
            menu: &[],
            shortcut: None,
            params: "{layers:[{srcTrack,srcFile?,spec,on,background?}],bundle?:{activeComp,sidebar,frame,chapters,punches,expectedSequence,expectedRevision}}",
            enabled: always,
            run: apply,
            journal: true,
        },
    ]
}
