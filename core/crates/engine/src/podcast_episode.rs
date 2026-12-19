//! Assembly Pro episode intake. Source packages remain untouched; importing never applies
//! old review decisions to a new timeline or writes into the original episode folder.
use std::collections::BTreeMap;
use std::path::{Component, Path};
use std::sync::Arc;

use assembly_project::{
    ItemId, ItemKind, Label, Marker, MarkerId, MarkerKind, MediaClip, MediaRef, PodcastCutStatus, PodcastEpisode, SequenceSettings, Speaker, TrackKind,
    Transcript, Word,
};
use assembly_time::{FrameRate, Tick, TimeRange};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, always, bad};
use crate::{Result, Session};

const COMMAND: &str = "podcast.episode.import";
const MAX_DOCUMENT: usize = 16 * 1024 * 1024;
const DOCUMENTS: &[&str] = &[
    "edits.json",
    "transcript.json",
    "graphics-edits.json",
    "graphics-decisions.json",
    "broll-host.json",
    "broll-suggestions.json",
    "clipSuggestions.json",
    "delivery.json",
    "prosody.json",
    "manifest.json",
    "show-profile.json",
    "premiere-overrides.json",
];

fn text<'a>(value: &'a Value, key: &str) -> Result<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty() && s.len() <= 4096)
        .ok_or_else(|| bad(COMMAND, format!("{key} must be nonempty text")))
}

fn time(value: &Value, key: &str) -> Result<Tick> {
    let seconds = value
        .get(key)
        .and_then(Value::as_f64)
        .filter(|s| s.is_finite() && *s >= 0.0 && *s <= 43_200.0)
        .ok_or_else(|| bad(COMMAND, format!("{key} must be seconds between 0 and 43200")))?;
    Ok(Tick::from_seconds_f64(seconds))
}

fn read_document(s: &Session, path: &Path, required: bool) -> Result<Option<(Arc<str>, Value)>> {
    let name = path.to_string_lossy();
    let size = match s.services.file_size(&name) {
        Ok(size) => size,
        Err(e) if !required && e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(bad(COMMAND, format!("{name}: {e}"))),
    };
    if size > MAX_DOCUMENT as u64 {
        return Err(bad(COMMAND, format!("{name} exceeds 16 MiB")));
    }
    let bytes = s.services.read_range(&name, 0, MAX_DOCUMENT + 1).map_err(|e| bad(COMMAND, format!("{name}: {e}")))?;
    if bytes.len() > MAX_DOCUMENT {
        return Err(bad(COMMAND, format!("{name} exceeds 16 MiB")));
    }
    let raw = String::from_utf8(bytes).map_err(|e| bad(COMMAND, format!("{name}: {e}")))?;
    let value: Value = serde_json::from_str(&raw).map_err(|e| bad(COMMAND, format!("{name}: {e}")))?;
    if !value.is_object() {
        return Err(bad(COMMAND, format!("{name} must contain a JSON object")));
    }
    Ok(Some((raw.into(), value)))
}

struct Package {
    record: PodcastEpisode,
    sheet: Value,
    transcript: Option<Transcript>,
    duration: Tick,
}

fn load(s: &Session, path: &str) -> Result<Package> {
    let path = Path::new(path);
    let sheet_path = if path.file_name().is_some_and(|n| n == "edits.json") { path.to_path_buf() } else { path.join("edits.json") };
    let directory = sheet_path.parent().ok_or_else(|| bad(COMMAND, "choose an episode folder or its edits.json"))?;
    let mut documents = BTreeMap::new();
    let mut parsed = BTreeMap::new();
    for name in DOCUMENTS {
        if let Some((raw, value)) = read_document(s, &directory.join(name), *name == "edits.json")? {
            documents.insert((*name).to_string(), raw);
            parsed.insert(*name, value);
        }
    }
    let sheet = parsed.remove("edits.json").ok_or_else(|| bad(COMMAND, "missing edits.json"))?;
    if !matches!(sheet.get("version").and_then(Value::as_u64), Some(1 | 2)) {
        return Err(bad(COMMAND, "unsupported edit-sheet version"));
    }
    text(&sheet["episode"], "id")?;
    text(&sheet["episode"], "title")?;
    let duration = time(&sheet["episode"], "durationSeconds")?;
    if duration == Tick::ZERO {
        return Err(bad(COMMAND, "episode duration must be positive"));
    }
    let edits = sheet
        .get("edits")
        .and_then(Value::as_array)
        .filter(|a| a.len() <= 20_000)
        .ok_or_else(|| bad(COMMAND, "edits must be an array of at most 20000 records"))?;
    let mut ids = std::collections::BTreeSet::new();
    for edit in edits {
        if !ids.insert(text(edit, "id")?) {
            return Err(bad(COMMAND, "duplicate edit id"));
        }
        text(edit, "kind")?;
        let start = time(edit, "start")?;
        let end = if edit.get("end").is_some() { time(edit, "end")? } else { start };
        if end < start || end > duration {
            return Err(bad(COMMAND, "edit range falls outside the episode"));
        }
    }
    let mut warnings = vec!["Source timeline: saved decisions are preserved for review; no cuts, picture arrangement or graphics have been applied.".into()];
    let transcript = if let Some(value) = parsed.get("transcript.json") {
        Some(transcript(value, &sheet["episode"], duration, &mut warnings)?)
    } else {
        warnings.push("No transcript.json found. You can import a transcript later.".into());
        None
    };
    if documents.contains_key("graphics-edits.json") || documents.contains_key("graphics-decisions.json") {
        warnings
            .push("Saved graphics can become editable native cards with Apply saved edits. Native card layouts differ from the Graphics Lab designs.".into());
    }
    if sheet["episode"]["sources"].as_array().is_some_and(|a| a.len() > 1) {
        warnings.push("Multiple source files are listed. Add the corresponding recordings and synchronize them before applying a saved camera plan.".into());
    }
    Ok(Package {
        record: PodcastEpisode {
            package_path: sheet_path.to_string_lossy().into_owned(),
            media_path: String::new(),
            documents,
            warnings,
            cut_review: BTreeMap::new(),
            source_sequence: None,
            applied_cuts: vec![],
            sources: vec![],
            applied_decisions: vec![],
        },
        sheet,
        transcript,
        duration,
    })
}

