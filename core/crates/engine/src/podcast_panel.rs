//! Bounded mutations of the imported podcast records. No source-package writes:
//! panel decisions, transcript corrections and their native counterparts share history.
use crate::{
    EngineError, Result, Session,
    commands::{CommandSpec, always, bad},
};
use assembly_project::{ItemId, PodcastEpisode};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};
const CMD: &str = "podcast.episode.panelEdit";
const SAVE: &str = "podcast.episode.savePanelState";
const PROFILE: &str = "native-show-profile.json";

// Explicit IDs are authoritative. Names only resolve when both declarations agree
// and the library has one exact match; episode IDs are never show identities.
pub(crate) fn show_defaults(s: &Session, sheet: &Value, snapshot: Option<&Value>) -> Result<Value> {
    if s.persistence.is_none() {
        return Ok(json!({"version":1,"status":"unavailable","revision":0,"defaults":null}));
    }
    let ids: Vec<_> = [snapshot.and_then(|v| v["showId"].as_str()), sheet["show"]["id"].as_str(), sheet["episode"]["showId"].as_str()]
        .into_iter()
        .flatten()
        .filter(|v| !v.trim().is_empty())
        .collect();
    let names: Vec<_> = [sheet["show"]["name"].as_str(), sheet["episode"]["show"].as_str()].into_iter().flatten().filter(|v| !v.trim().is_empty()).collect();
    if ids.iter().any(|id| Some(id) != ids.first()) || names.iter().any(|name| Some(name) != names.first()) {
        return Ok(json!({"version":1,"status":"ambiguous","revision":0,"defaults":null}));
    }
    if let Some(id) = ids.first() {
        let mut found = crate::podcast_show_profiles::inspect_for(s, &json!({"showId":id}))?;
        if found["displayName"].is_null() {
            found["displayName"] = json!(names.first());
        }
        return Ok(found);
    }
    if let Some(name) = names.first() {
        return crate::podcast_show_profiles::inspect_by_exact_name(s, name);
    }
    Ok(json!({"version":1,"status":"missingIdentity","revision":0,"defaults":null}))
}

