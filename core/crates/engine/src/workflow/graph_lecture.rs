//! Recorded-lecture source-clock scene proposals using authoritative native clocks.
//! These helpers run on captured workers; only the runtime may publish live edits.
use super::{graph_artifacts, graph_content};
use crate::Session;
use assembly_project::{ClipId, ItemId, MediaRef};
use assembly_time::Tick;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};
pub type Result<T> = std::result::Result<T, String>;
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Window {
    pub start: f64,
    pub end: f64,
    pub source_in: f64,
}
fn check(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Acquire) { Err("Lecture scene preparation cancelled".into()) } else { Ok(()) }
}
fn hash(value: &Value) -> Result<String> {
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(value).map_err(|e| e.to_string())?)))
}
fn seconds(value: &Value, key: &str) -> Result<f64> {
    value[key].as_f64().filter(|v| v.is_finite() && (0.0..=43200.0).contains(v)).ok_or_else(|| format!("Invalid source/timeline {key}"))
}
fn binding(s: &Session, target: &Value) -> Result<ItemId> {
    if s.path.as_deref().is_none_or(|p| !Path::new(p).is_absolute())
        || target["project_path"].as_str() != s.path.as_deref()
        || target["project_revision"].as_u64() != Some(s.revision)
        || target["sequence"].as_u64() != s.state.active_sequence.map(|id| id.0)
    {
        return Err("Use the exact bound lecture project, sequence and native revision".into());
    }
    target["sequence"].as_u64().map(ItemId).ok_or_else(|| "Open an explicitly selected native episode sequence".into())
}
/// Read-only capability context for the bounded supervised horizontal handoff.
pub fn handoff_context(s: &Session) -> Value {
    let Some(path) = s.path.as_deref().filter(|path| Path::new(path).is_absolute() && Path::new(path).is_file()) else { return Value::Null };
    let Some(sequence) = s.state.active_sequence else { return Value::Null };
    let Some(q) = s.project.sequence(sequence) else { return Value::Null };
    let rate = q.settings.frame_rate;
    if q.settings.width != 1920 || q.settings.height != 1080 || rate.den <= 0 || rate.num != 30 * rate.den {
        return Value::Null;
    }
    let Some(record) = s.project.podcast_episodes.get(&sequence) else { return Value::Null };
    let Some(track) = crate::podcast_intake::clock_track(&s.project, record, q) else { return Value::Null };
    if track.items.len() > 20000 {
        return Value::Null;
    }
    let mut count = 0;
    for clip in track.items.iter().filter(|clip| clip.enabled) {
        if crate::podcast_intake::clock_offset(&s.project, record, clip.item).is_none() {
            continue;
        }
        if clip.speed != 1.0
            || clip.reverse
            || clip.frame_hold.is_some()
            || clip.start < Tick::ZERO
            || clip.source_in < Tick::ZERO
            || clip.duration <= Tick::ZERO
        {
            return Value::Null;
        }
        count += 1;
    }
    if count == 0 {
        return Value::Null;
    }
    json!({"projectPath":path,"sessionId":s.assistant_session_id,"projectEpoch":s.assistant_project_epoch,"sequence":sequence.0,"revision":s.revision,"width":1920,"height":1080,"fps":30,"speed":1})
}
fn receipt_document(s: &Session, sequence: ItemId) -> Result<Value> {
    s.project
        .podcast_episodes
        .get(&sequence)
        .ok_or("Lecture placement requires an imported native episode")?
        .documents
        .get("native-panel-media.json")
        .map(|raw| serde_json::from_str(raw).map_err(|e| e.to_string()))
        .transpose()
        .map(|v| v.unwrap_or(json!({})))
}
fn mapped_windows(s: &Session, sequence: ItemId, spec: &Value) -> Result<Vec<Window>> {
    let q = s.project.sequence(sequence).ok_or("Native lecture sequence is missing")?;
    let record = s.project.podcast_episodes.get(&sequence).ok_or("Lecture placement requires an imported native episode")?;
    let track = crate::podcast_intake::clock_track(&s.project, record, q).ok_or("Native episode has no authoritative source clock track")?;
    if track.items.len() > 20000 {
        return Err("Lecture source clock exceeds clip bounds".into());
    }
    let scene = &spec["scene"];
    let fps = q.settings.frame_rate.as_f64();
    if !fps.is_finite() || !(1.0..=120.0).contains(&fps) {
        return Err("Native lecture frame rate is invalid".into());
    }
    if scene["width"].as_u64() != Some(u64::from(q.settings.width))
        || scene["height"].as_u64() != Some(u64::from(q.settings.height))
        || !scene["fps"].as_f64().is_some_and(|v| v.is_finite() && (v - fps).abs() < 1e-9)
    {
        return Err("Authored scene dimensions/frame rate must match the explicit native target".into());
    }
    let raw_start = seconds(spec, "start")?;
    let raw_end = seconds(spec, "end")?;
    if raw_end <= raw_start {
        return Err("Lecture source interval must have positive duration".into());
    }
    let start = q.settings.frame_rate.snap_nearest(Tick::from_seconds_f64(raw_start));
    let end = q.settings.frame_rate.snap_nearest(Tick::from_seconds_f64(raw_end));
    if end <= start {
        return Err("Lecture source interval is shorter than a native frame".into());
    }
    let duration = seconds(scene, "duration")?;
    if duration <= 0.0 || duration + 1.0 / fps < raw_end - raw_start {
        return Err("Authored composition is shorter than its source-clock interval".into());
    }
    let mut retained = vec![];
    for clip in &track.items {
        let Some(origin) = crate::podcast_intake::clock_offset(&s.project, record, clip.item) else { continue };
        if !clip.enabled {
            continue;
        }
        if !clip.speed.is_finite() || clip.speed != 1.0 || clip.reverse || clip.frame_hold.is_some() {
            return Err("Retimed source clocks require a separately reviewed mapping".into());
        }
        if clip.start < Tick::ZERO || clip.source_in < Tick::ZERO || clip.duration <= Tick::ZERO {
            return Err("Invalid native source clock interval".into());
        }
        let source_start = clip.source_in.0.checked_add(origin.0).ok_or("Source clock offset overflow")?;
        let source_end = source_start.checked_add(clip.duration.0).ok_or("Source clock duration overflow")?;
        let lo = start.0.max(source_start);
        let hi = end.0.min(source_end);
        if hi <= lo {
            continue;
        }
        let timeline_start = clip.start.0.checked_add(lo.checked_sub(source_start).ok_or("Source clock underflow")?).ok_or("Timeline clock overflow")?;
        let timeline_end = timeline_start.checked_add(hi.checked_sub(lo).ok_or("Source clock underflow")?).ok_or("Timeline clock overflow")?;
        let source_in = lo.checked_sub(start.0).ok_or("Scene source offset underflow")?;
        retained.push((lo, hi, Window { start: Tick(timeline_start).seconds(), end: Tick(timeline_end).seconds(), source_in: Tick(source_in).seconds() }));
    }
    if retained.is_empty() {
        return Err("Source scene has no retained coverage on this native edit".into());
    }
    retained.sort_by_key(|(lo, _, _)| *lo);
    for pair in retained.windows(2) {
        if let [left, right] = pair
            && right.0 < left.1
        {
            return Err("Repeated source coverage is ambiguous; review a separate source mapping".into());
        }
    }
    let mut windows: Vec<_> = retained.into_iter().map(|(_, _, w)| w).collect();
    windows.sort_by(|a, b| a.start.total_cmp(&b.start));
    for pair in windows.windows(2) {
        if let [a, b] = pair
            && b.start < a.end
        {
            return Err("Mapped lecture windows overlap on the native timeline".into());
        }
    }
    if windows.len() > 256 {
        return Err("Too many retained windows for one scene".into());
    }
    Ok(windows)
}
fn clock_evidence(s: &Session, sequence: ItemId, files: &mut BTreeMap<String, String>, cancel: &AtomicBool) -> Result<Value> {
    let record = s.project.podcast_episodes.get(&sequence).ok_or("Missing native episode")?;
    let q = s.project.sequence(sequence).ok_or("Missing sequence")?;
    let track = crate::podcast_intake::clock_track(&s.project, record, q).ok_or("Missing native source clock")?;
    if track.items.len() > 20000 {
        return Err("Lecture source clock exceeds clip bounds".into());
    }
    let mut clips = vec![];
    let mut media = BTreeSet::new();
    for clip in &track.items {
        if let Some(origin) = crate::podcast_intake::clock_offset(&s.project, record, clip.item) {
            media.insert(clip.item);
            clips.push(json!({"id":clip.id.0,"item":clip.item.0,"origin":origin.0,"start":clip.start.0,"duration":clip.duration.0,"source_in":clip.source_in.0,"speed":clip.speed,"reverse":clip.reverse,"frame_hold":clip.frame_hold,"enabled":clip.enabled}));
        }
    }
    if media.len() > 64 {
        return Err("Lecture clock references too many recordings".into());
    }
    for item in media {
        check(cancel)?;
        let media = s.project.item(item).and_then(|item| item.as_media()).ok_or("Native clock media is missing")?;
        let MediaRef::File { path } = &media.media else { return Err("Lecture clock needs explicitly bound local recording files".into()) };
        let path = std::fs::canonicalize(path).map_err(|e| e.to_string())?;
        files.insert(path.to_string_lossy().into_owned(), graph_content::hash_file(&path, cancel)?);
    }
    Ok(
        json!({"sequence":sequence.0,"settings":q.settings,"track":track.id.0,"clips":clips,"sources":record.sources,"source_sequence":record.source_sequence,"applied_cuts":record.applied_cuts,"media_path":record.media_path}),
    )
}
fn live_window(s: &Session, receipt: &Value, item: ItemId) -> Result<()> {
    let q = s.active_sequence().ok_or("Missing native target")?;
    let start = Tick::from_seconds_f64(seconds(receipt, "start")?);
    let end = Tick::from_seconds_f64(seconds(receipt, "end")?);
    let source = Tick::from_seconds_f64(receipt.get("sourceIn").map(|_| seconds(receipt, "sourceIn")).transpose()?.unwrap_or(0.0));
    let ids: BTreeSet<_> = crate::podcast_panel_media::clip_ids(receipt).map(ClipId).collect();
    let mut clips: Vec<_> =
        q.video_tracks.iter().filter(|t| t.enabled).flat_map(|t| &t.items).filter(|c| c.enabled && c.item == item && ids.contains(&c.id)).collect();
    clips.sort_by_key(|c| c.start);
    let mut cursor = start;
    for clip in clips {
        if clip.start != cursor || clip.duration <= Tick::ZERO || clip.speed != 1.0 || clip.reverse || clip.frame_hold.is_some() {
            return Err("Owned graphic fragments changed timing or playback; preserve manual work".into());
        }
        let offset = clip.start.0.checked_sub(start.0).and_then(|n| source.0.checked_add(n)).ok_or("Graphic clock overflow")?;
        if clip.source_in.0 != offset {
            return Err("Owned graphic source offset changed".into());
        }
        cursor = Tick(clip.start.0.checked_add(clip.duration.0).ok_or("Graphic interval overflow")?);
    }
    if cursor != end {
        return Err("Owned graphic fragments were deleted, disabled or moved".into());
    }
    Ok(())
}
pub(super) fn execute_fixed(s: &mut Session, commands: &[Value], sequence: ItemId, cancel: &AtomicBool) -> Result<Vec<Value>> {
    let mut results = vec![];
    for command in commands {
        check(cancel)?;
        let id = command["id"].as_str().ok_or("Missing fixed lecture command")?;
        if !matches!(id, "podcast.episode.placePanelMedia" | "podcast.graphic.importScene") {
            return Err("Unsupported lecture command".into());
        }
        let mut params = command["params"].clone();
        if id == "podcast.episode.placePanelMedia" {
            params["expectedSequence"] = json!(sequence.0);
            params["expectedRevision"] = json!(s.revision);
        }
        results.push(s.execute(id, params).map_err(|e| e.to_string())?);
    }
    Ok(results)
}
/// Prepare from an already reviewed source-clock scene bundle. This never chooses
/// an implicit project, spawns a CLI, or changes the caller's native project.
pub fn plan(session: &mut Session, target: &Value, reviewed: &Value, cancel: &AtomicBool) -> Result<Value> {
    plan_with_settings(session, target, reviewed, &json!({}), cancel)
}
pub fn plan_with_settings(session: &mut Session, target: &Value, reviewed: &Value, settings: &Value, cancel: &AtomicBool) -> Result<Value> {
    plan_scenes(session, target, reviewed, None, settings, None, cancel)
}
/// Capture the actual native source clock and media identities before an experiment.
pub fn experiment_inputs(session: &Session, target: &Value, cancel: &AtomicBool) -> Result<Value> {
    let sequence = binding(session, target)?;
    let mut files = BTreeMap::new();
    let clock = clock_evidence(session, sequence, &mut files, cancel)?;
    Ok(json!({"clock":clock,"file_bindings":files}))
}
/// Navigation stages use the same reviewed source clock and candidate boundary,
/// with explicit roles and their own native lanes. No titles or cues are invented.
pub fn plan_navigation(session: &mut Session, target: &Value, reviewed: &Value, role: &str, cancel: &AtomicBool) -> Result<Value> {
    if !matches!(role, "lecture-band" | "chapter-card") {
        return Err("Unsupported lecture navigation role".into());
    }
    plan_scenes(session, target, reviewed, Some(role), &json!({}), None, cancel)
}
fn construction_settings(settings: &Value) -> Result<(Value, f64)> {
    let object = settings.as_object().ok_or("Construction settings must be an object")?;
    if object.keys().any(|key| key != "text_size_scale") {
        return Err("Unsupported lecture construction setting".into());
    }
    let scale = match object.get("text_size_scale") {
        Some(value) => value.as_f64().filter(|n| n.is_finite() && (0.5..=2.0).contains(n)).ok_or("text_size_scale must be finite and between 0.5 and 2")?,
        None => 1.0,
    };
    Ok((json!({"text_size_scale":scale}), scale))
}
fn transformed_spec(source: &Value, scale: f64) -> Result<Value> {
    if scale == 1.0 {
        return Ok(source.clone());
    }
    let mut spec = source.clone();
    let layers = spec["scene"]["layers"].as_array_mut().ok_or("Scene layers missing")?;
    for layer in layers {
        if layer["kind"] != "text" {
            continue;
        }
        let original = layer["size"].as_f64().filter(|n| n.is_finite() && (1.0..=2000.0).contains(n)).ok_or("Text layer size must be between 1 and 2000")?;
        let scaled = original * scale;
        if !(1.0..=2000.0).contains(&scaled) {
            return Err("Scaled text layer size exceeds native bounds".into());
        }
        layer["size"] = json!(scaled);
    }
    Ok(spec)
}
/// Attempt selection happens only after the complete original artifact is reviewed.
pub(super) fn plan_experiment(
    session: &mut Session,
    target: &Value,
    reviewed: &Value,
    settings: &Value,
    scene_id: &str,
    role: Option<&str>,
    cancel: &AtomicBool,
) -> Result<Value> {
    plan_scenes(session, target, reviewed, role, settings, Some(scene_id), cancel)
}
fn plan_scenes(
    session: &mut Session,
    target: &Value,
    reviewed: &Value,
    role: Option<&str>,
    settings: &Value,
    selected_scene: Option<&str>,
    cancel: &AtomicBool,
) -> Result<Value> {
    check(cancel)?;
    let (settings, scale) = construction_settings(settings)?;
    if selected_scene.is_some_and(|id| id.is_empty() || id.len() > 128 || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))) {
        return Err("Invalid requested scene ID".into());
    }
    let sequence = binding(session, target)?;
    if reviewed["approved"] != true || reviewed["contract"] != "scene-bundle" || reviewed["artifact_sha256"] != reviewed["sha256"] {
        return Err("Connect an explicitly reviewed scene bundle".into());
    }
    let artifact = graph_artifacts::review(reviewed, &json!({"approved":true,"artifact_sha256":reviewed["sha256"]}), cancel)?;
    let artifact_path = artifact["path"].as_str().ok_or("Reviewed scene bundle path missing")?;
    let mut raw = Vec::new();
    std::fs::File::open(artifact_path).map_err(|e| e.to_string())?.take(4 * 1024 * 1024 + 1).read_to_end(&mut raw).map_err(|e| e.to_string())?;
    if raw.len() > 4 * 1024 * 1024 || format!("{:x}", Sha256::digest(&raw)) != artifact["sha256"].as_str().ok_or("Reviewed scene bundle digest missing")? {
        return Err("Reviewed scene bundle bytes changed".into());
    }
    let actual_payload: Value = serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
    if actual_payload != artifact["payload"] {
        return Err("Reviewed scene bundle payload differs from its bound file".into());
    }
    let payload = &artifact["payload"];
    if payload["clock"] != "source" {
        return Err("Lecture adapter requires a source-clock scene bundle".into());
    }
    let scenes = payload["scenes"].as_array().filter(|v| !v.is_empty() && v.len() <= 64).ok_or("Provide 1–64 source-clock scenes")?;
    let group = match role {
        Some("lecture-band") => "frame",
        Some("chapter-card") => "chapter",
        _ => "gfx",
    };
    let receipt = receipt_document(session, sequence)?;
    let prior = receipt[group].as_array().cloned().unwrap_or_default();
    let mut files: BTreeMap<String, String> = serde_json::from_value(artifact["file_bindings"].clone()).map_err(|e| e.to_string())?;
    let clock = clock_evidence(session, sequence, &mut files, cancel)?;
    let mut mappings = BTreeMap::new();
    let mut commands = vec![];
    let mut overlays = vec![];
    let mut byte_budget = 0_usize;
    let mut source_ids = BTreeSet::new();
    let mut additions = 0_usize;
    let mut updates = 0_usize;
    let mut unchanged = 0_usize;
    let mut attempt_source = Value::Null;
    let mut attempt_transformed = Value::Null;
    for source_spec in scenes {
        if selected_scene.is_some_and(|id| source_spec["id"] != id) {
            continue;
        }
        let spec = transformed_spec(source_spec, scale)?;
        if selected_scene.is_some() {
            attempt_source = source_spec.clone();
            attempt_transformed = spec.clone();
        }
        check(cancel)?;
        if let Some(role) = role
            && spec["role"].as_str() != Some(role)
        {
            return Err(format!("Every scene in this stage must declare role {role}"));
        }
        let id = spec["id"].as_str().ok_or("Scene ID missing")?;
        let source = spec["source_id"].as_str().ok_or("Stable scene source_id missing")?;
        if !source_ids.insert(source.to_owned()) {
            return Err("Each authored scene needs its own stable source_id".into());
        }
        let windows = mapped_windows(session, sequence, &spec)?;
        mappings.insert(id.to_owned(), windows.clone());
        let scene_bytes = serde_json::to_vec(&spec["scene"]).map_err(|e| e.to_string())?.len();
        let copies = if spec["item"].is_u64() { 1 } else { windows.len() };
        byte_budget = scene_bytes
            .checked_add(1024)
            .and_then(|size| size.checked_mul(copies))
            .and_then(|cost| byte_budget.checked_add(cost))
            .ok_or("Lecture proposal size overflow")?;
        if byte_budget > 3 * 1024 * 1024 {
            return Err("Lecture proposal exceeds its bounded scene budget; split this batch".into());
        }

        if let Some(item) = spec["item"].as_u64().map(ItemId) {
            let receipts: Vec<_> = prior.iter().filter(|r| r["item"].as_u64() == Some(item.0)).collect();
            if receipts.len() != windows.len() || receipts.iter().any(|r| r["sourceId"] != source) {
                return Err("Refinement target is not owned by these exact source windows".into());
            }
            let mut existing: Vec<_> = receipts
                .iter()
                .map(|r| {
                    Ok(Window {
                        start: seconds(r, "start")?,
                        end: seconds(r, "end")?,
                        source_in: r.get("sourceIn").map(|_| seconds(r, "sourceIn")).transpose()?.unwrap_or(0.0),
                    })
                })
                .collect::<Result<_>>()?;
            existing.sort_by(|a, b| a.start.total_cmp(&b.start));
            if existing != windows {
                return Err("Source mapping changed; keep the existing object and review a new placement".into());
            }
            for receipt in receipts {
                live_window(session, receipt, item)?;
            }
            let inspected = session.execute("podcast.graphic.inspect", json!({"item":item.0})).map_err(|e| e.to_string())?;
            if inspected["generation"]["revision"] != spec["expected_revision"]
                || hash(&inspected["generation"]["recipe"])? != spec["expected_scene_sha256"].as_str().ok_or("Expected recipe digest missing")?
            {
                return Err("Native target revision or recipe changed".into());
            }
            if role.is_some() && inspected["generation"]["recipe"] == spec["scene"] {
                unchanged += 1;
                continue;
            }
            updates += 1;
            commands
                .push(json!({"id":"podcast.graphic.importScene","params":{"item":item.0,"expectedRevision":spec["expected_revision"],"scene":spec["scene"]}}));
        } else {
            let owned: Vec<_> = prior.iter().filter(|r| r["sourceId"] == source).collect();
            if !owned.is_empty() {
                // A repeat of our exact generation may reuse its owned native object.
                // Adopting an older/manual placement or changing a recipe requires
                // the existing explicit item/revision/digest refinement contract.
                if role.is_none() || owned.len() != windows.len() {
                    return Err("Scene source already owns a native object; use guarded same-object refinement".into());
                }
                for (index, window) in windows.iter().enumerate() {
                    let overlay_id = format!("lecture/{}/{id}/{index}", role.unwrap_or_default());
                    let receipt = owned.iter().find(|r| r["id"] == overlay_id).ok_or("Existing scene requires guarded same-object refinement")?;
                    if seconds(receipt, "start")? != window.start
                        || seconds(receipt, "end")? != window.end
                        || receipt.get("sourceIn").map(|_| seconds(receipt, "sourceIn")).transpose()?.unwrap_or(0.0) != window.source_in
                    {
                        return Err("Source mapping changed; keep the existing object and review a new placement".into());
                    }
                    let item = receipt["item"].as_u64().map(ItemId).ok_or("Owned navigation item missing")?;
                    live_window(session, receipt, item)?;
                    let graphic = session.project.podcast_graphics.get(&item).ok_or("Owned navigation graphic missing")?;
                    if crate::podcast_scene::metadata(graphic)["recipe"] != spec["scene"] {
                        return Err("Navigation recipe changed; use guarded same-object refinement".into());
                    }
                }
                unchanged += 1;
            } else {
                additions += 1;
            }
            for (index, window) in windows.iter().enumerate() {
                let overlay_id = match role {
                    Some(role) => format!("lecture/{role}/{id}/{index}"),
                    None => format!("lecture/{id}/{index}"),
                };
                if prior.iter().any(|r| r["id"] == overlay_id && (role.is_none() || r["sourceId"] != source)) {
                    return Err("Lecture placement ID already exists".into());
                }
                if overlays.len() >= 2048 {
                    return Err("Lecture scenes exceed retained window bounds".into());
                }
                overlays.push(json!({"id":overlay_id,"sourceId":source,"label":spec.get("title").unwrap_or(&spec["id"]),"element":"editable_visual","start":window.start,"end":window.end,"sourceIn":window.source_in,"scene":spec["scene"]}));
            }
        }
    }
    if selected_scene.is_some() && attempt_source.is_null() {
        return Err("Requested scene is absent from the reviewed bundle".into());
    }
    if overlays.len() > 2048 {
        return Err("Lecture scenes exceed retained window bounds".into());
    }
    if !overlays.is_empty() {
        commands.push(json!({"id":"podcast.episode.placePanelMedia","params":{"group":group,"mode":"upsert","overlays":overlays}}));
    }
    let mapping_sha256 = hash(&json!({"clock":clock,"windows":mappings,"source_files":files}))?;
    let mut preview = crate::podcast_assistant::snapshot(session);
    execute_fixed(&mut preview, &commands, sequence, cancel)?;
    check(cancel)?;
    let mut proposal = json!({"kind":"lecture-scenes","binding":target,"artifact_path":artifact["path"],"artifact_sha256":artifact["sha256"],"file_bindings":files,"mapping_sha256":mapping_sha256,"windows":mappings,"commands":commands,"construction_settings":settings,"review_required":true,"summary":"Place or refine editable scenes only in retained native lecture source windows","preview":{"validated":true,"applied":false,"sequence":sequence.0,"scene_count":if selected_scene.is_some() { 1 } else { scenes.len() },"retained_windows":mappings.values().map(Vec::len).sum::<usize>()}});
    if selected_scene.is_some() {
        proposal["attempt_source_scene"] = attempt_source;
        proposal["attempt_transformed_scene"] = attempt_transformed;
    }
    if let Some(role) = role {
        proposal["scene_role"] = json!(role);
        proposal["placement_group"] = json!(group);
        proposal["operation_counts"] = json!({"add":additions,"update":updates,"unchanged":unchanged});
        proposal["summary"] = json!(if role == "lecture-band" {
            "Place or refine the chapter-aware lecture band in retained source windows"
        } else {
            "Place or refine full-screen chapter cards in retained source windows"
        });
    }
    Ok(proposal)
}
/// Revalidate current bytes, clock windows and target revisions before applying
/// fixed commands to an isolated candidate. The host owns live authorization/Undo.
pub fn apply_candidate(candidate: &mut Session, proposal: &Value, cancel: &AtomicBool) -> Result<Value> {
    check(cancel)?;
    if proposal["kind"] != "lecture-scenes" {
        return Err("Expected a fixed lecture-scenes proposal".into());
    }
    let mut target = proposal["binding"].clone();
    if target["project_path"].as_str() != candidate.path.as_deref() || target["sequence"].as_u64() != candidate.state.active_sequence.map(|id| id.0) {
        return Err("Lecture proposal belongs to another project or source sequence".into());
    }
    target["project_revision"] = json!(candidate.revision);
    let artifact = graph_artifacts::load(
        candidate,
        Path::new(proposal["artifact_path"].as_str().ok_or("Scene bundle path missing")?),
        "scene-bundle",
        &BTreeMap::new(),
        cancel,
    )?;
    if artifact["sha256"] != proposal["artifact_sha256"] {
        return Err("Reviewed lecture bundle changed".into());
    }
    let reviewed = graph_artifacts::review(&artifact, &json!({"approved":true,"artifact_sha256":artifact["sha256"]}), cancel)?;
    let settings = proposal.get("construction_settings").cloned().unwrap_or_else(|| json!({}));
    let fresh = match proposal.get("scene_role") {
        Some(role) => plan_scenes(candidate, &target, &reviewed, Some(role.as_str().ok_or("Invalid lecture navigation role")?), &settings, None, cancel)?,
        None => plan_scenes(candidate, &target, &reviewed, None, &settings, None, cancel)?,
    };
    if fresh["construction_settings"] != proposal["construction_settings"] && proposal.get("construction_settings").is_some() {
        return Err("Lecture construction settings changed".into());
    }
    if fresh.get("placement_group") != proposal.get("placement_group") {
        return Err("Lecture navigation placement group changed".into());
    }
    if fresh["mapping_sha256"] != proposal["mapping_sha256"] || fresh["commands"] != proposal["commands"] || fresh["file_bindings"] != proposal["file_bindings"]
    {
        return Err("Lecture source mapping, files or guarded targets changed".into());
    }
    let commands: Vec<Value> = serde_json::from_value(fresh["commands"].clone()).map_err(|e| e.to_string())?;
    let sequence = binding(candidate, &target)?;
    if proposal.get("scene_role").is_some() && commands.is_empty() {
        return Ok(json!({"sequence":sequence.0,"operation":"lecture-scenes","results":[]}));
    }
    let mut work = crate::podcast_assistant::snapshot(candidate);
    let results = execute_fixed(&mut work, &commands, sequence, cancel)?;
    check(cancel)?;
    candidate
        .edit("Apply reviewed lecture scenes", |project, state| {
            *project = (*work.project).clone();
            *state = work.state.clone();
            Ok(())
        })
        .map_err(|e| e.to_string())?;
    Ok(json!({"sequence":sequence.0,"operation":"lecture-scenes","results":results}))
}