fn transcript(value: &Value, episode: &Value, duration: Tick, warnings: &mut Vec<String>) -> Result<Transcript> {
    let words = value
        .get("words")
        .and_then(Value::as_array)
        .filter(|a| a.len() <= 200_000)
        .ok_or_else(|| bad(COMMAND, "transcript words must be an array of at most 200000 words"))?;
    let mut output =
        Transcript { language: value["language"].as_str().unwrap_or("en").into(), source: "Assembly Pro episode package".into(), ..Default::default() };
    let mut speakers = BTreeMap::new();
    let mut previous = Tick::ZERO;
    for word in words {
        let start = time(word, "start")?;
        let end = time(word, "end")?;
        if start < previous || end < start || end > duration {
            return Err(bad(COMMAND, "invalid transcript word order or range"));
        }
        previous = start;
        let mut result = Word::new(text(word, if word.get("punctuated_word").is_some() { "punctuated_word" } else { "word" })?, start, end);
        if let Some(id) = word.get("speaker").filter(|id| !id.is_null()) {
            let id = id.as_u64().filter(|id| *id < 128).ok_or_else(|| bad(COMMAND, "invalid transcript speaker"))?;
            let count = speakers.len() as u32;
            let index = *speakers.entry(id).or_insert_with(|| {
                let name = episode["speakers"]
                    .as_array()
                    .and_then(|a| a.iter().find(|v| v["id"].as_u64() == Some(id)))
                    .and_then(|v| v["name"].as_str())
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("Speaker {id}"));
                output.speakers.push(Speaker { name });
                count
            });
            result.speaker = Some(index);
        }
        if let Some(confidence) = word.get("confidence") {
            result.confidence =
                confidence.as_f64().filter(|v| v.is_finite() && *v >= 0.0 && *v <= 1.0).ok_or_else(|| bad(COMMAND, "invalid transcript confidence"))? as f32;
        }
        output.words.push(result);
    }
    // The native transcript requires non-overlapping words. Preserve the original JSON
    // and explicitly report any overlap normalization rather than discarding its evidence.
    if output.words.windows(2).any(|w| w.first().zip(w.get(1)).is_some_and(|(a, b)| a.end > b.start)) {
        warnings.push(
            "Overlapping transcript word ends were shortened for the native Text panel. Original word timings remain in the saved source document.".into(),
        );
        output.normalize();
    }
    output.check().map_err(|e| bad(COMMAND, e))?;
    Ok(output)
}

fn summary(record: &PodcastEpisode) -> Result<Value> {
    let sheet: Value = serde_json::from_str(record.documents.get("edits.json").ok_or_else(|| bad(COMMAND, "missing saved edit sheet"))?)
        .map_err(|e| bad(COMMAND, e.to_string()))?;
    Ok(json!({"episode":sheet["episode"], "edits":sheet["edits"], "documents":record.documents.keys().collect::<Vec<_>>(),
        "warnings":record.warnings, "packagePath":record.package_path, "mediaPath":record.media_path, "timeline":"source"}))
}

fn inspect_package(s: &mut Session, params: &Value) -> Result<Value> {
    summary(&load(s, text(params, "path")?)?.record)
}

pub fn inspect(s: &mut Session, params: &Value) -> Result<Value> {
    let id = match params.get("sequence") {
        Some(id) => ItemId(id.as_u64().ok_or_else(|| bad(COMMAND, "invalid sequence id"))?),
        None => s.state.active_sequence.ok_or(crate::EngineError::NoSequence)?,
    };
    let record = s.project.podcast_episodes.get(&id).ok_or_else(|| bad(COMMAND, "active sequence has no imported episode records"))?;
    let mut value = summary(record)?;
    value["sequence"] = json!(id.0);
    value["timeline"] = json!(if record.source_sequence.is_some() { "edited" } else { "source" });
    value["sourceSequence"] = json!(record.source_sequence.unwrap_or(id).0);
    value["sourceAvailable"] = json!(s.project.podcast_episodes.contains_key(&record.source_sequence.unwrap_or(id)));
    value["versions"] = json!(
        s.project
            .podcast_episodes
            .iter()
            .filter(|(_, r)| r.source_sequence == Some(id))
            .filter_map(|(key, _)| { s.project.item(*key).map(|item| json!({"sequence":key.0,"name":item.name})) })
            .collect::<Vec<_>>()
    );
    value["sources"] = json!(crate::podcast_sources::sources(s, id)?);
    let cuts = cut_records(record)?;
    let transcript = record
        .documents
        .get("transcript.json")
        .map(|raw| serde_json::from_str::<Value>(raw))
        .transpose()
        .map_err(|e| bad(COMMAND, e.to_string()))?
        .unwrap_or_else(|| json!({}));
    value["pacingPassages"] = json!(crate::podcast_pacing::passages(&cuts, &transcript)?);
    value["cuts"] = json!(cuts);
    value["appliedCuts"] = json!(record.applied_cuts);
    value["appliedDecisions"] = json!(record.applied_decisions);
    value["transcriptWords"] =
        json!(s.project.sequence(id).map(|sequence| assembly_edit::transcript::sequence_words(sequence, &s.project.transcripts).len()).unwrap_or(0));
    Ok(value)
}