fn read(record: &PodcastEpisode, name: &str) -> Result<Value> {
    record.documents.get(name).map(|s| serde_json::from_str(s).map_err(|e| bad(CMD, e.to_string()))).unwrap_or(Ok(json!({})))
}
pub fn inspect(s: &mut Session, _: &Value) -> Result<Value> {
    let id = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let r = s.project.podcast_episodes.get(&id).ok_or_else(|| bad(CMD, "Import an episode first"))?;
    let documents = r
        .documents
        .iter()
        .map(|(name, raw)| serde_json::from_str::<Value>(raw).map(|value| (name.clone(), value)).map_err(|e| bad(SAVE, format!("{name}: {e}"))))
        .collect::<Result<BTreeMap<_, _>>>()?;
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let clips: Vec<_> = q.video_tracks.iter().map(|t| t.items.len()).collect();
    let media: Vec<_> = q
        .video_tracks
        .iter()
        .map(|t| {
            t.items
                .iter()
                .find_map(|clip| {
                    s.project
                        .item(clip.item)
                        .and_then(|item| item.as_media())
                        .and_then(|m| if let assembly_project::MediaRef::File { path } = &m.media { Some(path.clone()) } else { None })
                })
                .unwrap_or_default()
        })
        .collect();
    let tracks: Vec<_> = q
        .video_tracks
        .iter()
        .enumerate()
        .map(|(index, t)| {
            let items: Vec<_> = t
                .items
                .iter()
                .map(|clip| {
                    format!("{} {:.1}-{:.1}", s.project.item(clip.item).map(|i| i.name.as_str()).unwrap_or("Media"), clip.start.seconds(), clip.end().seconds())
                })
                .collect();
            json!({"track":format!("V{}",index+1),"dom":items.len(),"qe":items.len(),"items":items})
        })
        .collect();
    let source_duration = s.project.sequence(r.source_sequence.unwrap_or(id)).ok_or(EngineError::NoSequence)?.duration();
    let camera = s.project.sequence(r.source_sequence.unwrap_or(id)).and_then(|q| {
        q.video_tracks.iter().flat_map(|t| &t.items).find_map(|c| s.project.item(c.item).and_then(|i| i.as_media()).and_then(|m| m.info.video.as_ref()))
    });
    // The first primary-media track remains the episode clock even when Picture
    // disables its video or a censor mutes a piece. Generated camera copies do not
    // create extra transcript occurrences.
    let primary = |clip: &&assembly_project::TrackItem| crate::podcast_intake::clock_offset(&s.project, r, clip.item).is_some();
    let primary_track = crate::podcast_intake::clock_track(&s.project, r, q);
    let source_timing_supported = primary_track.is_some_and(|t| t.items.iter().filter(primary).all(|c| c.speed == 1.0 && !c.reverse && c.frame_hold.is_none()));
    let source_timing_error = (!source_timing_supported)
        .then_some("Retimed, reversed or held source footage cannot apply original panel media yet. Restore normal source timing before Apply.");
    let source_spans: Vec<_> = primary_track
        .into_iter()
        .flat_map(|t| t.items.iter().filter(primary))
        .filter(|c| c.speed == 1.0 && !c.reverse && c.frame_hold.is_none())
        .map(|c| { let origin = crate::podcast_intake::clock_offset(&s.project, r, c.item).unwrap_or(assembly_time::Tick::ZERO);
            json!({"sourceStart":(c.source_in+origin).seconds(),"sourceEnd":(c.source_out()+origin).seconds(),"start":c.start.seconds(),"end":c.end().seconds()}) })
        .collect();
    let placed_caption_count = documents
        .get("native-panel-media.json")
        .and_then(|receipts| receipts["captions"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|receipt| receipt["item"].as_u64().map(ItemId))
        .filter(|item| {
            s.project.item(*item).and_then(|item| item.as_media()).is_some()
                && (q.video_tracks.iter().any(|track| track.enabled && track.items.iter().any(|clip| clip.enabled && clip.item == *item))
                    || q.caption_tracks
                        .iter()
                        .any(|track| track.enabled && track.captions.iter().any(|caption| caption.media.iter().any(|clip| clip.enabled && clip.item == *item))))
        })
        .count();
    // Receipts retain regeneration settings, but only enabled native descendants
    // establish placement. Camera children of an overlay are not the graphic itself.
    let placed_graphics: Vec<_> = documents
        .get("native-panel-media.json")
        .and_then(|receipts| receipts["gfx"].as_array())
        .into_iter()
        .flatten()
        .filter(|receipt| {
            receipt["item"].as_u64().map(ItemId).is_some_and(|item| {
                s.project.item(item).is_some_and(|item| item.has_video())
                    && q.video_tracks.iter().any(|track| {
                        track.enabled
                            && track
                                .items
                                .iter()
                                .any(|clip| clip.enabled && clip.item == item && crate::podcast_panel_media::clip_ids(receipt).any(|id| id == clip.id.0))
                    })
            })
        })
        .collect();
    let picture = documents.get("native-panel-picture.json");
    let camera_tracks: std::collections::BTreeSet<_> =
        picture.into_iter().flat_map(|receipt| receipt["cameraTracks"].as_array().into_iter().flatten()).filter_map(Value::as_u64).collect();
    let picture_clips: std::collections::BTreeSet<_> =
        picture.into_iter().flat_map(|receipt| receipt["clipIds"].as_array().into_iter().flatten()).filter_map(Value::as_u64).collect();
    let placed_picture_count = q
        .video_tracks
        .iter()
        .filter(|track| track.enabled && camera_tracks.contains(&track.id.0))
        .flat_map(|track| &track.items)
        .filter(|clip| clip.enabled && picture_clips.contains(&clip.id.0) && s.project.item(clip.item).is_some_and(|item| item.has_video()))
        .count();
    let name = s.project.item(id).map(|i| i.name.as_str()).unwrap_or("Podcast");
    Ok(json!({"sheet":effective_sheet(r)?,"overrides":read(r,"premiere-overrides.json")?,
        "graphics":read(r,"graphics-edits.json")?,"graphicDecisions":read(r,"graphics-decisions.json")?,
        "broll":read(r,"broll-suggestions.json")?,"hostBroll":read(r,"broll-host.json")?,
        "showDefaults":show_defaults(s, &effective_sheet(r)?, documents.get(PROFILE)).unwrap_or_else(|error| json!({"status":"unavailable","error":error.to_string(),"defaults":null})),"documents":documents,"placedCaptionCount":placed_caption_count,"placedGraphics":placed_graphics,"placedPictureCount":placed_picture_count,"sourceSpans":source_spans,"sourceTimingSupported":source_timing_supported,"sourceTimingError":source_timing_error,"layoutTracks":{"ok":true,"clips":clips,"media":media},
        "trackInventory":{"ok":true,"name":name,"tracks":tracks},
        "source":{"packagePath":r.package_path,"mediaPath":r.media_path,"name":name,"videoTracks":q.video_tracks.len(),
        "sequence":r.source_sequence.unwrap_or(id).0,"durationSeconds":source_duration.seconds(),"width":q.settings.width,"height":q.settings.height,
        "mediaWidth":camera.map(|v|v.width),"mediaHeight":camera.map(|v|v.height),"frameRate":q.settings.frame_rate,"playheadSeconds":s.playhead().seconds()}}))
}

// The native edit provides exact parent/child IDs. Track or media similarity
// cannot establish ownership of a manually inserted camera clip.
pub(crate) fn retain_picture_fragments(work: &mut Session, seq: ItemId, lineage: &[(assembly_project::ClipId, assembly_project::ClipId)]) -> Result<()> {
    let Some(raw) = work.project.podcast_episodes.get(&seq).and_then(|r| r.documents.get("native-panel-picture.json")) else { return Ok(()) };
    let mut receipt: Value = serde_json::from_str(raw).map_err(|e| bad(CMD, e.to_string()))?;
    let Some(clips) = receipt.get_mut("clipIds").and_then(Value::as_array_mut) else { return Ok(()) };
    let mut changed = false;
    for (parent, child) in lineage {
        if clips.iter().any(|id| id.as_u64() == Some(parent.0)) && !clips.iter().any(|id| id.as_u64() == Some(child.0)) {
            clips.push(json!(child.0));
            changed = true;
        }
    }
    if changed {
        work.edit("Retain Picture split fragments", |project, _| {
            project
                .podcast_episodes
                .get_mut(&seq)
                .ok_or(EngineError::NoSequence)?
                .documents
                .insert("native-panel-picture.json".into(), receipt.to_string().into());
            Ok(())
        })?;
    }
    Ok(())
}

fn effective_sheet(r: &PodcastEpisode) -> Result<Value> {
    let mut sheet = read(r, "edits.json")?;
    if let Some(edits) = sheet["edits"].as_array_mut() {
        for edit in edits {
            if let Some(status) = edit["id"].as_str().and_then(|id| r.cut_review.get(id)) {
                edit["status"] = json!(match status {
                    assembly_project::PodcastCutStatus::Approved => "approved",
                    assembly_project::PodcastCutStatus::Skipped => "dismissed",
                    assembly_project::PodcastCutStatus::Pending => "pending",
                });
            }
        }
    }
    Ok(sheet)
}

// Original panel documents contain more fields than the native renderers consume.
// Retain those fields; copying the interface must not discard its saved choices.
fn merge_panel_value(old: &mut Value, incoming: &Value) {
    if let (Some(old), Some(incoming)) = (old.as_object_mut(), incoming.as_object()) {
        for (key, value) in incoming {
            merge_panel_value(old.entry(key).or_insert(Value::Null), value);
        }
    } else {
        *old = incoming.clone();
    }
}

fn bounded_panel_value(value: &Value, depth: usize) -> Result<()> {
    if depth > 32 {
        return Err(bad(SAVE, "Panel data nesting exceeds 32 levels"));
    }
    match value {
        Value::Object(map) => {
            if map.len() > 50000 {
                return Err(bad(SAVE, "Too many panel fields"));
            }
            for value in map.values() {
                bounded_panel_value(value, depth + 1)?;
            }
        }
        Value::Array(rows) => {
            if rows.len() > 200000 {
                return Err(bad(SAVE, "Too many panel rows"));
            }
            for value in rows {
                bounded_panel_value(value, depth + 1)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn save_panel_state(s: &mut Session, p: &Value) -> Result<Value> {
    let id = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    bounded_panel_value(p, 0)?;
    if p.to_string().len() > 16 * 1024 * 1024 {
        return Err(bad(SAVE, "Panel state exceeds 16 MiB"));
    }
    let fields = p.as_object().ok_or_else(|| bad(SAVE, "Expected panel state"))?;
    if fields.keys().any(|k| !matches!(k.as_str(), "label" | "sheet" | "transcript" | "overrides" | "panelState" | "showProfile")) {
        return Err(bad(SAVE, "Unsupported panel state field"));
    }
    let label = p
        .get("label")
        .map(|v| v.as_str().filter(|v| !v.is_empty() && v.len() <= 256).ok_or_else(|| bad(SAVE, "Invalid history label")))
        .transpose()?
        .unwrap_or("Change control panel choices");
    let record = s.project.podcast_episodes.get(&id).ok_or(EngineError::NoSequence)?;
    let lineage = record.source_sequence.unwrap_or(id);
    let old_sheet = effective_sheet(record)?;
    if record.source_sequence.is_some()
        && (p.get("transcript").is_some_and(|t| read(record, "transcript.json").is_ok_and(|old| old != *t))
            || p.get("sheet").is_some_and(|v| v["edits"] != old_sheet["edits"]))
    {
        return Err(bad(SAVE, "Open Original recording to change transcript or source decisions"));
    }
    let mut sheet = old_sheet.clone();
    let mut updates = BTreeMap::new();
    let mut reviews = Vec::new();
    if let Some(incoming) = p.get("sheet") {
        if !incoming.is_object() {
            return Err(bad(SAVE, "Edit sheet must be an object"));
        }
        merge_panel_value(&mut sheet, incoming);
        for key in ["id", "sources", "durationSeconds"] {
            // JavaScript serializes an integral 14.0 as 14. Compare duration as
            // a number while retaining strict identity/source protection.
            let changed = if key == "durationSeconds" {
                sheet["episode"][key].as_f64() != old_sheet["episode"][key].as_f64()
            } else {
                sheet["episode"][key] != old_sheet["episode"][key]
            };
            if changed {
                return Err(bad(SAVE, "Episode identity, source recordings and duration cannot change through panel save"));
            }
        }
        let old = old_sheet["edits"].as_array().ok_or_else(|| bad(SAVE, "Missing original decisions"))?;
        let edits = sheet["edits"].as_array_mut().filter(|a| a.len() <= 40000).ok_or_else(|| bad(SAVE, "Expected at most 40000 decisions"))?;
        let mut ids = std::collections::BTreeSet::new();
        let duration = s.active_sequence().ok_or(EngineError::NoSequence)?.duration().seconds();
        for edit in edits.iter_mut() {
            let key = edit["id"].as_str().filter(|v| !v.is_empty() && v.len() <= 256).ok_or_else(|| bad(SAVE, "Decision needs an ID"))?.to_owned();
            if !ids.insert(key.clone()) {
                return Err(bad(SAVE, "Duplicate decision ID"));
            }
            let previous = old.iter().find(|e| e["id"] == key);
            if let Some(previous) = previous {
                let mut merged = previous.clone();
                merge_panel_value(&mut merged, edit);
                *edit = merged;
                if previous == edit {
                    continue;
                }
                if previous["kind"] != edit["kind"] && !(previous["kind"] == "sensitive_flag" && edit["kind"] == "cut") {
                    return Err(bad(SAVE, "Cannot change an existing decision kind"));
                }
            }
            if !matches!(edit["kind"].as_str(), Some("cut" | "censor" | "punch_in" | "key_moment" | "topic" | "insert" | "sensitive_flag")) {
                return Err(bad(SAVE, "Unknown decision types must remain unchanged"));
            }
            if !matches!(edit["status"].as_str(), Some("approved" | "dismissed" | "pending" | "proposed")) {
                return Err(bad(SAVE, "Invalid decision status"));
            }
            if previous.is_none_or(|e| e["start"] != edit["start"] || e["end"] != edit["end"]) {
                range(edit, duration)?;
            }
            if previous.is_none_or(|e| e["scale"] != edit["scale"])
                && edit.get("scale").is_some_and(|v| v.as_f64().is_none_or(|v| !v.is_finite() || !(100.0..=200.0).contains(&v)))
            {
                return Err(bad(SAVE, "Punch-in scale must be 100–200%"));
            }
            reviews.push(key);
        }
        for previous in old {
            if !ids.contains(previous["id"].as_str().unwrap_or("")) {
                if matches!(previous["kind"].as_str(), Some("cut" | "censor" | "punch_in" | "key_moment" | "topic" | "insert" | "sensitive_flag")) {
                    if let Some(key) = previous["id"].as_str() {
                        reviews.push(key.to_owned());
                    }
                } else {
                    edits.push(previous.clone());
                }
            }
        }
        if sheet != old_sheet {
            updates.insert("edits.json".to_owned(), sheet.clone());
        }
    }
    for (key, name) in [("overrides", "premiere-overrides.json"), ("panelState", "panel-state.json")] {
        if let Some(incoming) = p.get(key) {
            if !incoming.is_object() {
                return Err(bad(SAVE, format!("{key} must be an object")));
            }
            let previous = read(record, name)?;
            let mut value = previous.clone();
            merge_panel_value(&mut value, incoming);
            if key == "overrides" {
                if incoming.get("version").is_some_and(|v| v != 1) || incoming.get("episodeId").is_some_and(|v| v != &sheet["episode"]["id"]) {
                    return Err(bad(SAVE, "Override identity does not match this episode"));
                }
                value["version"] = json!(1);
                value["episodeId"] = sheet["episode"]["id"].clone();
                crate::podcast_decisions::validate_overrides(&value, &sheet)?;
            } else {
                if let Some(map) = value.as_object_mut() {
                    map.retain(|_, value| !value.is_null());
                }
                if value
                    .as_object()
                    .is_none_or(|map| map.len() > 2000 || map.iter().any(|(k, v)| k.len() > 512 || v.as_str().is_none_or(|s| s.len() > 1_048_576)))
                {
                    return Err(bad(SAVE, "Panel preferences must contain bounded string values"));
                }
            }
            if value != previous {
                updates.insert(name.to_owned(), value);
            }
        }
    }
    if let Some(defaults) = p.get("showProfile") {
        crate::podcast_show_profiles::validate_defaults(defaults, SAVE)?;
        let mut snapshot = read(record, PROFILE)?;
        if !snapshot.is_object() {
            return Err(bad(SAVE, "Saved show profile snapshot must be an object; preserved without changes"));
        }
        if snapshot.as_object().is_some_and(|map| map.is_empty()) && s.persistence.is_some() {
            snapshot = show_defaults(s, &sheet, None).unwrap_or_else(|error| json!({"version":1,"status":"unavailable","error":error.to_string()}));
        }
        snapshot["version"] = json!(1);
        snapshot["defaults"] = defaults.clone();
        if snapshot != read(record, PROFILE)? {
            updates.insert(PROFILE.into(), snapshot);
        }
    }
    let mut corrections = Vec::new();
    if let Some(incoming) = p.get("transcript") {
        if !incoming.is_object() {
            return Err(bad(SAVE, "Transcript must be an object"));
        }
        let previous = read(record, "transcript.json")?;
        let mut doc = previous.clone();
        merge_panel_value(&mut doc, incoming);
        let old = previous["words"].as_array().ok_or_else(|| bad(SAVE, "Missing source transcript"))?;
        let words = doc["words"].as_array_mut().ok_or_else(|| bad(SAVE, "Missing transcript words"))?;
        let native = crate::transcript::sequence_words(s);
        if words.len() != old.len() || words.len() != native.len() {
            return Err(bad(SAVE, "Transcript word insertion/removal requires native timing support"));
        }
        for ((word, old), native) in words.iter_mut().zip(old).zip(native) {
            let mut merged = old.clone();
            merge_panel_value(&mut merged, word);
            *word = merged;
            if word["start"] != old["start"] || word["end"] != old["end"] {
                return Err(bad(SAVE, "Transcript timing changes require a native timeline edit"));
            }
            if word == old {
                continue;
            }
            let start = word["start"].as_f64().ok_or_else(|| bad(SAVE, "Invalid transcript start"))?;
            let end = word["end"].as_f64().ok_or_else(|| bad(SAVE, "Invalid transcript end"))?;
            if (native.start.seconds() - start).abs() > 0.001 || (native.end.seconds() - end).abs() > 0.001 {
                return Err(bad(SAVE, "Source transcript no longer matches the native timeline"));
            }
            let text = word["word"].as_str().filter(|v| !v.trim().is_empty() && v.len() <= 4096).ok_or_else(|| bad(SAVE, "Invalid word text"))?.to_owned();
            if word["word"] != old["word"] && word.get("punctuated_word").is_some() {
                word["punctuated_word"] = json!(text);
            }
            let confidence = word
                .get("confidence")
                .map(|v| v.as_f64().filter(|n| n.is_finite() && (0.0..=1.0).contains(n)).ok_or_else(|| bad(SAVE, "Invalid word confidence")))
                .transpose()?
                .unwrap_or(1.0) as f32;
            let speaker = match word.get("speaker").filter(|v| !v.is_null()) {
                None => None,
                Some(value) => {
                    let id = value.as_u64().filter(|v| *v < 128).ok_or_else(|| bad(SAVE, "Invalid speaker ID"))?;
                    Some(
                        sheet["episode"]["speakers"]
                            .as_array()
                            .and_then(|rows| rows.iter().find(|r| r["id"] == id))
                            .and_then(|r| r["name"].as_str())
                            .unwrap_or("")
                            .to_owned(),
                    )
                    .filter(|v| !v.is_empty())
                    .or(Some(format!("Speaker {id}")))
                }
            };
            if speaker.as_ref().is_some_and(|v| v.len() > 256) {
                return Err(bad(SAVE, "Speaker name is too long"));
            }
            corrections.push((native.item, native.index, text, confidence, speaker));
        }
        if doc != previous {
            updates.insert("transcript.json".to_owned(), doc);
        }
    }
    if updates.is_empty() {
        return Ok(json!({"saved":false}));
    }
    crate::podcast_sources::atomic(s, label, |work| {
        work.edit(label, |project, _| {
            for (item, index, text, confidence, speaker) in &corrections {
                let tr = Arc::make_mut(project.transcripts.get_mut(item).ok_or_else(|| bad(SAVE, "Missing native transcript"))?);
                let sp = if let Some(name) = speaker {
                    let index = tr.speakers.iter().position(|s| &s.name == name).unwrap_or(tr.speakers.len());
                    if index >= 128 {
                        return Err(bad(SAVE, "Too many native speakers"));
                    }
                    if index == tr.speakers.len() {
                        tr.speakers.push(assembly_project::Speaker { name: name.clone() });
                    }
                    Some(index as u32)
                } else {
                    None
                };
                let word = tr.words.get_mut(*index).ok_or_else(|| bad(SAVE, "Missing native word"))?;
                word.text = text.clone();
                word.confidence = *confidence;
                word.speaker = sp;
            }
            let r = project.podcast_episodes.get_mut(&id).ok_or(EngineError::NoSequence)?;
            for (name, value) in &updates {
                r.documents.insert(name.clone(), value.to_string().into());
            }
            for key in &reviews {
                r.cut_review.remove(key);
            }
            // CEP preferences are episode-scoped, including the built clip inventory.
            for name in ["panel-state.json", PROFILE] {
                if let Some(value) = updates.get(name) {
                    let raw: Arc<str> = value.to_string().into();
                    for (other_id, other) in &mut project.podcast_episodes {
                        if other.source_sequence.unwrap_or(*other_id) == lineage {
                            other.documents.insert(name.into(), raw.clone());
                        }
                    }
                }
            }
            Ok(())
        })?;
        Ok(json!({"saved":true}))
    })
}
fn range(e: &Value, duration: f64) -> Result<()> {
    let a = e["start"].as_f64().filter(|n| n.is_finite() && *n >= 0.0 && *n <= duration).ok_or_else(|| bad(CMD, "Invalid decision start"))?;
    if let Some(b) = e.get("end") {
        if b.as_f64().is_none_or(|n| !n.is_finite() || n <= a || n > duration) {
            return Err(bad(CMD, "Invalid decision end"));
        }
    } else if matches!(e["kind"].as_str(), Some("cut" | "censor" | "punch_in" | "key_moment")) {
        return Err(bad(CMD, "This decision needs an end"));
    }
    Ok(())
}
fn frame(s: &mut Session, p: &Value) -> Result<Value> {
    let width =
        p["width"].as_u64().filter(|n| *n >= 16 && *n <= 4096 && n % 2 == 0).ok_or_else(|| bad(CMD, "Canvas width must be an even number from 16–4096"))?;
    let height =
        p["height"].as_u64().filter(|n| *n >= 16 && *n <= 4096 && n % 2 == 0).ok_or_else(|| bad(CMD, "Canvas height must be an even number from 16–4096"))?;
    s.execute("sequence.settings", json!({"width":width,"height":height}))
}
fn framing(s: &mut Session, p: &Value) -> Result<Value> {
    // The clip is named in the call, so it need not be selected (a script or the CLI selects nothing); it
    // only has to be a video clip on the open sequence.
    let clip = assembly_project::ClipId(p["clip"].as_u64().ok_or_else(|| bad(CMD, "Select a video clip"))?);
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let (track, _) = q.find_item(clip).ok_or_else(|| bad(CMD, format!("clip {} is not on the open sequence", clip.0)))?;
    if q.track(track).is_none_or(|t| t.kind != assembly_project::TrackKind::Video) {
        return Err(bad(CMD, "Select a video clip"));
    }
    let width = q.settings.width as f64;
    let height = q.settings.height as f64;
    let number = |key, default, low, high| {
        p.get(key)
            .map(|v| v.as_f64().filter(|n| n.is_finite() && *n >= low && *n <= high).ok_or_else(|| bad(CMD, format!("Invalid {key}"))))
            .transpose()
            .map(|n| n.unwrap_or(default))
    };
    let x = number("x", 50.0, -100.0, 200.0)?;
    let y = number("y", 50.0, -100.0, 200.0)?;
    let zoom = number("zoom", 1.0, 0.1, 10.0)?;
    let mode = match p["fit"].as_str() {
        Some("contain") => "clip.fitToFrame",
        Some("cover") => "clip.fillFrame",
        _ => return Err(bad(CMD, "Choose contain or cover")),
    };
    crate::podcast_sources::atomic(s, "Reframe video clip", |work| {
        let selection = work.state.selection.clone();
        work.state.selection = vec![clip];
        work.execute(mode, json!({}))?;
        let scale = work
            .active_sequence()
            .and_then(|q| q.find_item(clip))
            .and_then(|(_, c)| c.effect("motion"))
            .and_then(|e| e.param("scale"))
            .and_then(|p| p.value.as_f64())
            .unwrap_or(100.0);
        work.execute("effects.setParam", json!({"clip":clip.0,"effect":"motion","param":"scale","value":scale*zoom}))?;
        work.execute("effects.setParam", json!({"clip":clip.0,"effect":"motion","param":"position","value":[width*x/100.0,height*y/100.0]}))?;
        work.state.selection = selection;
        Ok(json!({"clip":clip.0}))
    })
}
pub fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: SAVE,
            label: "Save original control panel state",
            menu: &[],
            shortcut: None,
            params: "{label?,sheet?,transcript?,overrides?,panelState?,showProfile?}",
            enabled: always,
            run: save_panel_state,
            journal: true,
        },
        CommandSpec {
            id: "podcast.frame.canvas",
            label: "Change podcast canvas",
            menu: &[],
            shortcut: None,
            params: "{width,height}",
            enabled: always,
            run: frame,
            journal: true,
        },
        CommandSpec {
            id: "podcast.frame.clip",
            label: "Reframe podcast video",
            menu: &[],
            shortcut: None,
            params: "{clip,fit:contain|cover,x?:percent,y?:percent,zoom?:number}",
            enabled: always,
            run: framing,
            journal: true,
        },
        CommandSpec {
            id: "podcast.episode.panelInspect",
            label: "Inspect podcast control records",
            menu: &[],
            shortcut: None,
            params: "{}",
            enabled: always,
            run: inspect,
            journal: false,
        },
    ]
}
