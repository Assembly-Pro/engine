//! Original panel raster assets are native media, with recipes retained for regeneration.
//! Placement is atomic; generated files are owned by the host, never the episode package.
use crate::{
    EngineError, Result, Session,
    commands::{CommandSpec, always, bad},
};
use assembly_project::{ItemId, MediaRef};
use assembly_time::{FrameRate, Tick};
use serde_json::{Value, json};
use std::collections::BTreeSet;
const CMD: &str = "podcast.episode.placePanelMedia";
fn text<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v[key].as_str().filter(|s| !s.is_empty() && s.len() <= 4096).ok_or_else(|| bad(CMD, format!("Missing {key}")))
}
fn time(v: &Value, key: &str) -> Result<Tick> {
    v[key].as_f64().filter(|n| n.is_finite() && (0.0..=43200.0).contains(n)).map(Tick::from_seconds_f64).ok_or_else(|| bad(CMD, format!("Invalid {key}")))
}
pub(crate) fn clip_ids(asset: &Value) -> impl Iterator<Item = u64> + '_ {
    asset["clip"].as_u64().into_iter().chain(asset["children"].as_array().into_iter().flatten().filter_map(Value::as_u64))
}
/// Keep exact native split descendants in the existing receipt, in the same undo step.
pub(crate) fn razor(s: &mut Session, label: &str, split: impl FnOnce(&mut Session) -> Result<Vec<assembly_project::ClipId>>) -> Result<Value> {
    let seq = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    if !s
        .project
        .podcast_episodes
        .get(&seq)
        .is_some_and(|r| r.documents.contains_key("native-panel-media.json") || r.documents.contains_key("native-panel-picture.json"))
    {
        return Ok(json!({"cuts":split(s)?.len()}));
    }
    crate::podcast_sources::atomic(s, label, |work| {
        let before = work.active_sequence().ok_or(EngineError::NoSequence)?.clone();
        let added = split(work)?;
        let mut lineage = Vec::new();
        for right in &added {
            // Native text-caption splits are not media clips and have no panel receipt.
            let Some((track, clip)) = work.active_sequence().and_then(|q| q.find_item(*right)) else { continue };
            let Some(parent) = before.track(track).and_then(|t| t.items.iter().find(|c| c.start < clip.start && clip.start < c.end())) else { continue };
            lineage.push((parent.id, *right));
        }
        retain_fragments(work, seq, &lineage)?;
        Ok(json!({"cuts":added.len()}))
    })
}
/// Persist exact native edit lineage; callers wrap the edit and this update atomically.
pub(crate) fn retain_fragments(
    work: &mut Session,
    seq: assembly_project::ItemId,
    lineage: &[(assembly_project::ClipId, assembly_project::ClipId)],
) -> Result<()> {
    crate::podcast_panel::retain_picture_fragments(work, seq, lineage)?;
    let Some(document) = work.project.podcast_episodes.get(&seq).and_then(|episode| episode.documents.get("native-panel-media.json")) else { return Ok(()) };
    let mut receipts: Value = serde_json::from_str(document).map_err(|e| bad(CMD, e.to_string()))?;
    let mut changed = false;
    for (parent, child) in lineage {
        for group in receipts.as_object_mut().ok_or_else(|| bad(CMD, "Invalid panel receipts"))?.values_mut() {
            for asset in group.as_array_mut().into_iter().flatten() {
                if clip_ids(asset).any(|id| id == parent.0) {
                    let mut children = asset["children"].as_array().cloned().unwrap_or_default();
                    if !children.iter().any(|id| id.as_u64() == Some(child.0)) {
                        children.push(json!(child.0));
                        asset["children"] = json!(children);
                        changed = true;
                    }
                }
            }
        }
    }
    if changed {
        work.edit("Retain panel split fragments", |project, _| {
            project
                .podcast_episodes
                .get_mut(&seq)
                .ok_or(EngineError::NoSequence)?
                .documents
                .insert("native-panel-media.json".into(), receipts.to_string().into());
            Ok(())
        })?;
    }
    Ok(())
}

fn has_live_native_fragment(s: &Session, receipt: &Value) -> bool {
    receipt["item"].as_u64().map(ItemId).is_some_and(|item| {
        s.project.item(item).is_some_and(|source| source.has_video())
            && s.active_sequence().is_some_and(|q| {
                q.video_tracks.iter().any(|track| {
                    track.enabled && track.items.iter().any(|clip| clip.enabled && clip.item == item && clip_ids(receipt).any(|id| id == clip.id.0))
                })
            })
    })
}