pub(crate) fn import_one(s: &mut Session, params: &Value) -> Result<Value> {
    let mut package = load(s, text(params, "path")?)?;
    // Repeated import must not silently create a second version with the same saved decisions.
    for record in s.project.podcast_episodes.values() {
        if summary(record)?["episode"]["id"] == package.sheet["episode"]["id"] {
            return Err(bad(COMMAND, "this episode is already imported; open its existing sequence"));
        }
    }
    let media_path = if params.get("media").is_some() {
        text(params, "media")?.to_string()
    } else {
        let sources = package.sheet["episode"]["sources"]
            .as_array()
            .filter(|a| a.len() == 1)
            .ok_or_else(|| bad(COMMAND, "choose the episode's full-length recording with `media`; no unique source is declared"))?;
        let source = sources.first().ok_or_else(|| bad(COMMAND, "missing source"))?;
        let relative = Path::new(text(source, "file")?);
        if relative.components().any(|c| !matches!(c, Component::Normal(_) | Component::CurDir)) {
            return Err(bad(COMMAND, "episode source must be relative to its folder without parent traversal"));
        }
        Path::new(&package.record.package_path).parent().unwrap_or(Path::new(".")).join(relative).to_string_lossy().into_owned()
    };
    let source = s.media.open_file(&media_path, &*s.services)?;
    let info = source.info().clone();
    if matches!(info.kind, assembly_media::MediaKind::Still | assembly_media::MediaKind::ImageSequence) || (!info.has_video() && !info.has_audio()) {
        return Err(bad(COMMAND, "choose a full-length audio or video recording"));
    }
    let delta = (info.duration.0 as i128 - package.duration.0 as i128).abs();
    if info.duration <= Tick::ZERO || delta > Tick::from_seconds_f64(0.25).0 as i128 {
        return Err(bad(COMMAND, "recording duration differs from the episode by more than 250 ms; choose the matching unedited source"));
    }
    if package.transcript.as_ref().is_some_and(|t| t.words.iter().any(|w| w.end > info.duration)) {
        return Err(bad(COMMAND, "recording ends before the transcript; choose the full-length source"));
    }
    let identity = crate::relink::identity_of(&*s.services, &media_path).map_err(|e| bad(COMMAND, e.to_string()))?;
    let mut settings = SequenceSettings { frame_rate: FrameRate::FPS_30, preset: "Podcast source".into(), ..Default::default() };
    if let Some(video) = &info.video {
        settings.width = video.width;
        settings.height = video.height;
        settings.frame_rate = video.frame_rate;
        settings.par = video.par;
    }
    if let Some(audio) = &info.audio {
        settings.sample_rate = audio.sample_rate;
    } else {
        package
            .record
            .warnings
            .push("The selected recording has no audio stream. Transcript data is retained, but sequence text editing needs a recording with audio.".into());
    }
    if settings.width == 0 || settings.height == 0 || settings.width > 8192 || settings.height > 8192 || s.project.next_id > u64::MAX - 100_000 {
        return Err(bad(COMMAND, "unsupported media dimensions or project id range"));
    }
    package.record.media_path = media_path.clone();
    // Import is the sole automatic-generation boundary. Inspecting/hydrating or
    // reopening native documents must never recreate decisions removed by Undo.
    if let Some(raw) = package.record.documents.get("transcript.json") {
        let transcript: Value = serde_json::from_str(raw).map_err(|e| bad(COMMAND, e.to_string()))?;
        if crate::podcast_pacing::auto_tighten_pacing(&mut package.sheet, &transcript)? > 0 {
            let raw = serde_json::to_string(&package.sheet).map_err(|e| bad(COMMAND, e.to_string()))?;
            package.record.documents.insert("edits.json".into(), raw.into());
        }
    }
    if s.persistence.is_some() {
        match crate::podcast_panel::show_defaults(s, &package.sheet, None) {
            Ok(defaults) if defaults["status"] == "matched" => {
                package.record.documents.insert("native-show-profile.json".into(), defaults.to_string().into());
            }
            Err(error) => package.record.warnings.push(format!("Shared show defaults unavailable; episode package choices retained: {error}")),
            _ => {}
        }
    }
    let title = text(&package.sheet["episode"], "title")?.to_string();
    let rate = settings.frame_rate;
    let dimensions = (settings.width, settings.height);
    let markers_enabled = s.markers_enabled;
    let (media, sequence) = s.edit("Import podcast episode", |project, state| {
        let bin = project.add_bin(&title, None);
        let media = project.add_item(
            &info.name,
            Label::Blue,
            ItemKind::Media(MediaClip {
                media: MediaRef::File { path: media_path.clone() },
                info: info.clone(),
                interpret: Default::default(),
                mark_in: None,
                mark_out: None,
                markers: vec![],
                offline: false,
                proxy: None,
                identity: Some(identity),
            }),
            Some(bin),
        );
        if let Some(transcript) = package.transcript {
            project.transcripts.insert(media, Arc::new(transcript));
        }
        let sequence = project.new_sequence(&format!("{title} — Source"), settings, 2, 1, Some(bin));
        let link = project.alloc_id();
        for (present, kind) in [(info.has_video(), TrackKind::Video), (info.has_audio(), TrackKind::Audio)] {
            if !present {
                continue;
            }
            let mut clip = project
                .make_track_item(media, kind, Tick::ZERO, TimeRange::new(Tick::ZERO, info.duration), rate)
                .ok_or_else(|| bad(COMMAND, "cannot place source"))?;
            for effect in &mut clip.effects {
                assembly_project::resolve_auto_points(effect, dimensions, dimensions);
            }
            if info.has_audio() && info.has_video() {
                clip.link = Some(link);
            }
            let seq = project.sequence_mut(sequence).ok_or(crate::EngineError::NoSequence)?;
            let track = if kind == TrackKind::Video { seq.video_tracks.first_mut() } else { seq.audio_tracks.first_mut() }
                .ok_or_else(|| bad(COMMAND, "missing source track"))?;
            track.items.push(clip);
        }
        if markers_enabled && let Some(edits) = package.sheet["edits"].as_array() {
            for edit in edits {
                let start = time(edit, "start")?;
                let end = if edit.get("end").is_some() { time(edit, "end")? } else { start };
                let kind = text(edit, "kind")?;
                let marker = Marker {
                    id: MarkerId(project.alloc_id()),
                    start,
                    duration: end - start,
                    name: format!("{}: {}", kind, edit["label"].as_str().unwrap_or("Saved decision")),
                    comment: format!(
                        "Saved status: {}. Original record only; not applied to this source timeline.\n{}",
                        edit["status"].as_str().unwrap_or("pending"),
                        edit
                    ),
                    kind: if kind == "topic" { MarkerKind::Chapter } else { MarkerKind::Comment },
                    color: if kind == "cut" { Label::Rose } else { Label::Teal },
                };
                project.sequence_mut(sequence).ok_or(crate::EngineError::NoSequence)?.markers.push(marker);
            }
        }
        project.podcast_episodes.insert(sequence, package.record);
        state.active_sequence = Some(sequence);
        state.open_sequences.push(sequence);
        state.selection.clear();
        state.project_selection = vec![sequence];
        Ok((media, sequence))
    })?;
    s.media.insert_file(media, &media_path, source);
    s.set_playhead(Tick::ZERO);
    let mut result = inspect(s, &json!({"sequence":sequence.0}))?;
    result["media"] = json!(media.0);
    Ok(result)
}

