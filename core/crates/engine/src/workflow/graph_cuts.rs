//! Read-only cut-version provenance and explicit cumulative review for graph passes.
use crate::Session;
use assembly_project::{ItemId, MediaRef, PodcastCutStatus, PodcastEpisode, TrackKind};
use assembly_time::{Tick, TimeRange};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
pub type Result<T> = std::result::Result<T, String>;
/// `cuts.apply` decision markers on the new version (the active sequence of `work`): one `Removed (<step>): ...` per
/// removed range at its cut point, words from the source sequence's transcript. Ranges made only of approved cleanup
/// cuts are not marked (they are many and small; the review lists them).
pub fn mark_cuts(work: &mut Session, step_id: &str, source: ItemId) -> crate::Result<()> {
    use super::decision_markers as dm;
    let (Some(version), Some(q)) = (work.state.active_sequence, work.project.sequence(source)) else { return Ok(()) };
    let Some(record) = work.project.podcast_episodes.get(&version) else { return Ok(()) };
    let words = assembly_edit::transcript::sequence_words(q, &work.project.transcripts);
    let sheet: Value = record.documents.get("edits.json").and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or_default();
    // Approved cut ranges in source seconds, by id.
    let approved: Vec<(&str, f64, f64)> = sheet["edits"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| Some((e["id"].as_str()?, e["start"].as_f64()?, e["end"].as_f64()?)))
        .filter(|(id, _, _)| record.cut_review.get(*id) == Some(&PodcastCutStatus::Approved))
        .collect();
    let mut removed = Tick::ZERO;
    let mut new = vec![];
    for r in &record.applied_cuts {
        let said: Vec<&str> = words.iter().filter(|w| w.start >= r.start && w.end <= r.end()).map(|w| w.text.as_str()).collect();
        let inside: Vec<&str> = approved.iter().filter(|(_, a, b)| *a < r.end().seconds() && *b > r.start.seconds()).map(|(id, _, _)| *id).collect();
        // Small repetitive cleanup cuts (pauses, fillers, repeats, restarts) get no timeline marker: they are listed
        // in the step's review and the run report. Only removals a reviewer would look for are marked (product decision,
        // 2026-11-05).
        if !inside.is_empty() && inside.iter().all(|id| id.starts_with("cleanup-")) {
            removed += r.duration;
            continue;
        }
        let (name, color) = (dm::removed(step_id, said.iter().copied(), r.duration), dm::REMOVED);
        new.push((r.start - removed, Tick::ZERO, name, color));
        removed += r.duration;
    }
    dm::replace(work, &dm::owner(step_id), new)
}
fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn digest(value: &Value) -> Result<String> {
    Ok(sha(&serde_json::to_vec(value).map_err(|e| e.to_string())?))
}
fn document<'a>(record: &'a PodcastEpisode, name: &str) -> Result<&'a str> {
    record.documents.get(name).filter(|raw| raw.len() <= 4 * 1024 * 1024).map(|raw| raw.as_ref()).ok_or_else(|| format!("Missing bounded immutable {name}"))
}
fn seconds(value: &Value, key: &str) -> Result<Tick> {
    value[key].as_f64().filter(|v| v.is_finite() && (0.0..=43200.0).contains(v)).map(Tick::from_seconds_f64).ok_or_else(|| format!("Invalid analysis {key}"))
}
fn binding(session: &Session, target: &Value) -> Result<ItemId> {
    if session.path.as_deref().is_none_or(|p| !std::path::Path::new(p).is_absolute())
        || target["project_path"].as_str() != session.path.as_deref()
        || target["sequence"].as_u64() != session.state.active_sequence.map(|id| id.0)
        || target["project_revision"].as_u64() != Some(session.revision)
    {
        return Err("Open the explicitly bound original source project, sequence and revision".into());
    }
    target["sequence"].as_u64().map(ItemId).ok_or_else(|| "Open an original episode source".into())
}
fn source_end(session: &Session, source: ItemId, record: &PodcastEpisode, duration: Tick) -> Result<Tick> {
    let q = session.project.sequence(source).ok_or("Original source sequence is missing")?;
    if q.all_tracks().map(|t| t.items.len()).sum::<usize>() > 20000 {
        return Err("Source timeline exceeds bounded cut history inspection".into());
    }
    if record.documents.contains_key("native-intake.json") {
        let mapped = crate::podcast_episode::preview_source_range(session, source, TimeRange::new(Tick::ZERO, duration)).map_err(|e| e.to_string())?;
        if mapped.start != Tick::ZERO || q.duration() != duration {
            return Err("Original source clock was moved or extended".into());
        }
        return Ok(duration);
    }
    let panel: Value =
        record.documents.get("native-panel-media.json").map(|raw| serde_json::from_str(raw).map_err(|e| e.to_string())).transpose()?.unwrap_or(json!({}));
    let picture: Value =
        record.documents.get("native-panel-picture.json").map(|raw| serde_json::from_str(raw).map_err(|e| e.to_string())).transpose()?.unwrap_or(json!({}));
    let mut managed: BTreeSet<_> = panel
        .as_object()
        .into_iter()
        .flat_map(|o| o.values())
        .flat_map(|v| v.as_array().into_iter().flatten())
        .flat_map(crate::podcast_panel_media::clip_ids)
        .collect();
    let picture_tracks: BTreeSet<_> = picture["tracks"].as_array().into_iter().flatten().filter_map(Value::as_u64).collect();
    managed.extend(q.video_tracks.iter().filter(|t| picture_tracks.contains(&t.id.0)).flat_map(|t| t.items.iter().map(|c| c.id.0)));
    let primary: Vec<_> = q
        .all_tracks()
        .flat_map(|t| &t.items)
        .filter(|c| !managed.contains(&c.id.0))
        .filter(|c| {
            session.project.item(c.item).and_then(|i| i.as_media()).is_some_and(|media| matches!(&media.media,MediaRef::File{path} if path==&record.media_path))
        })
        .collect();
    let tolerance = q.settings.frame_rate.frame_duration().max(Tick::from_seconds_f64(0.001));
    for kind in [TrackKind::Video, TrackKind::Audio] {
        if q.all_tracks().filter(|t| t.kind == kind).flat_map(|t| &t.items).filter(|c| primary.iter().any(|p| p.id == c.id)).count() > 1 {
            return Err("Original source recording is repeated".into());
        }
    }
    let mut end = None;
    for clip in primary {
        let media_duration = session.project.item(clip.item).and_then(|i| i.as_media()).ok_or("Original source media missing")?.duration();
        let difference = clip.duration.0.checked_sub(media_duration.0).and_then(i64::checked_abs).ok_or("Source duration overflow")?;
        if clip.start != Tick::ZERO
            || clip.source_in != Tick::ZERO
            || clip.speed != 1.0
            || clip.reverse
            || clip.frame_hold.is_some()
            || !clip.enabled
            || difference > tolerance.0
        {
            return Err("Original source recording was trimmed, moved or retimed".into());
        }
        let clip_end = Tick(clip.start.0.checked_add(clip.duration.0).ok_or("Source clock overflow")?);
        end = Some(end.map_or(clip_end, |prior: Tick| prior.min(clip_end)));
    }
    end.ok_or_else(|| "Original recording is not bound to its native source timeline".into())
}
fn recording_bindings(session: &Session, source: ItemId, record: &PodcastEpisode) -> Result<Value> {
    if record.sources.len() > 64 {
        return Err("Too many original recording bindings".into());
    }
    let mut ids: BTreeSet<_> = record.sources.iter().map(|source| source.item).collect();
    let q = session.project.sequence(source).ok_or("Original source missing")?;
    for clip in q.all_tracks().flat_map(|track| &track.items) {
        if session
            .project
            .item(clip.item)
            .and_then(|item| item.as_media())
            .is_some_and(|media| matches!(&media.media,MediaRef::File{path}if path==&record.media_path))
        {
            ids.insert(clip.item);
        }
    }
    if ids.is_empty() || ids.len() > 64 {
        return Err("Original recording media identity is unavailable".into());
    }
    let mut media = BTreeMap::new();
    for id in ids {
        let item = session.project.item(id).and_then(|item| item.as_media()).ok_or("Original recording item is missing")?;
        let MediaRef::File { path } = &item.media else { return Err("Cut history requires bound local recording media".into()) };
        let expected = item.identity.ok_or("Original recording has no imported native fingerprint; explicitly relink it before continuing")?;
        let current = crate::relink::identity_of(session.services.as_ref(), path).map_err(|e| format!("Cannot verify original recording: {e}"))?;
        if expected != current || item.offline {
            return Err("Original recording media was replaced or made offline".into());
        }
        media.insert(id.0, json!({"path":path,"native_identity":expected,"duration":item.duration().0}));
    }
    serde_json::to_value(media).map_err(|e| e.to_string())
}
/// Recheck the imported bounded native media fingerprints before review/publication.
pub fn verify_recordings(session: &Session, target: &Value) -> Result<()> {
    let source = binding(session, target)?;
    let record = session.project.podcast_episodes.get(&source).ok_or("Original episode missing")?;
    recording_bindings(session, source, record)?;
    Ok(())
}
fn analysis(record: &PodcastEpisode) -> Result<(Value, BTreeMap<String, Value>)> {
    let sheet: Value = serde_json::from_str(document(record, "edits.json")?).map_err(|e| e.to_string())?;
    let edits = sheet["edits"].as_array().filter(|e| e.len() <= 20000).ok_or("Analysis cut list exceeds bounds")?;
    let mut cuts = BTreeMap::new();
    for cut in edits.iter().filter(|e| e["kind"] == "cut") {
        let id = cut["id"].as_str().filter(|id| !id.is_empty() && id.len() <= 256).ok_or("Analysis cut identity missing")?;
        if cuts.insert(id.into(), cut.clone()).is_some() {
            return Err("Analysis contains duplicate cut IDs".into());
        }
    }
    Ok((sheet, cuts))
}
/// Establish cut provenance from the native version's immutable source records.
/// Manual finishing on that version is preserved, not included in cut approval.
pub fn previous(session: &Session, project_binding: &Value, prior_sequence: u64) -> Result<Value> {
    let source = binding(session, project_binding)?;
    let prior = ItemId(prior_sequence);
    if prior == source || session.project.sequence(prior).is_none() {
        return Err("Choose an existing edited version of this original source".into());
    }
    let original = session.project.podcast_episodes.get(&source).ok_or("Original native episode record missing")?;
    let edited = session.project.podcast_episodes.get(&prior).ok_or("Prior version has no native episode provenance")?;
    if original.source_sequence.is_some()
        || !original.applied_cuts.is_empty()
        || edited.source_sequence != Some(source)
        || edited.package_path != original.package_path
        || edited.media_path != original.media_path
        || edited.sources != original.sources
    {
        return Err("Prior version belongs to another episode, package, recording or original source".into());
    }
    for name in ["transcript.json", "edits.json"] {
        if document(original, name)? != document(edited, name)? {
            return Err(format!("Prior version's immutable {name} differs from this source"));
        }
    }
    if original.documents.get("native-intake.json") != edited.documents.get("native-intake.json") {
        return Err("Prior version's source synchronization binding differs".into());
    }
    let (sheet, cuts) = analysis(original)?;
    let episode_id = sheet["episode"]["id"].as_str().filter(|id| !id.is_empty()).ok_or("Episode identity missing")?;
    let duration = seconds(&sheet["episode"], "durationSeconds")?;
    if duration <= Tick::ZERO {
        return Err("Episode duration is invalid".into());
    }
    let end = source_end(session, source, original, duration)?;
    let q = session.project.sequence(source).ok_or("Original native source missing")?;
    let video = q.video_tracks.iter().any(|t| !t.items.is_empty());
    let rate = q.settings.frame_rate;
    if !rate.as_f64().is_finite() || rate.num <= 0 || rate.den <= 0 {
        return Err("Original source frame rate is invalid".into());
    }
    if edited.cut_review.keys().any(|id| !cuts.contains_key(id)) {
        return Err("Prior version contains an unknown cut_review ID".into());
    }
    let mut removals = vec![];
    let mut ranges = vec![];
    for (id, cut) in &cuts {
        let status = edited.cut_review.get(id).copied().unwrap_or(if cut["status"] == "approved" {
            PodcastCutStatus::Approved
        } else if cut["status"] == "dismissed" {
            PodcastCutStatus::Skipped
        } else {
            PodcastCutStatus::Pending
        });
        if status != PodcastCutStatus::Approved && !(crate::podcast_pacing::is_pacing(cut) && status != PodcastCutStatus::Skipped) {
            continue;
        }
        let refined = cut.get("aiRefined").filter(|v| !v.is_null()).unwrap_or(cut);
        let a = seconds(refined, "start")?;
        let b = seconds(refined, "end")?;
        if b <= a || b > duration {
            return Err("Prior cut range no longer matches valid source analysis".into());
        }
        let snap = |t: Tick| if video { rate.snap_nearest(t).min(end) } else { t.min(end) };
        let from = snap(a);
        let to = snap(b);
        if to <= from {
            return Err("Prior cut is empty after native frame rounding".into());
        }
        let range = TimeRange::from_bounds(from, to);
        ranges.push(range);
        removals.push(json!({"id":id,"start":a.seconds(),"end":b.seconds(),"range":range}));
    }
    let union = assembly_edit::transcript::merge_ranges(ranges);
    if edited.applied_cuts.iter().any(|r| r.start < Tick::ZERO || r.duration <= Tick::ZERO || r.start.0.checked_add(r.duration.0).is_none_or(|to| to > end.0))
        || edited.applied_cuts != union
    {
        return Err("Prior native applied_cuts does not match the exact included analysis cut union".into());
    }
    let ids: Vec<_> = removals.iter().filter_map(|c| c["id"].as_str()).collect();
    let media_bindings = recording_bindings(session, source, original)?;
    let source_identity = json!({"package_path":original.package_path,"media_path":original.media_path,"sources":original.sources,"frame_rate":q.settings.frame_rate,"has_video":video,"native_end":end.0,"media_bindings":media_bindings});
    let mut history = json!({"contract":"cut-history/1","binding":{"project_path":session.path,"sequence":source.0},"prior_sequence":prior_sequence,"episode_id":episode_id,"source_identity":source_identity,"transcript_sha256":sha(document(original,"transcript.json")?.as_bytes()),"analysis_sha256":sha(document(original,"edits.json")?.as_bytes()),"previous_cut_ids":ids,"previous_removals":removals,"applied_cuts":union});
    history["history_sha256"] = json!(digest(&history)?);
    history["finishing_decisions"] = json!(edited.applied_decisions);
    Ok(history)
}
fn verify_history(history: &Value) -> Result<()> {
    let mut core = history.clone();
    let fields = core.as_object_mut().ok_or("Cut history must be an object")?;
    fields.remove("history_sha256");
    fields.remove("finishing_decisions");
    if history["history_sha256"] != digest(&core)? {
        return Err("Cut history IDs, ranges or source evidence were changed".into());
    }
    Ok(())
}
fn compare_context(context: &Value, history: &Value) -> Result<()> {
    if history["contract"] != "cut-history/1"
        || context["binding"]["project_path"] != history["binding"]["project_path"]
        || context["binding"]["sequence"] != history["binding"]["sequence"]
        || context["transcript_sha256"] != history["transcript_sha256"]
        || context["analysis_sha256"] != history["analysis_sha256"]
        || context["documents"]["edits.json"]["episode"]["id"] != history["episode_id"]
    {
        return Err("Prior cut history is not bound to this exact native episode input".into());
    }
    Ok(())
}
/// Exclude only proven previous IDs; no decision or automatic approval is created.
pub fn merge_candidates(context: &Value, suggestions: &Value, history: &Value) -> Result<Value> {
    verify_history(history)?;
    compare_context(context, history)?;
    if suggestions["binding"] != context["binding"] || suggestions["input_sha256"] != context["input_sha256"] {
        return Err("Suggestions belong to different episode inputs".into());
    }
    let ids: BTreeSet<_> = history["previous_cut_ids"]
        .as_array()
        .ok_or("Prior cut IDs missing")?
        .iter()
        .map(|id| id.as_str().ok_or_else(|| "Invalid prior cut ID".to_owned()))
        .collect::<Result<_>>()?;
    let candidates = suggestions["candidates"].as_array().filter(|c| c.len() <= 2000).ok_or("Bounded cut candidates missing")?;
    let mut seen = BTreeSet::new();
    for candidate in candidates {
        let id = candidate["id"].as_str().ok_or("Candidate ID missing")?;
        if !seen.insert(id) {
            return Err("Duplicate cut candidate ID".into());
        }
    }
    let mut merged = suggestions.clone();
    merged["candidates"] = json!(candidates.iter().filter(|c| !c["id"].as_str().is_some_and(|id| ids.contains(id))).collect::<Vec<_>>());
    merged["history"] = history.clone();
    merged["previous_cut_ids"] = history["previous_cut_ids"].clone();
    Ok(merged)
}
/// Confirm the cumulative old+new selection. Return a reusable prior native result
/// when there is no newly approved cut; the caller must not create an Undo item.
pub fn cumulative_decisions(session: &Session, source_suggestions: &Value, decision: &Value) -> Result<Value> {
    let history = &source_suggestions["history"];
    verify_history(history)?;
    let prior = history["prior_sequence"].as_u64().ok_or("Connect an explicit prior cut version")?;
    let current = previous(session, &source_suggestions["binding"], prior)?;
    if current["history_sha256"] != history["history_sha256"] {
        return Err("Prior cut IDs, ranges or source binding changed after preparation".into());
    }
    let candidates = source_suggestions["candidates"].as_array().filter(|c| c.len() <= 2000).ok_or("Current candidates missing")?;
    let decisions: BTreeMap<String, String> = serde_json::from_value(decision["decisions"].clone()).map_err(|e| e.to_string())?;
    let ids: BTreeSet<_> = candidates.iter().map(|c| c["id"].as_str().ok_or_else(|| "Candidate identity missing".to_owned())).collect::<Result<_>>()?;
    if ids.len() != candidates.len()
        || decisions.len() != ids.len()
        || decisions.iter().any(|(id, value)| !ids.contains(id.as_str()) || !["approved", "skipped", "later"].contains(&value.as_str()))
    {
        return Err("Decide every new candidate explicitly using approved, skipped or later".into());
    }
    let previous: BTreeSet<String> = serde_json::from_value(current["previous_cut_ids"].clone()).map_err(|e| e.to_string())?;
    if ids.iter().any(|id| previous.contains(*id)) {
        return Err("Previously removed IDs cannot be new candidates".into());
    }
    let record = session
        .project
        .podcast_episodes
        .get(&ItemId(current["binding"]["sequence"].as_u64().ok_or("Original source missing")?))
        .ok_or("Original source missing")?;
    let (_, analysis) = analysis(record)?;
    for candidate in candidates {
        let id = candidate["id"].as_str().ok_or("Candidate missing")?;
        let cut = analysis.get(id).ok_or("Unknown new cut ID")?;
        let range = cut.get("aiRefined").filter(|v| !v.is_null()).unwrap_or(cut);
        if seconds(candidate, "start")? != seconds(range, "start")? || seconds(candidate, "end")? != seconds(range, "end")? {
            return Err("New candidate range differs from immutable native analysis".into());
        }
    }
    let new: BTreeSet<_> = decisions.iter().filter(|(_, value)| value.as_str() == "approved").map(|(id, _)| id.clone()).collect();
    let all: BTreeSet<_> = previous.union(&new).cloned().collect();
    let confirmed: Vec<String> = serde_json::from_value(decision["confirmed_cumulative_cut_ids"].clone())
        .map_err(|_| "Confirm the exact cumulative prior and newly approved cut IDs")?;
    let confirmed_set: BTreeSet<_> = confirmed.iter().cloned().collect();
    if confirmed.len() != confirmed_set.len() || confirmed_set != all {
        return Err("Confirm the exact cumulative prior and newly approved cut IDs".into());
    }
    let effective: BTreeMap<_, _> = analysis.keys().map(|id| (id.clone(), if all.contains(id) { "approved" } else { "skipped" })).collect();
    let reuse = if new.is_empty() {
        json!({"sequence":prior,"sourceSequence":current["binding"]["sequence"],"no_change":true,"reason":"No newly approved cuts; preserve the prior edited version including manual finishing"})
    } else {
        Value::Null
    };
    Ok(json!({"decisions":effective,"previous_cut_ids":previous,"new_cut_ids":new,"all_cut_ids":all,"reuse_result":reuse,"history":current}))
}