fn same_mapping(asset: &Value, start: Tick, end: Tick, source_in: Tick) -> bool {
    time(asset, "start").is_ok_and(|value| value == start)
        && time(asset, "end").is_ok_and(|value| value == end)
        && asset.get("sourceIn").map(|_| time(asset, "sourceIn")).transpose().is_ok_and(|value| value.unwrap_or(Tick::ZERO) == source_in)
}

fn same_host_segments(receipts: &Value, group: &str, request: &Value) -> bool {
    request.get("hostSegments").is_none_or(|segments| {
        segments.as_array().is_some_and(|incoming| {
            incoming.is_empty() || receipts["_hostSegments"][group].as_array().is_some_and(|saved| incoming.iter().all(|segment| saved.contains(segment)))
        })
    })
}

fn place(s: &mut Session, p: &Value) -> Result<Value> {
    let seq = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    if !s.project.podcast_episodes.contains_key(&seq) {
        return Err(bad(CMD, "Import an episode first"));
    }
    if (p.get("expectedSequence").is_some() || p.get("expectedRevision").is_some())
        && (p["expectedSequence"].as_u64() != Some(seq.0) || p["expectedRevision"].as_u64() != Some(s.revision))
    {
        return Err(bad(CMD, "The panel project changed; refresh before placing media"));
    }
    let group = text(p, "group")?;
    if !matches!(
        group,
        "background" | "gfx" | "captions" | "brand" | "broll" | "sidebar" | "frame" | "chapter" | "clip-cards" | "clip-outro" | "clip-lane" | "teaser"
    ) {
        return Err(bad(CMD, "Unknown media group"));
    }
    let caption_track = match p.get("captionTrack") {
        None => false,
        Some(Value::Bool(value)) if matches!(group, "captions" | "teaser") => *value,
        _ => return Err(bad(CMD, "captionTrack requires a captions or teaser group and a boolean")),
    };
    let replace = match p["mode"].as_str().unwrap_or("replace") {
        "replace" => true,
        "upsert" => false,
        _ => return Err(bad(CMD, "Invalid placement mode")),
    };
    let overlays = p["overlays"].as_array().filter(|a| a.len() <= 20000).ok_or_else(|| bad(CMD, "Too many overlays"))?;
    if p.to_string().len() > 16 * 1024 * 1024 {
        return Err(bad(CMD, "Placement data exceeds 16 MiB"));
    }
    let mut ids = std::collections::BTreeSet::new();
    let mut prepared = Vec::new();
    let mut source_scenes = std::collections::BTreeMap::new();
    let mut prior_caption_boundary: Option<(f64, Tick)> = None;
    for asset in overlays {
        let id = text(asset, "id")?;
        if id.len() > 256 || !ids.insert(id.to_owned()) {
            return Err(bad(CMD, "Invalid or repeated overlay ID"));
        }
        let mut start = time(asset, "start")?;
        let mut end = time(asset, "end")?;
        if matches!(group, "frame" | "sidebar" | "chapter") {
            let rate = s.active_sequence().ok_or(EngineError::NoSequence)?.settings.frame_rate;
            start = rate.snap_nearest(start);
            end = rate.snap_nearest(end);
        }
        if caption_track
            && group == "captions"
            && let Some((previous_end, prior_end)) = prior_caption_boundary
        {
            // Adjacent panel blocks sometimes differ by a few floating-point
            // ticks. Use one exact boundary so reapplying them stays on C1.
            let seam = asset["start"].as_f64().is_some_and(|next_start| (previous_end - next_start).abs() <= 0.001);
            if seam && start < prior_end && prior_end - start <= s.active_sequence().ok_or(EngineError::NoSequence)?.settings.frame_rate.frame_duration() {
                start = prior_end;
            }
        }
        if end <= start {
            return Err(bad(CMD, "Overlay is empty"));
        }
        if caption_track && s.active_sequence().is_some_and(|q| end - start < q.settings.frame_rate.frame_duration()) {
            return Err(bad(CMD, "A caption must last at least one frame"));
        }
        let source_in = asset.get("sourceIn").map(|_| time(asset, "sourceIn")).transpose()?.unwrap_or(Tick::ZERO);
        let scene = asset.get("scene").map(|scene| crate::podcast_scene::convert(s, scene, "Original generated graphic")).transpose()?;
        if scene.is_some()
            && let Some(source) = asset["sourceId"].as_str()
            && source_scenes.insert(source, &asset["scene"]).is_some_and(|prior| prior != &asset["scene"])
        {
            return Err(bad(CMD, "One generated source must use the same full scene across its cut windows"));
        }
        if caption_track && scene.is_some() {
            return Err(bad(CMD, "Caption tracks require original rendered caption media"));
        }
        if scene.is_some() && source_in + (end - start) > time(&asset["scene"], "duration")? {
            return Err(bad(CMD, "Editable graphic source window exceeds its composition duration"));
        }
        if scene.is_none() {
            let path = text(asset, "assetPath")?;
            if !std::path::Path::new(path).is_absolute() {
                return Err(bad(CMD, "Overlay needs an absolute media path"));
            }
        }
        let mut asset = asset.clone();
        if let Some(fields) = asset.as_object_mut() {
            fields.remove("cameraCells");
        }
        if let Some(host) = asset.get_mut("recipe").and_then(|recipe| recipe.get_mut("hostImage")).and_then(Value::as_object_mut) {
            host.insert("presentation".into(), json!("full_takeover"));
            host.remove("corner");
        }
        prior_caption_boundary = asset["end"].as_f64().map(|raw| (raw, end));
        prepared.push((asset, start, end, scene, source_in));
    }
    if let Some(clear) = p.get("clearIds") {
        for id in clear.as_array().filter(|a| a.len() <= 20000).ok_or_else(|| bad(CMD, "Invalid clear IDs"))? {
            ids.insert(id.as_str().filter(|s| s.len() <= 256).ok_or_else(|| bad(CMD, "Invalid clear ID"))?.into());
        }
    }
    // Clip completion belongs to placement history, not a later browser preference save.
    // Accept only named candidate identities; derive completion and preserve native choices.
    let completion: Vec<_> = [("clipCaptionId", "captions", "caps"), ("clipCardId", "clip-cards", "card"), ("clipOutroId", "clip-outro", "outro")]
        .into_iter()
        .filter_map(|(key, group, field)| p.get(key).map(|candidate| (candidate, group, field)))
        .collect();
    if completion.len() > 1 {
        return Err(bad(CMD, "Place only one clip completion action at a time"));
    }
    let completion_state = if let Some((candidate, expected_group, field)) = completion.first() {
        let candidate = candidate.as_str().filter(|id| !id.is_empty() && id.len() <= 256).ok_or_else(|| bad(CMD, "Invalid clip completion identity"))?;
        if group != *expected_group || !replace || overlays.is_empty() {
            return Err(bad(CMD, "Clip completion requires its matching replacement media"));
        }
        let record = &s.project.podcast_episodes[&seq];
        if record.source_sequence.is_none() {
            return Err(bad(CMD, "Open the built clip before applying its media"));
        }
        let sheet: Value = serde_json::from_str(record.documents.get("edits.json").ok_or_else(|| bad(CMD, "Missing episode identity"))?)
            .map_err(|e| bad(CMD, e.to_string()))?;
        let episode = sheet["episode"]["id"].as_str().ok_or_else(|| bad(CMD, "Missing episode identity"))?;
        let key = format!("ct-clips:{episode}");
        let panel: Value = serde_json::from_str(record.documents.get("panel-state.json").ok_or_else(|| bad(CMD, "Missing built clip state"))?)
            .map_err(|e| bad(CMD, e.to_string()))?;
        let mut clips: Value =
            serde_json::from_str(panel[&key].as_str().ok_or_else(|| bad(CMD, "Missing built clip state"))?).map_err(|e| bad(CMD, e.to_string()))?;
        if clips["seqs"][candidate].as_str() != s.project.item(seq).map(|item| item.name.as_str()) {
            return Err(bad(CMD, "The built clip changed; refresh before applying media"));
        }
        let state = clips.as_object_mut().ok_or_else(|| bad(CMD, "Invalid built clip state"))?;
        let completed = state.entry(*field).or_insert_with(|| json!({})).as_object_mut().ok_or_else(|| bad(CMD, "Invalid clip completion state"))?;
        completed.insert(candidate.to_owned(), if *field == "caps" { json!(prepared.len()) } else { json!(true) });
        Some(json!({"panelState":{(key):clips.to_string()}}))
    } else {
        None
    };
    // Identical native generations retain manual edits, selection and history exactly.
    if !prepared.is_empty() && completion_state.is_none() {
        let receipts: Value = s.project.podcast_episodes[&seq]
            .documents
            .get("native-panel-media.json")
            .map(|raw| serde_json::from_str(raw))
            .transpose()
            .map_err(|e| bad(CMD, e.to_string()))?
            .unwrap_or_else(|| json!({}));
        let old = receipts[group].as_array().cloned().unwrap_or_default();
        let same_host_segments = same_host_segments(&receipts, group, p);
        if same_host_segments
            && (!replace || old.len() == prepared.len())
            && ids.len() == prepared.len()
            && prepared.iter().all(|(asset, start, end, scene, source_in)| {
                scene.is_some()
                    && old.iter().any(|prior| {
                        prior["id"] == asset["id"]
                            && prior["sourceId"] == asset["sourceId"]
                            && same_mapping(prior, *start, *end, *source_in)
                            && prior["item"]
                                .as_u64()
                                .and_then(|id| s.project.podcast_graphics.get(&ItemId(id)))
                                .is_some_and(|graphic| crate::podcast_scene::metadata(graphic)["recipe"] == asset["scene"])
                    })
            })
        {
            if prepared
                .iter()
                .any(|(asset, ..)| old.iter().find(|prior| prior["id"] == asset["id"]).is_none_or(|receipt| !has_live_native_fragment(s, receipt)))
            {
                return Err(bad(CMD, "Editable graphic has no enabled owned timeline fragments; restore or enable it explicitly before reapplying"));
            }
            return Ok(json!({"ok":true,"placed":prepared.len(),"cleared":0,"failed":0,"missing":[],
                "survivors":prepared.iter().map(|(asset, ..)| asset["id"].clone()).collect::<Vec<_>>(),
                "trackIndex":s.active_sequence().ok_or(EngineError::NoSequence)?.video_tracks.len().saturating_sub(1)}));
        }
    }
    crate::podcast_sources::atomic(s, "Place original panel media", |work| {
        let record = work.project.podcast_episodes.get(&seq).ok_or(EngineError::NoSequence)?;
        let mut receipts: Value = record
            .documents
            .get("native-panel-media.json")
            .map(|s| serde_json::from_str(s))
            .transpose()
            .map_err(|e| bad(CMD, e.to_string()))?
            .unwrap_or_else(|| json!({}));
        let old = receipts[group].as_array().cloned().unwrap_or_default();
        let same_host_segments = same_host_segments(&receipts, group, p);
        let mut removed = Vec::new();
        let mut removed_primary = BTreeSet::new();
        let mut child_tracks = std::collections::BTreeSet::new();
        let mut retained = Vec::new();
        let mut caption_tracks = std::collections::BTreeSet::new();
        let mut reused = BTreeSet::new();
        for asset in old {
            if let Some(track) = asset["captionTrack"].as_u64() {
                caption_tracks.insert(assembly_project::TrackId(track));
            }
            caption_tracks.extend(asset["captionTracks"].as_array().into_iter().flatten().filter_map(Value::as_u64).map(assembly_project::TrackId));
            if replace || asset["id"].as_str().is_some_and(|id| ids.contains(id)) {
                if let Some(item) = asset["item"].as_u64().map(ItemId)
                    && let Some(graphic) = work.project.podcast_graphics.get(&item)
                    && let Some((incoming, start, end, Some(_), source_in)) = prepared.iter().find(|(incoming, ..)| incoming["id"] == asset["id"])
                {
                    if !has_live_native_fragment(work, &asset) {
                        return Err(bad(CMD, "Editable graphic has no enabled owned timeline fragments; restore or enable it explicitly before reapplying"));
                    }
                    if !same_mapping(&asset, *start, *end, *source_in) || asset["sourceId"] != incoming["sourceId"] {
                        return Err(bad(
                            CMD,
                            "Editable graphic timing or source identity changed; retain the existing composition and create a separate review version",
                        ));
                    }
                    let meta = crate::podcast_scene::metadata(graphic);
                    if meta["recipe"] != incoming["scene"] {
                        work.execute("podcast.graphic.importScene", json!({"item":item.0,"expectedRevision":meta["revision"],"scene":incoming["scene"]}))?;
                    }
                    let mut receipt = asset.clone();
                    // Native clip ownership and split lineage remain authoritative.
                    receipt["scene"] = incoming["scene"].clone();
                    if let Some(recipe) = incoming.get("recipe") {
                        receipt["recipe"] = recipe.clone();
                    }
                    reused.insert(text(incoming, "id")?.to_owned());
                    retained.push(receipt);
                    continue;
                }
                if asset["item"].as_u64().is_some_and(|item| work.project.podcast_graphics.contains_key(&ItemId(item)))
                    && prepared.iter().any(|(incoming, _, _, scene, _)| {
                        incoming["id"] == asset["id"] || (scene.is_some() && asset["sourceId"].is_string() && incoming["sourceId"] == asset["sourceId"])
                    })
                {
                    return Err(bad(CMD, "Editable graphic cut topology changed; retain its native fragments and create a separate review version"));
                }
                if let Some(item) = asset["item"].as_u64().map(assembly_project::ItemId)
                    && work.project.podcast_graphics.get(&item).is_some_and(crate::podcast_scene::has_manual_edits)
                {
                    return Err(bad(CMD, "Manual layer edits preserved; edit the existing composition or explicitly discard its edits before regenerating"));
                }
                if let Some(clip) = asset["clip"].as_u64() {
                    removed_primary.insert(clip);
                }
                removed.extend(clip_ids(&asset).map(assembly_project::ClipId));
                child_tracks.extend(asset["childTracks"].as_array().into_iter().flatten().filter_map(Value::as_u64));
            } else {
                retained.push(asset);
            }
        }
        if !reused.is_empty() && !same_host_segments {
            return Err(bad(CMD, "Camera framing changed; review Picture before regenerating editable graphics"));
        }
        let host_image =
            group == "broll" && prepared.iter().any(|(asset, _, _, _, _)| asset["recipe"]["hostImage"].is_object() || asset["element"] == "broll_image");
        let lane_name = match group {
            "frame" => Some("Lecture band"),
            "sidebar" => Some("Topic sidebar"),
            "chapter" => Some("Chapter cards"),
            "broll" if host_image => Some("Host illustration"),
            _ => None,
        };
        let foreground: BTreeSet<_> = ["sidebar", "frame", "chapter", "gfx", "broll"]
            .into_iter()
            .skip_while(|candidate| *candidate != group)
            .skip(1)
            .flat_map(|candidate| receipts[candidate].as_array().into_iter().flatten().flat_map(clip_ids))
            .collect();
        let mut overlay_lane = None;
        if !removed.is_empty() || reused.len() != prepared.len() {
            work.edit("Replace panel media group", |pr, _| {
                let new_lane = assembly_project::TrackId(pr.alloc_id());
                let q = pr.sequence_mut(seq).ok_or(EngineError::NoSequence)?;
                let previous_lane = if host_image {
                    q.video_tracks.iter().rposition(|t| t.items.iter().any(|c| removed_primary.contains(&c.id.0)))
                } else {
                    q.video_tracks.iter().position(|t| t.items.iter().any(|c| removed_primary.contains(&c.id.0)))
                };
                let previous_track = previous_lane.and_then(|i| q.video_tracks.get(i).map(|t| t.id));
                if q.video_tracks.iter().any(|t| t.locked && t.items.iter().any(|c| removed.contains(&c.id))) {
                    return Err(bad(CMD, "Unlock the previous overlay track first"));
                }
                if q.caption_tracks
                    .iter()
                    .any(|t| t.locked && t.captions.iter().any(|c| removed.contains(&c.id) || c.media.iter().any(|m| removed.contains(&m.id))))
                {
                    return Err(bad(CMD, "Unlock the previous caption track first"));
                }
                for t in &mut q.caption_tracks {
                    t.captions.retain(|c| !removed.contains(&c.id) && !c.media.iter().any(|m| removed.contains(&m.id)));
                }
                for t in &mut q.video_tracks {
                    t.items.retain(|c| !removed.contains(&c.id));
                    assembly_edit::remove_orphan_transitions(t);
                }
                q.video_tracks.retain(|t| !child_tracks.contains(&t.id.0) || !t.items.is_empty());
                q.prune_stacks();
                if let Some(name) = lane_name.filter(|_| !prepared.is_empty()) {
                    // Persistent chrome keeps its own lane on reapply, below foreground graphics.
                    // A user clip on the old lane is preserved; give the chrome a new lane instead.
                    let index = previous_track.and_then(|id| q.video_tracks.iter().position(|t| t.id == id && !t.locked && t.items.is_empty()));
                    let index = match index {
                        Some(i) => i,
                        None => {
                            let at = previous_lane
                                .unwrap_or_else(|| {
                                    q.video_tracks.iter().position(|t| t.items.iter().any(|c| foreground.contains(&c.id.0))).unwrap_or(q.video_tracks.len())
                                })
                                .min(q.video_tracks.len());
                            q.video_tracks.insert(at, assembly_project::Track::new(new_lane, assembly_project::TrackKind::Video, name.into()));
                            at
                        }
                    };
                    if let Some(track) = q.video_tracks.get_mut(index) {
                        if track.name.strip_prefix("Video ").is_some_and(|suffix| suffix.parse::<usize>().is_ok()) {
                            track.name = name.into();
                        }
                        overlay_lane = Some(track.id);
                    }
                }
                Ok(())
            })?;
        }
        let mut survivors = Vec::new();
        let mut shared_scenes = std::collections::BTreeMap::<String, (ItemId, Value)>::new();
        for receipt in &retained {
            if let (Some(source), Some(item)) = (receipt["sourceId"].as_str(), receipt["item"].as_u64())
                && let Some(graphic) = work.project.podcast_graphics.get(&ItemId(item))
            {
                shared_scenes.insert(source.to_owned(), (ItemId(item), crate::podcast_scene::metadata(graphic)["recipe"].clone()));
            }
        }
        for (asset, start, end, scene, source_in) in &prepared {
            if asset["id"].as_str().is_some_and(|id| reused.contains(id)) {
                survivors.push(asset["id"].clone());
                continue;
            }
            if let Some(scene) = scene {
                let previous_tracks: BTreeSet<_> = work.active_sequence().ok_or(EngineError::NoSequence)?.video_tracks.iter().map(|track| track.id).collect();
                let name = asset["label"].as_str().unwrap_or("Original editable graphic");
                let shared = asset["sourceId"].as_str().and_then(|source| shared_scenes.get(source)).cloned();
                let placed = if let Some((item, recipe)) = shared {
                    if recipe != asset["scene"] {
                        return Err(bad(CMD, "One generated source must use the same full scene across its cut windows"));
                    }
                    let duration = *end - *start;
                    let clip =
                        crate::graphics::place_video_clip(work, name, &json!({"time":start.0}), "Place editable source fragment", vec![], move |_, _| {
                            (item, duration)
                        })?;
                    json!({"clip":clip.0,"item":item.0})
                } else {
                    let placed = crate::podcast_composition::place(work, scene.clone(), name, *start)?;
                    if let Some(source) = asset["sourceId"].as_str() {
                        shared_scenes.insert(
                            source.to_owned(),
                            (ItemId(placed["item"].as_u64().ok_or_else(|| bad(CMD, "Generated item missing"))?), asset["scene"].clone()),
                        );
                    }
                    placed
                };
                let clip = assembly_project::ClipId(placed["clip"].as_u64().ok_or_else(|| bad(CMD, "Generated clip missing"))?);
                work.edit("Conform editable graphic range", |pr, _| {
                    let q = pr.sequence_mut(seq).ok_or(EngineError::NoSequence)?;
                    let (_, c) = q.find_item_mut(clip).ok_or_else(|| bad(CMD, "Generated clip missing"))?;
                    c.duration = *end - *start;
                    c.source_in = *source_in;
                    if let Some(lane) = overlay_lane {
                        let (source, placed) = q.find_item(clip).ok_or_else(|| bad(CMD, "Generated clip missing"))?;
                        let (source, placed) = (source, placed.clone());
                        if source != lane {
                            q.track_mut(source).ok_or_else(|| bad(CMD, "Generated track missing"))?.items.retain(|item| item.id != clip);
                            let track = q.track_mut(lane).ok_or_else(|| bad(CMD, "Overlay track missing"))?;
                            if track.items.iter().any(|item| item.start < placed.end() && placed.start < item.end()) {
                                return Err(bad(CMD, "Editable overlay overlaps another clip"));
                            }
                            track.items.push(placed);
                            track.items.sort_by_key(|clip| clip.start);
                            q.video_tracks.retain(|track| previous_tracks.contains(&track.id) || !track.items.is_empty());
                        }
                    }
                    Ok(())
                })?;
                let mut receipt = asset.clone();
                receipt["clip"] = placed["clip"].clone();
                receipt["item"] = placed["item"].clone();
                retained.push(receipt);
                survivors.push(asset["id"].clone());
                continue;
            }
            let path = text(asset, "assetPath")?;
            let item = if asset["imageSequence"] == true {
                let fps =
                    asset["fps"].as_f64().filter(|n| n.is_finite() && (1.0..=120.0).contains(n)).ok_or_else(|| bad(CMD, "Invalid animation frame rate"))?;
                let rate = FrameRate::new((fps * 1000.0).round() as i64, 1000);
                let src = crate::media_pool::open_image_sequence(path, &*work.services, rate, path)?;
                let info = src.info().clone();
                work.edit("Import original animation", |pr, _| {
                    Ok(pr.add_item(
                        asset["label"].as_str().unwrap_or("Panel animation"),
                        assembly_project::Label::Rose,
                        assembly_project::ItemKind::Media(assembly_project::MediaClip {
                            media: MediaRef::File { path: path.into() },
                            info,
                            interpret: Default::default(),
                            mark_in: None,
                            mark_out: None,
                            markers: vec![],
                            offline: false,
                            proxy: None,
                            identity: None,
                        }),
                        None,
                    ))
                })?
            } else {
                crate::commands::import_streamed(work, path, None)?
            };
            let media = work.project.item(item).and_then(|i| i.as_media()).ok_or_else(|| bad(CMD, "Overlay media unavailable"))?;
            if !media.info.has_video() {
                return Err(bad(CMD, "Overlay has no video or image"));
            }
            if media.info.kind == assembly_media::MediaKind::Still && *source_in > Tick::ZERO {
                return Err(bad(CMD, "Still images cannot have a source offset"));
            }
            if media.info.kind != assembly_media::MediaKind::Still && media.duration() + Tick::from_seconds_f64(0.05) < *source_in + (*end - *start) {
                return Err(bad(CMD, "Overlay is shorter than its timeline range"));
            }
            let dimensions = media.info.video.as_ref().map(|v| (v.width, v.height));
            let dur = *end - *start;
            if caption_track {
                let (caption, track) = work.edit("Place styled caption", |project, state| {
                    let (rate, frame) = {
                        let q = project.sequence(seq).ok_or(EngineError::NoSequence)?;
                        (q.settings.frame_rate, (q.settings.width, q.settings.height))
                    };
                    let mut media = project
                        .make_track_item(item, assembly_project::TrackKind::Video, Tick::ZERO, assembly_time::TimeRange::new(*source_in, dur), rate)
                        .ok_or_else(|| bad(CMD, "Caption media unavailable"))?;
                    media.duration = dur;
                    for effect in &mut media.effects {
                        assembly_project::resolve_auto_points(effect, frame, dimensions.unwrap_or(frame));
                    }
                    let id = media.id;
                    let new_track = assembly_project::TrackId(project.alloc_id());
                    let q = project.sequence_mut(seq).ok_or(EngineError::NoSequence)?;
                    let index = match q
                        .caption_tracks
                        .iter()
                        .position(|t| caption_tracks.contains(&t.id) && !t.locked && !t.captions.iter().any(|c| c.start < *end && *start < c.end()))
                    {
                        Some(index) => index,
                        None => {
                            q.caption_tracks
                                .insert(0, assembly_project::CaptionTrack::new(new_track, "Captions".into(), assembly_project::CaptionFormat::Subtitle));
                            caption_tracks.insert(new_track);
                            0
                        }
                    };
                    let track = &mut q.caption_tracks[index];
                    track.captions.push(assembly_project::Caption {
                        id,
                        start: *start,
                        duration: dur,
                        text: asset["label"].as_str().unwrap_or("").into(),
                        speaker: asset["recipe"]["block"]["speaker"].as_str().map(str::to_owned),
                        cue_id: None,
                        settings: String::new(),
                        media: vec![media],
                        style: Default::default(),
                        words: Vec::new(),
                        untimed: false,
                    });
                    track.sort();
                    let track_id = track.id;
                    q.check().map_err(EngineError::Other)?;
                    state.selection.clear();
                    state.caption_selection = vec![id];
                    Ok((id, track_id))
                })?;
                let mut receipt = asset.clone();
                receipt["clip"] = json!(caption.0);
                receipt["item"] = json!(item.0);
                receipt["captionTrack"] = json!(track.0);
                retained.push(receipt);
                survivors.push(asset["id"].clone());
                continue;
            }
            let mut placement = json!({"time":start.0});
            if let Some(lane) = overlay_lane {
                let index = work
                    .active_sequence()
                    .ok_or(EngineError::NoSequence)?
                    .video_tracks
                    .iter()
                    .position(|t| t.id == lane)
                    .ok_or_else(|| bad(CMD, "Overlay lane disappeared"))?;
                placement["track"] = json!(index);
            }
            let clip = crate::graphics::place_video_clip(
                work,
                asset["label"].as_str().unwrap_or("Original panel media"),
                &placement,
                "Place original panel media",
                vec![],
                move |_, _| (item, dur),
            )?;
            if *source_in > Tick::ZERO {
                work.edit("Align original animation", |pr, _| {
                    let q = pr.sequence_mut(seq).ok_or(EngineError::NoSequence)?;
                    q.find_item_mut(clip).ok_or_else(|| bad(CMD, "Overlay clip missing"))?.1.source_in = *source_in;
                    q.check().map_err(EngineError::Other)
                })?;
            }
            if let Some(rect) = asset.get("rect") {
                let n =
                    |k: &str| rect[k].as_f64().filter(|n| n.is_finite() && (-16384.0..=16384.0).contains(n)).ok_or_else(|| bad(CMD, "Invalid lane rectangle"));
                let (x, y, w, h) = (n("x")?, n("y")?, n("w")?, n("h")?);
                if w <= 0.0 || h <= 0.0 {
                    return Err(bad(CMD, "Lane rectangle is empty"));
                }
                if let Some(band) = asset.get("captionBand") {
                    let a = band["y0"].as_f64().ok_or_else(|| bad(CMD, "Invalid caption band"))?;
                    let b = band["y1"].as_f64().ok_or_else(|| bad(CMD, "Invalid caption band"))?;
                    if !a.is_finite() || !b.is_finite() || y < b && y + h > a {
                        return Err(bad(CMD, "Lane rectangle overlaps the caption band"));
                    }
                }
                let (sw, sh) = dimensions.ok_or_else(|| bad(CMD, "Lane media dimensions unavailable"))?;
                work.edit("Fit original content lane", |pr, _| {
                    let q = pr.sequence_mut(seq).ok_or(EngineError::NoSequence)?;
                    let (_, c) = q.find_item_mut(clip).ok_or_else(|| bad(CMD, "Lane clip missing"))?;
                    c.scale_to_frame = false;
                    let motion = c.effects.iter_mut().find(|e| e.effect == "motion").ok_or_else(|| bad(CMD, "Lane Motion effect missing"))?;
                    motion
                        .params
                        .insert("scale".into(), assembly_project::Param::new(assembly_project::ParamValue::Float((w / sw as f64).min(h / sh as f64) * 100.0)));
                    motion.params.insert(
                        "position".into(),
                        assembly_project::Param::new(assembly_project::ParamValue::Vec2(assembly_geom::Vec2::new(x + w / 2.0, y + h / 2.0))),
                    );
                    Ok(())
                })?;
            }
            let mut receipt = asset.clone();
            receipt["clip"] = json!(clip.0);
            receipt["item"] = json!(item.0);
            retained.push(receipt);
            survivors.push(asset["id"].clone());
        }
        if caption_track {
            work.edit("Keep caption lanes", |project, _| {
                let q = project.sequence_mut(seq).ok_or(EngineError::NoSequence)?;
                q.caption_tracks.retain(|t| !caption_tracks.contains(&t.id) || !t.captions.is_empty());
                Ok(())
            })?;
        }
        receipts[group] = json!(retained);
        if let Some(segments) = p.get("hostSegments").filter(|_| !same_host_segments) {
            receipts
                .as_object_mut()
                .ok_or_else(|| bad(CMD, "Invalid panel receipts"))?
                .entry("_hostSegments")
                .or_insert_with(|| json!({}))
                .as_object_mut()
                .ok_or_else(|| bad(CMD, "Invalid saved camera framing signature"))?
                .insert(group.to_owned(), segments.clone());
        }
        work.edit("Save original render recipes", |pr, _| {
            pr.podcast_episodes
                .get_mut(&seq)
                .ok_or(EngineError::NoSequence)?
                .documents
                .insert("native-panel-media.json".into(), serde_json::to_string(&receipts).map_err(|e| bad(CMD, e.to_string()))?.into());
            Ok(())
        })?;
        if let Some(segments) = p.get("hostSegments").filter(|_| !same_host_segments) {
            work.execute("podcast.episode.reframePanelSpans", json!({"segments":segments}))?;
        }
        if let Some(state) = &completion_state {
            work.execute("podcast.episode.savePanelState", state.clone())?;
        }
        let q = work.active_sequence().ok_or(EngineError::NoSequence)?;
        let mut result = json!({"ok":true,"placed":prepared.len(),"cleared":removed.len(),"failed":0,"missing":[],"survivors":survivors});
        if caption_track {
            result["trackKind"] = json!("caption");
            result["captionTracks"] =
                json!(q.caption_tracks.iter().filter(|track| caption_tracks.contains(&track.id)).map(|track| track.id.0).collect::<Vec<_>>());
        } else {
            result["trackIndex"] =
                json!(overlay_lane.and_then(|id| q.video_tracks.iter().position(|t| t.id == id)).unwrap_or(q.video_tracks.len().saturating_sub(1)));
        }
        Ok(result)
    })
}
/// Receipt for the one selected generated clip. UI callers cache by project revision/selection.
pub fn selected_graphic(s: &Session) -> Option<Value> {
    if s.state.selection.len() != 1 {
        return None;
    }
    let seq = s.state.active_sequence?;
    let clip = s.state.selection[0];
    let raw = s.project.podcast_episodes.get(&seq)?.documents.get("native-panel-media.json")?;
    let receipts: Value = serde_json::from_str(raw).ok()?;
    receipts.as_object()?.values().flat_map(|v| v.as_array().into_iter().flatten()).find(|v| v["clip"].as_u64() == Some(clip.0)).cloned()
}

pub fn commands() -> Vec<CommandSpec> {
    vec![CommandSpec {
        id: CMD,
        label: "Place original panel media",
        menu: &[],
        shortcut: None,
        params: "{group,mode?,captionTrack?:boolean,overlays:[{sourceIn?}],clearIds?,expectedSequence?,expectedRevision?,clipCaptionId?,clipCardId?,clipOutroId?}",
        enabled: always,
        run: place,
        journal: true,
    }]
}