fn seek(s: &mut Session, params: &Value) -> Result<Value> {
    let source_time = time(params, "seconds")?;
    let sequence = s.state.active_sequence.ok_or(crate::EngineError::NoSequence)?;
    let at = source_time_to_timeline(s, sequence, source_time)?;
    s.set_playhead(at);
    Ok(json!({"time":at.0,"sourceTime":source_time.0}))
}

pub(crate) fn source_time_to_timeline(s: &Session, sequence: ItemId, source_time: Tick) -> Result<Tick> {
    let record = s.project.podcast_episodes.get(&sequence).ok_or_else(|| bad(COMMAND, "no episode records for this sequence"))?;
    let seq = s.project.sequence(sequence).ok_or(crate::EngineError::NoSequence)?;
    let mut candidates = Vec::new();
    for clip in crate::podcast_intake::clock_track(&s.project, record, seq).into_iter().flat_map(|t| &t.items) {
        let Some(origin) = crate::podcast_intake::clock_offset(&s.project, record, clip.item) else {
            continue;
        };
        if !clip.enabled || clip.speed != 1.0 || clip.reverse || clip.frame_hold.is_some() {
            continue;
        }
        let local = source_time - origin;
        if local >= clip.source_in && local < clip.source_out() {
            let delta = local.0.checked_sub(clip.source_in.0).ok_or_else(|| bad(COMMAND, "invalid source time"))?;
            let at = clip.start.0.checked_add(delta).ok_or_else(|| bad(COMMAND, "invalid timeline time"))?;
            candidates.push(Tick(at));
        }
    }
    candidates.sort();
    candidates.dedup(); // Linked video/audio is one occurrence.
    if candidates.len() != 1 {
        return Err(bad(COMMAND, "this source time is removed, repeated or retimed; use the source recording to review it"));
    }
    let at = candidates.first().copied().ok_or_else(|| bad(COMMAND, "source time is not on this timeline"))?;
    Ok(at)
}

// Effective native review is separate from saved the reference editor application history.
fn cut_records(record: &PodcastEpisode) -> Result<Vec<Value>> {
    let sheet = summary(record)?;
    let mut cuts = Vec::new();
    for edit in sheet["edits"].as_array().into_iter().flatten().filter(|e| e["kind"] == "cut") {
        let id = text(edit, "id")?;
        let status = record.cut_review.get(id).copied().unwrap_or(match edit["status"].as_str() {
            Some("approved") => PodcastCutStatus::Approved,
            Some("dismissed") => PodcastCutStatus::Skipped,
            _ => PodcastCutStatus::Pending,
        });
        let range = edit.get("aiRefined").filter(|v| !v.is_null()).unwrap_or(edit);
        let mut cut = edit.clone();
        cut["reviewStatus"] = json!(status);
        cut["reviewStart"] = range["start"].clone();
        cut["reviewEnd"] = range["end"].clone();
        cut["automaticPacing"] = json!(crate::podcast_pacing::is_pacing(&cut));
        cut["included"] = json!(crate::podcast_pacing::included(&cut));
        cuts.push(cut);
    }
    Ok(cuts)
}

