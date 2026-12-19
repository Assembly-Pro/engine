//! Raw recording intake. Explicit placements become one undoable native source
//! timeline; no prepared package, inferred editorial decisions or source writes.
use crate::{
    EngineError, Result, Session,
    commands::{CommandSpec, always, bad},
};
use assembly_project::{ItemId, MediaRef, PodcastEpisode, PodcastSource, Project, Sequence, SequenceSettings, Track, TrackId, TrackKind};
use assembly_time::{FrameRate, Tick, TimeRange};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
const CMD: &str = "podcast.intake.create";
const RECEIPT: &str = "native-intake.json";
const MAX_SECONDS: f64 = 43_200.0;

/// Media offsets for the chosen episode clock; prepared packages use one source.
pub(crate) fn clock_offset(project: &Project, record: &PodcastEpisode, item: ItemId) -> Option<Tick> {
    if let Some(raw) = record.documents.get(RECEIPT) {
        let receipt: Value = serde_json::from_str(raw).ok()?;
        if !receipt["clockItems"].as_array()?.iter().any(|v| v.as_u64() == Some(item.0)) {
            return None;
        }
        return record.sources.iter().find(|r| r.item == item).map(|r| r.offset);
    }
    project.item(item).and_then(|i| i.as_media()).filter(|m| matches!(&m.media, MediaRef::File{path} if path==&record.media_path)).map(|_| Tick::ZERO)
}

/// Original clock track, including while Picture hides it or audio is muted.
/// Presentation copies must never become additional source-time occurrences.
pub(crate) fn clock_track<'a>(project: &Project, record: &PodcastEpisode, sequence: &'a Sequence) -> Option<&'a Track> {
    if record.documents.contains_key(RECEIPT) {
        let source = record.sources.iter().find(|r| clock_offset(project, record, r.item).is_some())?;
        return source.video_track.or(source.audio_track).and_then(|id| sequence.track(id));
    }
    sequence.all_tracks().find(|t| t.items.iter().any(|c| clock_offset(project, record, c.item).is_some()))
}