fn review_cut(s: &mut Session, params: &Value) -> Result<Value> {
    let sequence = s.state.active_sequence.ok_or(crate::EngineError::NoSequence)?;
    let record = s.project.podcast_episodes.get(&sequence).ok_or_else(|| bad(COMMAND, "no imported episode"))?;
    if record.source_sequence.is_some() {
        return Err(bad(COMMAND, "open the source sequence to change reviews"));
    }
    let id = text(params, "id")?.to_owned();
    if !cut_records(record)?.iter().any(|e| e["id"] == id) {
        return Err(bad(COMMAND, "unknown cut id"));
    }
    let status: PodcastCutStatus = serde_json::from_value(params["status"].clone()).map_err(|_| bad(COMMAND, "status must be approved, skipped or pending"))?;
    s.edit("Review podcast cut", |project, _| {
        project.podcast_episodes.get_mut(&sequence).ok_or(crate::EngineError::NoSequence)?.cut_review.insert(id.clone(), status);
        Ok(())
    })?;
    Ok(json!({"id":id,"status":status}))
}

fn apply_cuts(s: &mut Session, _: &Value) -> Result<Value> {
    create_version(s, false)
}

fn preview_cuts(s: &mut Session, params: &Value) -> Result<Value> {
    let sequence = s.state.active_sequence.ok_or(crate::EngineError::NoSequence)?;
    let record = s.project.podcast_episodes.get(&sequence).ok_or_else(|| bad(COMMAND, "no imported episode"))?;
    if record.source_sequence.is_some() {
        return Err(bad(COMMAND, "review the source sequence to preview a cut"));
    }
    let ids = params["ids"].as_array().filter(|a| !a.is_empty() && a.len() <= 20000).ok_or_else(|| bad(COMMAND, "provide cut IDs to preview"))?;
    let mut requested = std::collections::BTreeSet::new();
    for id in ids {
        if !requested.insert(id.as_str().ok_or_else(|| bad(COMMAND, "invalid cut ID"))?) {
            return Err(bad(COMMAND, "duplicate cut ID"));
        }
    }
    let after = params["after"].as_bool().ok_or_else(|| bad(COMMAND, "after must be true or false"))?;
    let cuts = cut_records(record)?;
    let selected: Vec<_> = cuts.iter().filter(|c| c["id"].as_str().is_some_and(|id| requested.contains(id))).collect();
    if selected.len() != requested.len() {
        return Err(bad(COMMAND, "unknown cut ID"));
    }
    let transcript = record
        .documents
        .get("transcript.json")
        .map(|raw| serde_json::from_str::<Value>(raw))
        .transpose()
        .map_err(|e| bad(COMMAND, e.to_string()))?
        .unwrap_or_else(|| json!({}));
    let passages = crate::podcast_pacing::passages(&cuts, &transcript)?;
    let ranges = selected
        .iter()
        .map(|cut| {
            let a = time(cut, "reviewStart")?;
            let b = time(cut, "reviewEnd")?;
            if b <= a {
                return Err(bad(COMMAND, "invalid preview cut range"));
            }
            Ok(TimeRange::from_bounds(a, b))
        })
        .collect::<Result<Vec<_>>>()?;
    let ranges = assembly_edit::transcript::merge_ranges(ranges);
    let first = ranges.first().ok_or_else(|| bad(COMMAND, "empty preview"))?;
    let last = ranges.last().ok_or_else(|| bad(COMMAND, "empty preview"))?;
    let fallback = crate::podcast_pacing::Passage {
        ids: requested.iter().map(|s| s.to_string()).collect(),
        start: first.start,
        end: last.end(),
        ranges,
        words: Vec::new(),
        exception: false,
        families: [0; 3],
    };
    let passage = passages.iter().find(|p| p.ids.len() == requested.len() && p.ids.iter().all(|id| requested.contains(id.as_str()))).unwrap_or(&fallback);
    let duration = time(&summary(record)?["episode"], "durationSeconds")?;
    let context = params
        .get("context")
        .map(|v| v.as_f64().filter(|n| n.is_finite() && *n >= 0.1 && *n <= 30.0).ok_or_else(|| bad(COMMAND, "context must be 0.1–30 seconds")))
        .transpose()?
        .unwrap_or(1.0);
    let segments = passage.preview(after, Tick::from_seconds_f64(context), duration);
    let segments = segments.into_iter().map(|r| preview_source_range(s, sequence, r)).collect::<Result<Vec<_>>>()?;
    Ok(json!({"segments":segments}))
}

/// Map a complete source range, rejecting interior holes, repeats and retiming.
pub(crate) fn preview_source_range(s: &Session, sequence: ItemId, r: TimeRange) -> Result<TimeRange> {
    if r.start < Tick::ZERO || r.duration <= Tick::ZERO || r.start.0.checked_add(r.duration.0).is_none() {
        return Err(bad(COMMAND, "invalid source preview range"));
    }
    let record = s.project.podcast_episodes.get(&sequence).ok_or_else(|| bad(COMMAND, "no imported episode"))?;
    let a = source_time_to_timeline(s, sequence, r.start)?;
    let b = source_time_to_timeline(s, sequence, r.end() - Tick(1))? + Tick(1);
    if b - a != r.duration {
        return Err(bad(COMMAND, "source recording was edited; this preview needs an intact source range"));
    }
    // Matching endpoints alone miss a hole or a reordered clip in the middle.
    let seq = s.project.sequence(sequence).ok_or(crate::EngineError::NoSequence)?;
    let offset = a.0.checked_sub(r.start.0).ok_or_else(|| bad(COMMAND, "invalid preview offset"))?;
    let mut coverage = Vec::new();
    for clip in crate::podcast_intake::clock_track(&s.project, record, seq).into_iter().flat_map(|t| &t.items) {
        let Some(origin) = crate::podcast_intake::clock_offset(&s.project, record, clip.item) else {
            continue;
        };
        if !clip.enabled {
            continue;
        }
        if (clip.speed != 1.0 || clip.reverse || clip.frame_hold.is_some()) && clip.start < b && clip.end() > a {
            return Err(bad(COMMAND, "source recording is retimed; preview requires an intact source range"));
        }
        let from = (clip.source_in + origin).max(r.start);
        let to = (clip.source_out() + origin).min(r.end());
        if to > from {
            if clip.start.0.checked_sub((clip.source_in + origin).0) != Some(offset) {
                return Err(bad(COMMAND, "source recording was rearranged; preview requires an intact source range"));
            }
            coverage.push(TimeRange::from_bounds(from, to));
        }
    }
    if assembly_edit::transcript::merge_ranges(coverage) != vec![r] {
        return Err(bad(COMMAND, "source recording has a gap; preview requires an intact source range"));
    }
    Ok(TimeRange::from_bounds(a, b))
}

// An explicit user choice prepares approved pause trims; creating the edited
// timeline remains a separate review/apply action.