fn number(v: &Value) -> Result<Tick> {
    v.as_f64()
        .filter(|v| v.is_finite() && v.abs() <= MAX_SECONDS)
        .map(Tick::from_seconds_f64)
        .ok_or_else(|| bad(CMD, "Start times must be between minus and plus 12 hours"))
}
fn name(v: &Value) -> Result<String> {
    v.as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= 240)
        .map(|s| s.trim().to_owned())
        .ok_or_else(|| bad(CMD, "Use a nonempty name of at most 240 bytes"))
}
#[derive(Clone)]
struct Placement {
    item: ItemId,
    start: Tick,
    duration: Tick,
}
struct Group {
    name: String,
    name_origin: &'static str,
    video: bool,
    audio: bool,
    placements: Vec<Placement>,
}
fn create(s: &mut Session, p: &Value) -> Result<Value> {
    if !s.project.podcast_episodes.is_empty() {
        // A retry must not rebuild tracks or overwrite names the editor changed.
        // Only the exact original plan is a retry; changed plans need a new project.
        for (id, record) in &s.project.podcast_episodes {
            if record.source_sequence.is_none()
                && let Some(receipt) = record.documents.get(RECEIPT).and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                && receipt.get("plan") == Some(p)
                && let Some(sequence) = s.project.sequence(*id)
            {
                return Ok(json!({"sequence":id.0,"duration":receipt["durationTicks"].as_i64().map(Tick).unwrap_or_else(||sequence.duration()).seconds(),
                    "recordings":record.sources.len(),"alreadyApplied":true}));
            }
        }
        return Err(bad(CMD, "This project already has an episode. Open it or start a new project."));
    }
    let title = name(&p["title"])?;
    let raw = p["groups"].as_array().filter(|g| !g.is_empty() && g.len() <= 32).ok_or_else(|| bad(CMD, "Choose 1–32 camera or microphone groups"))?;
    let index =
        |key: &str| p[key].as_u64().and_then(|n| usize::try_from(n).ok()).filter(|n| *n < raw.len()).ok_or_else(|| bad(CMD, format!("Choose a valid {key}")));
    let clock = index("clockGroup")?;
    let audio_groups: BTreeSet<usize> = if let Some(values) = p.get("audioGroups") {
        let values = values.as_array().filter(|a| !a.is_empty() && a.len() <= raw.len()).ok_or_else(|| bad(CMD, "Choose at least one dialogue audio group"))?;
        let mut indexes = BTreeSet::new();
        for value in values {
            let n = value
                .as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .filter(|n| *n < raw.len())
                .ok_or_else(|| bad(CMD, "Choose valid dialogue audio groups"))?;
            if !indexes.insert(n) {
                return Err(bad(CMD, "Dialogue audio group is repeated"));
            }
        }
        indexes
    } else {
        BTreeSet::from([index("audioGroup")?])
    };
    let mut groups = Vec::new();
    let mut group_names = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let mut settings = SequenceSettings { frame_rate: FrameRate::FPS_30, preset: "Podcast source".into(), ..Default::default() };
    let mut camera_count = 0;
    let mut microphone_count = 0;
    for g in raw {
        let rows = g["clips"].as_array().filter(|a| !a.is_empty() && a.len() <= 512).ok_or_else(|| bad(CMD, "Each group needs 1–512 recordings"))?;
        let mut placements = Vec::new();
        let mut kind = None;
        for row in rows {
            let item = ItemId(row["item"].as_u64().ok_or_else(|| bad(CMD, "Invalid recording"))?);
            if !seen.insert(item) || seen.len() > 512 {
                return Err(bad(CMD, "Each recording may appear only once; maximum 512 recordings"));
            }
            let m = s.project.item(item).and_then(|i| i.as_media()).ok_or_else(|| bad(CMD, "Recording is no longer in the project"))?;
            if m.offline
                || m.duration() <= Tick::ZERO
                || m.duration() > Tick::from_seconds_f64(MAX_SECONDS)
                || (!m.info.has_video() && !m.info.has_audio())
                || matches!(m.info.kind, assembly_media::MediaKind::Still | assembly_media::MediaKind::ImageSequence)
            {
                return Err(bad(CMD, "Choose online audio/video recordings up to 12 hours"));
            }
            let k = (m.info.has_video(), m.info.has_audio());
            if kind.is_some_and(|existing| existing != k) {
                return Err(bad(CMD, "Keep recordings from different camera/audio types in separate groups"));
            }
            kind = Some(k);
            placements.push(Placement { item, start: number(&row["start"])?, duration: m.duration() });
        }
        placements.sort_by_key(|c| (c.start, c.item));
        let (video, audio) = kind.ok_or_else(|| bad(CMD, "Empty group"))?;
        let generic = if video {
            camera_count += 1;
            format!("Camera {camera_count}")
        } else {
            microphone_count += 1;
            format!("Microphone {microphone_count}")
        };
        let (label, name_origin) = match g.get("name") {
            Some(value) => (name(value)?, "provided"),
            None => (generic, "generic"),
        };
        if !group_names.insert(label.clone()) {
            return Err(bad(CMD, "Give each recording group a different name"));
        }
        groups.push(Group { name: label, name_origin, video, audio, placements });
    }
    if audio_groups.iter().any(|index| !groups.get(*index).is_some_and(|g| g.audio)) {
        return Err(bad(CMD, "The dialogue group has no audio"));
    }
    // Default picture is independent of import order, the sync clock and dialogue.
    // Older/manual plans retain their first-camera behavior when this is omitted.
    let primary_video = if p.get("primaryVideoGroup").is_some() {
        let selected = index("primaryVideoGroup")?;
        if !groups.get(selected).is_some_and(|g| g.video) {
            return Err(bad(CMD, "The primary video group has no video"));
        }
        Some(selected)
    } else {
        groups.iter().position(|g| g.video)
    };
    if let Some(selected) = primary_video {
        let video = groups[selected]
            .placements
            .first()
            .and_then(|c| s.project.item(c.item))
            .and_then(|i| i.as_media())
            .and_then(|m| m.info.video.as_ref())
            .ok_or_else(|| bad(CMD, "Missing primary video recording"))?;
        settings.width = video.width;
        settings.height = video.height;
        settings.frame_rate = video.frame_rate;
        settings.par = video.par;
    }
    // Frame-align the A/V pair together. Pure audio retains sample timing.
    for g in &mut groups {
        let mut previous: Option<(Tick, Tick)> = None;
        for c in &mut g.placements {
            let raw_end = c.start + c.duration;
            if g.video {
                // Explicit back-to-back files must still meet after each A/V
                // segment loses its subframe tail. One tick permits JSON's
                // seconds roundtrip without absorbing a deliberate timing gap.
                c.start = previous
                    .filter(|(raw, _)| c.start.0.abs_diff(raw.0) <= 1)
                    .map(|(_, aligned)| aligned)
                    .unwrap_or_else(|| settings.frame_rate.snap_nearest(c.start));
                c.duration = settings.frame_rate.snap(c.duration);
            }
            previous = Some((raw_end, c.start + c.duration));
        }
        if g.placements.iter().any(|c| c.duration <= Tick::ZERO)
            || g.placements.windows(2).any(|w| w.first().zip(w.get(1)).is_some_and(|(a, b)| a.start + a.duration > b.start))
        {
            return Err(bad(CMD, "Recordings overlap within a group. Correct their times or give separate cameras different groups."));
        }
    }
    let clock_group = groups.get(clock).ok_or_else(|| bad(CMD, "Missing clock group"))?;
    if clock_group.placements.first().is_none_or(|c| c.start != Tick::ZERO)
        || clock_group.placements.windows(2).any(|w| w.first().zip(w.get(1)).is_some_and(|(a, b)| a.start + a.duration != b.start))
    {
        return Err(bad(CMD, "The episode clock must start at zero and its recordings must join without gaps"));
    }
    let duration = clock_group.placements.last().map(|c| c.start + c.duration).ok_or_else(|| bad(CMD, "Empty episode"))?;
    if duration > Tick::from_seconds_f64(MAX_SECONDS) {
        return Err(bad(CMD, "The assembled episode exceeds 12 hours"));
    }
    for g in &groups {
        for c in &g.placements {
            let overlap = (c.start + c.duration).min(duration) - c.start.max(Tick::ZERO);
            if overlap <= Tick::ZERO || (g.video && settings.frame_rate.snap(overlap) <= Tick::ZERO) {
                return Err(bad(CMD, "A recording has no usable overlap with the episode clock. Correct its timing or leave it out."));
            }
        }
    }
    let clock_items: Vec<_> = clock_group.placements.iter().map(|c| c.item.0).collect();
    let audio_items: Vec<_> = audio_groups.iter().filter_map(|index| groups.get(*index)).flat_map(|g| g.placements.iter().map(|c| c.item.0)).collect();
    let primary = clock_group.placements.first().ok_or_else(|| bad(CMD, "Missing clock"))?.item;
    let media_path = match s.project.item(primary).and_then(|i| i.as_media()).map(|m| &m.media) {
        Some(MediaRef::File { path }) => path.clone(),
        _ => String::new(),
    };
    if settings.width == 0 || settings.height == 0 || settings.width > 8192 || settings.height > 8192 || s.project.next_id > u64::MAX - 100_000 {
        return Err(bad(CMD, "Unsupported source dimensions or project ID range"));
    }
    let sequence = s.edit("Assemble raw podcast", |project, state| {
        let bin = project.add_bin(&title, None);
        let sequence = project.new_sequence(&format!("{title} — Source"), settings.clone(), 0, 0, Some(bin));
        let mut sources = Vec::new();
        let mut feeds = Vec::new();
        let mut recorded_groups = Vec::new();
        for (index, g) in groups.iter().enumerate() {
            let video_track = if g.video { Some(TrackId(project.alloc_id())) } else { None };
            let audio_track = if g.audio { Some(TrackId(project.alloc_id())) } else { None };
            let mut vt = video_track.map(|id| Track::new(id, TrackKind::Video, g.name.clone()));
            let mut at = audio_track.map(|id| Track::new(id, TrackKind::Audio, if g.video { format!("{} audio", g.name) } else { g.name.clone() }));
            let mut recordings = Vec::new();
            if let Some(t) = &mut vt {
                t.enabled = primary_video == Some(index);
                feeds.push(json!({"id":format!("camera-{index}"),"kind":"camera","name":g.name,
                    "source":format!("group-{index}-{}",g.placements.first().ok_or_else(||bad(CMD,"Empty group"))?.item.0),
                    "track":feeds.len(),"people":[]}));
            }
            if let Some(t) = &mut at {
                t.muted = !audio_groups.contains(&index);
                t.enabled = audio_groups.contains(&index);
            }
            for c in &g.placements {
                let start = c.start.max(Tick::ZERO);
                let source_in = start - c.start;
                let mut d = (c.duration - source_in).min(duration - start);
                if g.video {
                    d = settings.frame_rate.snap(d);
                }
                let link = project.alloc_id();
                for (kind, track) in [(TrackKind::Video, &mut vt), (TrackKind::Audio, &mut at)] {
                    if let Some(t) = track {
                        let mut clip = project
                            .make_track_item(c.item, kind, start, TimeRange::new(source_in, d), settings.frame_rate)
                            .ok_or_else(|| bad(CMD, "Cannot place recording"))?;
                        clip.start = start;
                        clip.source_in = source_in;
                        clip.duration = d;
                        clip.link = Some(link);
                        let dimensions = project
                            .item(c.item)
                            .and_then(|i| i.as_media())
                            .and_then(|m| m.info.video.as_ref())
                            .map(|v| (v.width, v.height))
                            .unwrap_or((settings.width, settings.height));
                        for e in &mut clip.effects {
                            assembly_project::resolve_auto_points(e, dimensions, (settings.width, settings.height));
                        }
                        t.items.push(clip);
                    }
                }
                sources.push(PodcastSource {
                    id: format!("group-{index}-{}", c.item.0),
                    item: c.item,
                    offset: c.start,
                    video_track,
                    audio_track,
                    sync_method: "reviewed intake placement".into(),
                });
                let item = project.item(c.item).ok_or_else(|| bad(CMD, "Recording is no longer in the project"))?;
                let media = item.as_media().ok_or_else(|| bad(CMD, "Recording is no longer media"))?;
                let path = match &media.media {
                    MediaRef::File { path } => Some(path.as_str()),
                    _ => None,
                };
                recordings.push(json!({"item":c.item.0,"name":item.name,"path":path,
                    "originalFilename":path.and_then(|p|std::path::Path::new(p).file_name()).map(|n|n.to_string_lossy()),
                    "sourceDurationTicks":media.duration().0,"offsetTicks":c.start.0,"durationTicks":c.duration.0,
                    "timelineStartTicks":start.0,"sourceInTicks":source_in.0,"timelineDurationTicks":d.0}));
            }
            recorded_groups.push(json!({"id":format!("group-{index}"),"name":g.name,"nameOrigin":g.name_origin,
                "videoTrack":video_track.map(|id|id.0),"audioTrack":audio_track.map(|id|id.0),"recordings":recordings}));
            let q = project.sequence_mut(sequence).ok_or(EngineError::NoSequence)?;
            if let Some(t) = vt {
                q.video_tracks.push(t);
            }
            if let Some(t) = at {
                q.audio_tracks.push(t);
            }
        }
        if let Some(selected) = primary_video {
            let preferred = format!("camera-{selected}");
            // Existing single-camera workflow choices use the first feed.
            // Keep each feed's original track index while promoting its order.
            feeds.sort_by_key(|feed| feed["id"].as_str() != Some(preferred.as_str()));
        }
        let sheet =
            json!({"version":2,"episode":{"id":format!("native-{}",sequence.0),"title":title,"durationSeconds":duration.seconds()},"feeds":feeds,"edits":[]});
        let receipt = json!({"version":2,"clockItems":clock_items,"audioItems":audio_items,"durationTicks":duration.0,"groups":recorded_groups,"plan":p});
        let documents = BTreeMap::from([("edits.json".into(), sheet.to_string().into()), (RECEIPT.into(), receipt.to_string().into())]);
        project.podcast_episodes.insert(
            sequence,
            PodcastEpisode {
                package_path: String::new(),
                media_path,
                documents,
                warnings: vec![],
                cut_review: BTreeMap::new(),
                source_sequence: None,
                applied_cuts: vec![],
                sources,
                applied_decisions: vec![],
            },
        );
        project.sequence(sequence).ok_or(EngineError::NoSequence)?.check().map_err(EngineError::Other)?;
        state.active_sequence = Some(sequence);
        state.open_sequences.push(sequence);
        state.selection.clear();
        state.project_selection = vec![sequence];
        Ok(sequence)
    })?;
    s.set_playhead(Tick::ZERO);
    Ok(json!({"sequence":sequence.0,"duration":duration.seconds(),"recordings":seen.len()}))
}

pub fn commands() -> Vec<CommandSpec> {
    vec![CommandSpec {
        id: CMD,
        label: "Assemble Raw Podcast",
        menu: &[],
        shortcut: None,
        params: r#"{title,groups:[{name?,clips:[{item,start}]}],clockGroup,audioGroup?,audioGroups?}"#,
        enabled: always,
        run: create,
        journal: true,
    }]
}