pub(crate) fn create_version(s: &mut Session, defer_cuts: bool) -> Result<Value> {
    let source_id = s.state.active_sequence.ok_or(crate::EngineError::NoSequence)?;
    let mut record = s.project.podcast_episodes.get(&source_id).cloned().ok_or_else(|| bad(COMMAND, "no imported episode"))?;
    if record.source_sequence.is_some() {
        return Err(bad(COMMAND, "open the source sequence to create a new edit; cuts cannot be applied twice"));
    }
    let mut sequence = s.active_sequence().ok_or(crate::EngineError::NoSequence)?.clone();
    if sequence.all_tracks().any(|t| t.locked && !t.items.is_empty())
        || sequence.caption_tracks.iter().any(|t| !t.captions.is_empty() && (t.locked || !t.sync_lock))
    {
        return Err(bad(COMMAND, "unlock populated tracks and enable caption sync before applying cuts"));
    }
    // The upstream ripple primitive does not remap sequence-time mixer automation.
    let animated_mix = |mix: &assembly_project::mixer::MixerStrip, effects: &[assembly_project::EffectInstance]| {
        mix.lanes.values().any(|p| !p.keyframes.is_empty()) || effects.iter().any(|e| e.params.values().any(|p| !p.keyframes.is_empty()))
    };
    if animated_mix(&sequence.master_mixer, &sequence.master_effects)
        || sequence.all_tracks().chain(sequence.submix_tracks.iter()).any(|t| animated_mix(&t.mixer, &t.effects))
    {
        return Err(bad(COMMAND, "apply saved cuts before adding track or master automation; its timing cannot be transferred yet"));
    }
    // Source-time decisions require an untrimmed, unretimed primary recording.
    // Generated Picture/PIP copies are presentation layers, not extra recordings.
    let panel_media: Value = record
        .documents
        .get("native-panel-media.json")
        .map(|v| serde_json::from_str(v))
        .transpose()
        .map_err(|e| bad(COMMAND, e.to_string()))?
        .unwrap_or_default();
    let picture: Value = record
        .documents
        .get("native-panel-picture.json")
        .map(|v| serde_json::from_str(v))
        .transpose()
        .map_err(|e| bad(COMMAND, e.to_string()))?
        .unwrap_or_default();
    let mut managed: std::collections::BTreeSet<_> = panel_media
        .as_object()
        .into_iter()
        .flat_map(|o| o.values())
        .flat_map(|v| v.as_array().into_iter().flatten())
        .flat_map(crate::podcast_panel_media::clip_ids)
        .collect();
    let picture_tracks: std::collections::BTreeSet<_> = picture["tracks"].as_array().into_iter().flatten().filter_map(Value::as_u64).collect();
    managed.extend(sequence.video_tracks.iter().filter(|t| picture_tracks.contains(&t.id.0)).flat_map(|t| t.items.iter().map(|c| c.id.0)));
    let duration = time(&summary(&record)?["episode"], "durationSeconds")?;
    let end = if record.documents.contains_key("native-intake.json") {
        // Split recordings share one reviewed episode clock. An intact mapping
        // spans every segment; visual camera copies cannot establish coverage.
        let mapped = preview_source_range(s, source_id, TimeRange::new(Tick::ZERO, duration))?;
        if mapped.start != Tick::ZERO || sequence.duration() != duration {
            return Err(bad(COMMAND, "source recordings were moved or extended; apply cuts to the intact episode clock"));
        }
        duration
    } else {
        let primary: Vec<_> = sequence
            .all_tracks()
            .flat_map(|t| &t.items)
            .filter(|clip| !managed.contains(&clip.id.0))
            .filter(|clip| {
                s.project
                    .item(clip.item)
                    .is_some_and(|item| matches!(&item.kind, ItemKind::Media(m) if matches!(&m.media, MediaRef::File { path } if path == &record.media_path)))
            })
            .collect();
        let tolerance = sequence.settings.frame_rate.frame_duration().max(Tick::from_seconds_f64(0.001));
        let repeated_track_kind = [TrackKind::Video, TrackKind::Audio]
            .iter()
            .any(|kind| sequence.all_tracks().filter(|t| &t.kind == kind).flat_map(|t| &t.items).filter(|c| primary.iter().any(|p| p.id == c.id)).count() > 1);
        if primary.is_empty()
            || repeated_track_kind
            || primary.iter().any(|c| {
                let media_duration = s.project.item(c.item).and_then(|i| i.as_media()).map(|m| m.duration()).unwrap_or_default();
                c.start != Tick::ZERO
                    || c.source_in != Tick::ZERO
                    || c.speed != 1.0
                    || c.reverse
                    || c.frame_hold.is_some()
                    || !c.enabled
                    || (c.duration.0 - media_duration.0).abs() > tolerance.0
            })
        {
            return Err(bad(COMMAND, "source recording was trimmed, moved or retimed; apply saved cuts to an intact imported source"));
        }
        primary.iter().map(|c| c.end()).min().ok_or(crate::EngineError::NoSequence)?
    };
    let video = !sequence.video_tracks.iter().all(|t| t.items.is_empty());
    let rate = sequence.settings.frame_rate;
    let mut ranges = Vec::new();
    for cut in cut_records(&record)?.iter().filter(|e| e["included"] == true) {
        let a = time(cut, "reviewStart")?;
        let b = time(cut, "reviewEnd")?;
        if b <= a || b > duration {
            return Err(bad(COMMAND, "approved cut has an invalid or out-of-bounds range"));
        }
        let snap = |t: Tick| if video { rate.snap_nearest(t).min(end) } else { t.min(end) };
        let range = TimeRange::from_bounds(snap(a), snap(b));
        if range.duration <= Tick::ZERO {
            return Err(bad(COMMAND, "approved cut is shorter than one timeline frame"));
        }
        ranges.push(range);
    }
    let ranges = assembly_edit::transcript::merge_ranges(ranges);
    let removed = Tick(ranges.iter().map(|r| r.duration.0).sum());
    if removed == Tick::ZERO && !defer_cuts {
        return Err(bad(COMMAND, "approve at least one cut first"));
    }
    if removed >= end {
        return Err(bad(COMMAND, "approved cuts would remove the entire recording"));
    }
    let title = summary(&record)?["episode"]["title"].as_str().unwrap_or("Podcast").to_string();
    let mut version = 1;
    let name = loop {
        let candidate = format!("{title} — Edited {version}");
        if !s.project.items.values().any(|item| item.name == candidate) {
            break candidate;
        }
        version += 1;
    };
    record.source_sequence = Some(source_id);
    record.applied_cuts = ranges.clone();
    let media = s.media.clone();
    let id = s.edit("Apply approved podcast cuts", move |project, state| {
        if !defer_cuts {
            ripple(project, &mut sequence, &ranges, &media, video)?;
            smooth_cuts(project, &mut sequence, &record, &ranges)?;
        }
        sequence.check().map_err(crate::EngineError::Other)?;
        let bin = project.root.parent_of(source_id);
        let id = project.add_item(&name, Label::Teal, ItemKind::Sequence(assembly_project::SharedSequence::new(sequence)), bin);
        project.podcast_episodes.insert(id, record);
        state.active_sequence = Some(id);
        state.open_sequences.push(id);
        state.selection.clear();
        state.project_selection = vec![id];
        Ok(id)
    })?;
    s.set_playhead(Tick::ZERO);
    Ok(json!({"sequence":id.0,"sourceSequence":source_id.0,"removedSeconds":removed.0 as f64 / assembly_time::TICKS_PER_SECOND as f64}))
}

pub(crate) fn ripple(
    project: &mut assembly_project::Project,
    sequence: &mut assembly_project::Sequence,
    ranges: &[TimeRange],
    media: &crate::MediaPool,
    video: bool,
) -> Result<()> {
    let snapshot = project.clone();
    let durations = |id| crate::media_duration(&snapshot, media, id);
    let starts = |id| crate::media_start(&snapshot, id);
    let mut ctx = assembly_edit::EditCtx {
        next_id: &mut project.next_id,
        media_duration: &durations,
        media_start: &starts,
        min_duration: if video { sequence.settings.frame_rate.frame_duration() } else { Tick(1) },
    };
    assembly_edit::transcript::ripple_delete_ranges(sequence, ranges.to_vec(), &mut ctx);
    // Native extract moves clips/captions; map sequence annotations as well.
    let map_time = |t: Tick| t - Tick(ranges.iter().map(|r| (t - r.start).max(Tick::ZERO).min(r.duration).0).sum());
    sequence.markers.retain_mut(|m| {
        let start = map_time(m.start);
        let end = map_time(m.start + m.duration);
        let removed = ranges.iter().any(|r| r.contains(m.start)) && end == start;
        m.start = start;
        m.duration = end - start;
        !removed
    });
    sequence.mark_in = sequence.mark_in.map(map_time);
    sequence.mark_out = sequence.mark_out.map(map_time);
    sequence.work_area = sequence.work_area.map(|r| TimeRange::from_bounds(map_time(r.start), map_time(r.end())));
    Ok(())
}

/// Fade only kept samples at each new join. No deleted speech is brought back as handles.
pub(crate) fn smooth_cuts(
    project: &mut assembly_project::Project,
    sequence: &mut assembly_project::Sequence,
    record: &PodcastEpisode,
    ranges: &[TimeRange],
) -> Result<()> {
    use assembly_project::{Transition, TransitionAlign, TransitionId};
    let sheet: Value = serde_json::from_str(record.documents.get("edits.json").ok_or_else(|| bad("podcast.episode.applyCuts", "missing edit sheet"))?)
        .map_err(|e| bad("podcast.episode.applyCuts", e.to_string()))?;
    let mut removed = Tick::ZERO;
    for r in ranges {
        let mut millis: f64 = 0.0;
        for edit in sheet["edits"].as_array().into_iter().flatten().filter(|e| e["kind"] == "cut" || e["kind"] == "censor") {
            let status = edit["id"].as_str().and_then(|id| record.cut_review.get(id)).copied().unwrap_or(if edit["status"] == "approved" {
                PodcastCutStatus::Approved
            } else if edit["status"] == "dismissed" {
                PodcastCutStatus::Skipped
            } else {
                PodcastCutStatus::Pending
            });
            let approved = status == PodcastCutStatus::Approved || (crate::podcast_pacing::is_pacing(edit) && status != PodcastCutStatus::Skipped);
            if !approved {
                continue;
            }
            let refined = if edit["aiRefined"].is_object() { &edit["aiRefined"] } else { edit };
            let (Some(a), Some(b)) = (refined["start"].as_f64(), refined["end"].as_f64()) else { continue };
            // Video ranges are rounded to frames by the apply operation.
            let tolerance = sequence.settings.frame_rate.frame_duration().seconds();
            if b > r.start.seconds() - tolerance
                && a < r.end().seconds() + tolerance
                && let Some(v) = edit.get("crossfadeMs")
            {
                let n = v
                    .as_f64()
                    .filter(|n| n.is_finite() && *n >= 0.0 && *n <= 200.0)
                    .ok_or_else(|| bad("podcast.episode.applyCuts", "crossfadeMs must be 0–200"))?;
                millis = millis.max(n);
            }
        }
        let join = r.start - removed;
        removed += r.duration;
        if millis == 0.0 {
            continue;
        }
        let half = Tick::from_seconds_f64(millis / 2000.0);
        for track in &mut sequence.audio_tracks {
            let left = track.items.iter().find(|c| c.enabled && c.end() == join).cloned();
            let right = track.items.iter().find(|c| c.enabled && c.start == join).cloned();
            for (clip, incoming) in [(left, false), (right, true)] {
                let Some(clip) = clip else { continue };
                let duration = half.min(Tick(clip.duration.0 / 2));
                if duration <= Tick::ZERO {
                    continue;
                }
                let start = if incoming { join } else { join - duration };
                if track.transitions.iter().any(|t| t.range().overlaps(&TimeRange::new(start, duration))) {
                    continue;
                }
                track.transitions.push(Transition {
                    id: TransitionId(project.alloc_id()),
                    effect: crate::presets::effect_instance("constant_power"),
                    start,
                    duration,
                    from: if incoming { None } else { Some(clip.id) },
                    to: if incoming { Some(clip.id) } else { None },
                    align: if incoming { TransitionAlign::StartAtCut } else { TransitionAlign::EndAtCut },
                    reverse: false,
                });
            }
        }
    }
    Ok(())
}

pub fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: "podcast.episode.previewCuts",
            label: "Plan a before/after cut preview",
            menu: &[],
            shortcut: None,
            params: r#"{"ids":[str],"after":bool}"#,
            enabled: always,
            run: preview_cuts,
            journal: false,
        },
        CommandSpec {
            id: "podcast.episode.reviewCut",
            label: "Review podcast cut",
            menu: &[],
            shortcut: None,
            params: r#"{"id":str,"status":"approved|skipped|pending"}"#,
            enabled: always,
            run: review_cut,
            journal: true,
        },
        CommandSpec {
            id: "podcast.episode.applyCuts",
            label: "Apply approved cuts to a new sequence",
            menu: &[],
            shortcut: None,
            params: "{}",
            enabled: always,
            run: apply_cuts,
            journal: true,
        },
        CommandSpec {
            id: "podcast.episode.seek",
            label: "Seek episode source time",
            menu: &[],
            shortcut: None,
            params: r#"{"seconds":number}"#,
            enabled: always,
            run: seek,
            journal: false,
        },
        CommandSpec {
            id: COMMAND,
            label: "Import Assembly Pro episode…",
            menu: &["File"],
            shortcut: None,
            params: r#"{"path":str,"media":str?}"#,
            enabled: always,
            run: crate::podcast_sources::import,
            journal: true,
        },
        CommandSpec {
            id: "podcast.episode.inspectPackage",
            label: "Inspect episode package",
            menu: &[],
            shortcut: None,
            params: r#"{"path":str}"#,
            enabled: always,
            run: inspect_package,
            journal: false,
        },
        CommandSpec {
            id: "podcast.episode.inspect",
            label: "Inspect imported episode",
            menu: &[],
            shortcut: None,
            params: r#"{"sequence":id?}"#,
            enabled: always,
            run: inspect,
            journal: false,
        },
    ]
}
