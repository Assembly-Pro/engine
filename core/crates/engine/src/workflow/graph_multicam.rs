//! Interview camera steps. `multicam.build`: the footage log's sync map becomes a synced
//! multi-camera source sequence plus an edit sequence holding it. `multicam.switch`: per-person
//! mic levels pick the shot (two-up by default, a single camera on sustained talk) and Apply cuts
//! the multi-camera clip to those cameras. Deterministic, no AI; both publish through
//! `review.native` -> `native.apply` as one undo. The switching rules port the legacy plan
//! (episode-steps spec S2: floor-holder runs, backchannel absorption, anti-flicker).
use crate::Session;
use assembly_project::{ItemId, MediaRef, Sequence};
use assembly_time::Tick;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

type Result<T> = std::result::Result<T, String>;

/// Level analysis: one dBFS value per hop, decoded at a speech-band rate.
const HOP_S: f64 = 0.1;
const LEVEL_RATE: u32 = 16_000;
/// Same-speaker speech separated by less than this is one turn (legacy speakerTurns).
const MERGE_GAP_S: f64 = 2.5;
/// A mic stays "talking" until it drops this far below the threshold (on/off hysteresis).
const RELEASE_DB: f32 = 6.0;

/// A stretch held by one speaker (`None` = two or more talking at once).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Turn {
    pub speaker: Option<usize>,
    pub start: f64,
    pub end: f64,
}
/// Switching pace: seconds of one person talking before a single shot, interjections shorter than
/// this are ignored, and the shortest shot.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pace {
    pub solo_after_s: f64,
    pub backchannel_max_s: f64,
    pub min_shot_s: f64,
}
/// Legacy presets (calm 45/3/1.0, conversational 10/3/1.0, dynamic 4/2/0.6); `locked` never switches.
pub fn preset(style: &str) -> Option<Pace> {
    match style {
        "calm" => Some(Pace { solo_after_s: 45.0, backchannel_max_s: 3.0, min_shot_s: 1.0 }),
        "conversational" => Some(Pace { solo_after_s: 10.0, backchannel_max_s: 3.0, min_shot_s: 1.0 }),
        "dynamic" => Some(Pace { solo_after_s: 4.0, backchannel_max_s: 2.0, min_shot_s: 0.6 }),
        _ => None,
    }
}

/// Speaker turns from per-mic level envelopes (dBFS per `hop` seconds). A mic talks from
/// `gate_db` and keeps talking down to `gate_db - RELEASE_DB`. A hop where another talking mic is
/// within `crosstalk_db` of the loudest is crosstalk; otherwise the loudest mic holds it.
pub fn turns(levels: &[Vec<f32>], hop: f64, gate_db: f32, crosstalk_db: f32) -> Vec<Turn> {
    let hops = levels.iter().map(Vec::len).max().unwrap_or(0);
    let mut on = vec![false; levels.len()];
    let mut out: Vec<Turn> = Vec::new();
    for i in 0..hops {
        let at = |k: usize| levels.get(k).and_then(|l| l.get(i)).copied().unwrap_or(f32::NEG_INFINITY);
        for (k, talking) in on.iter_mut().enumerate() {
            *talking = at(k) >= if *talking { gate_db - RELEASE_DB } else { gate_db };
        }
        let mut talking: Vec<usize> = (0..levels.len()).filter(|k| on[*k]).collect();
        talking.sort_by(|a, b| at(*b).total_cmp(&at(*a)));
        let Some(&loudest) = talking.first() else { continue };
        let speaker = if talking.get(1).is_some_and(|k| at(*k) >= at(loudest) - crosstalk_db) { None } else { Some(loudest) };
        let (start, end) = (i as f64 * hop, (i + 1) as f64 * hop);
        match out.last_mut() {
            Some(last) if last.speaker == speaker && start - last.end < MERGE_GAP_S => last.end = end,
            _ => out.push(Turn { speaker, start, end }),
        }
    }
    out
}

/// The legacy switch plan over `[0, duration)`: floor-holder runs absorb short interjections, runs
/// of one person of at least `solo_after_s` become single shots, everything else lumps into
/// two-up (`None`); then contiguous, same-shot neighbours merged, slivers absorbed.
pub fn shots(turns: &[Turn], pace: Pace, duration: f64) -> Vec<Turn> {
    let mut runs = Vec::new();
    let mut i = 0;
    while i < turns.len() {
        let mut run = turns[i];
        let mut j = i + 1;
        while j < turns.len() {
            if turns[j].speaker == run.speaker {
                run.end = turns[j].end;
                j += 1;
            } else if let Some(back) = turns.get(j + 1).filter(|t| t.speaker == run.speaker && turns[j].end - turns[j].start < pace.backchannel_max_s) {
                run.end = back.end;
                j += 2;
            } else {
                break;
            }
        }
        runs.push(run);
        i = j;
    }
    let mut segs: Vec<Turn> = Vec::new();
    for r in runs {
        if r.speaker.is_some() && r.end - r.start >= pace.solo_after_s {
            segs.push(r);
        } else if let Some(last) = segs.last_mut().filter(|l| l.speaker.is_none()) {
            last.end = r.end;
        } else {
            segs.push(Turn { speaker: None, ..r });
        }
    }
    if segs.is_empty() {
        return vec![Turn { speaker: None, start: 0.0, end: duration }];
    }
    for k in 1..segs.len() {
        segs[k - 1].end = segs[k].start;
    }
    segs[0].start = 0.0;
    if let Some(last) = segs.last_mut() {
        last.end = last.end.max(duration);
    }
    let mut merged: Vec<Turn> = Vec::new();
    for s in segs {
        match merged.last_mut() {
            Some(last) if last.speaker == s.speaker => last.end = s.end,
            _ => merged.push(s),
        }
    }
    let mut out: Vec<Turn> = Vec::new();
    for s in merged {
        match out.last_mut() {
            Some(last) if s.end - s.start < pace.min_shot_s => last.end = s.end,
            _ => out.push(s),
        }
    }
    out
}

/// The opening shot when the plan opens on the two-up: up to the end of the first person's first turn (so the show
/// starts on whoever speaks first, not on the side-by-side), as (end, speaker index). None when the plan already opens
/// on a single camera, nobody talks, or two people talk over each other first.
pub fn opening_shot(turns: &[Turn], plan: &[Shot]) -> Option<(f64, usize)> {
    let first = plan.first().filter(|s| s.reason == "two-up")?;
    let turn = turns.iter().find(|t| t.end > first.start)?;
    Some((turn.end.min(first.end), turn.speaker?))
}
/// One camera range of the plan: `angle` is the multi-camera angle index.
#[derive(Clone, Debug, PartialEq)]
pub struct Shot {
    pub start: f64,
    pub end: f64,
    pub angle: usize,
    pub reason: &'static str,
}
/// Lay forced ranges over the plan, then merge neighbours on the same camera.
pub fn overlay(mut plan: Vec<Shot>, forced: &[Shot]) -> Vec<Shot> {
    for f in forced {
        let mut next = Vec::new();
        for s in plan {
            if s.start < f.start {
                next.push(Shot { end: s.end.min(f.start), ..s.clone() });
            }
            if s.end > f.end {
                next.push(Shot { start: s.start.max(f.end), ..s });
            }
        }
        next.push(f.clone());
        next.sort_by(|a, b| a.start.total_cmp(&b.start));
        plan = next;
    }
    let mut out: Vec<Shot> = Vec::new();
    for s in plan.into_iter().filter(|s| s.end > s.start) {
        match out.last_mut() {
            Some(last) if last.angle == s.angle => last.end = s.end,
            _ => out.push(s),
        }
    }
    out
}

fn list(text: &str) -> Vec<String> {
    text.split([',', '\n', ';']).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect()
}
fn cancelled(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Acquire) { Err("Preparation cancelled".into()) } else { Ok(()) }
}
fn check_project(s: &Session, binding: &Value) -> Result<()> {
    if binding["project_path"].as_str().is_none() || binding["project_path"].as_str() != s.path.as_deref() {
        return Err("This camera plan was made for another project".into());
    }
    Ok(())
}

// ---------------------------------------------------------------- multicam.build

/// Plan from the sync map (synchronous: a small CSV and a folder listing). Every source's start on
/// the first camera's clock comes from the sync rows (mic time = camera time - mic_starts_at_cam_s),
/// walked across shared mics so cameras sync to each other through the lavs they share.
pub fn plan_build(binding: &Value, sync_map: &Value, settings: &Value) -> Result<Value> {
    let folder = Path::new(sync_map["folder"].as_str().unwrap_or(""));
    if !folder.is_absolute() {
        return Err("The sync map has no footage folder".into());
    }
    let map = Path::new(sync_map["file"]["path"].as_str().unwrap_or(""));
    if super::graph_content::hash_file(map, &AtomicBool::new(false))? != sync_map["file"]["sha256"].as_str().unwrap_or("") {
        return Err("The sync map changed after the footage log step; rerun Footage log".into());
    }
    let text = std::fs::read_to_string(map).map_err(|e| format!("{}: {e}", map.display()))?;
    // ponytail: comma split; the analysis writes camera and mic file stems, which never hold commas.
    let mut lines = text.lines();
    let header: Vec<&str> = lines.next().unwrap_or("").split(',').map(str::trim).collect();
    let col = |name: &str| header.iter().position(|h| *h == name).ok_or_else(|| format!("The sync map has no {name} column"));
    let (cam_c, mic_c, off_c) = (col("cam")?, col("mic")?, col("mic_starts_at_cam_s")?);
    let mut rows = Vec::new();
    for line in lines.filter(|l| !l.trim().is_empty()) {
        let f: Vec<&str> = line.split(',').map(str::trim).collect();
        let offset: f64 = f.get(off_c).and_then(|v| v.parse().ok()).filter(|v: &f64| v.is_finite()).ok_or_else(|| format!("Bad sync map row: {line}"))?;
        rows.push((f.get(cam_c).copied().unwrap_or("").to_owned(), f.get(mic_c).copied().unwrap_or("").to_owned(), offset));
    }
    let cameras = list(settings["cameras"].as_str().unwrap_or(""));
    if cameras.is_empty() {
        return Err("Choose at least one camera".into());
    }
    let mut mics = list(settings["mics"].as_str().unwrap_or(""));
    if mics.is_empty() {
        for (cam, mic, _) in &rows {
            if cameras.contains(cam) && !mics.contains(mic) {
                mics.push(mic.clone());
            }
        }
    }
    // Breadth-first over the sync rows from the first camera (position = its start on that clock).
    let mut at: BTreeMap<String, f64> = BTreeMap::from([(format!("cam:{}", cameras[0]), 0.0)]);
    let mut queue = VecDeque::from([format!("cam:{}", cameras[0])]);
    while let Some(node) = queue.pop_front() {
        let Some(&here) = at.get(&node) else { continue };
        for (cam, mic, offset) in &rows {
            let (c, m) = (format!("cam:{cam}"), format!("mic:{mic}"));
            let next = if node == c {
                (m, here + offset)
            } else if node == m {
                (c, here - offset)
            } else {
                continue;
            };
            if !at.contains_key(&next.0) {
                at.insert(next.0.clone(), next.1);
                queue.push_back(next.0);
            }
        }
    }
    let names = list(settings["angle_names"].as_str().unwrap_or(""));
    let mut entries: Vec<_> = std::fs::read_dir(folder).map_err(|e| format!("{}: {e}", folder.display()))?.filter_map(|e| e.ok().map(|e| e.path())).collect();
    entries.sort();
    let mut sources = Vec::new();
    for (k, (stem, role)) in cameras.iter().map(|c| (c, "camera")).chain(mics.iter().map(|m| (m, "mic"))).enumerate() {
        let start = *at
            .get(&format!("{}:{stem}", if role == "camera" { "cam" } else { "mic" }))
            .ok_or_else(|| format!("{stem} is not synced to {} in the sync map", cameras[0]))?;
        let path = if role == "camera" {
            entries
                .iter()
                .find(|p| p.file_stem().is_some_and(|s| s == stem.as_str()) && p.extension().is_some_and(|e| !e.eq_ignore_ascii_case("wav")))
                .cloned()
                .ok_or_else(|| format!("Camera {stem} is not in the footage folder"))?
        } else {
            Some(folder.join(format!("{stem}.wav"))).filter(|p| p.is_file()).ok_or_else(|| format!("Mic {stem}.wav is not in the footage folder"))?
        };
        let mut src = json!({"name":names.get(k).cloned().unwrap_or_else(|| stem.clone()),"path":path,"role":role,"start_s":start});
        // The footage log transcribes each mic on its own (`transcripts/<mic>.json`, mic time).
        if let Some(t) =
            sync_map["analysis_dir"].as_str().map(|d| Path::new(d).join("transcripts").join(format!("{stem}.json"))).filter(|t| role == "mic" && t.is_file())
        {
            src["transcript"] = json!(t);
        }
        sources.push(src);
    }
    let name = settings["name"].as_str().map(str::trim).filter(|n| !n.is_empty()).unwrap_or("Interview cameras");
    let audio = settings["audio"].as_str().unwrap_or("camera1");
    let (nc, nm) = (cameras.len(), mics.len());
    Ok(json!({
        "kind":"multicam_build","binding":binding,"folder":folder,"name":name,"audio":audio,"sources":sources,
        "sync_map":{"path":map,"sha256":sync_map["file"]["sha256"]},
        "summary":format!("Build \"{name}\" from {nc} camera(s) and {nm} mic(s), synced by the footage log, and a sequence to cut it in"),
        "before":"No multi-camera clip","after":format!("{} angles: {}", nc + nm, sources.iter().filter_map(|s| s["name"].as_str()).collect::<Vec<_>>().join(", ")),
    }))
}

/// Apply in the candidate session: import what is not in the project yet (the safe import, scoped to
/// the footage folder the footage log analyzed: single media files only, no ingest or transcription), sync by In points set
/// from the plan (restored afterwards), create the multi-camera source, name its angles, and open
/// a new sequence holding it.
pub fn apply_build(c: &mut Session, proposal: &Value) -> Result<Value> {
    check_project(c, &proposal["binding"])?;
    let sources = proposal["sources"].as_array().filter(|s| !s.is_empty() && s.len() <= 64).ok_or("The camera plan has no sources")?;
    // ponytail: the analyzed footage folder counts as approved for this step; it is a visible footage.log setting.
    let roots: Vec<_> = proposal["folder"].as_str().and_then(|f| std::fs::canonicalize(f).ok()).into_iter().collect();
    let mut items = Vec::new();
    for src in sources {
        let path = src["path"].as_str().ok_or("Source path missing")?;
        let existing =
            c.project.items.values().find(|i| i.as_media().is_some_and(|m| matches!(&m.media, MediaRef::File { path: p } if p == path))).map(|i| i.id);
        let id = match existing {
            Some(id) => id,
            None => crate::media_import::import(c, &[path.to_owned()], None, &roots)
                .map_err(|e| e.to_string())?
                .first()
                .map(|i| i.item)
                .ok_or_else(|| format!("{path}: not imported"))?,
        };
        items.push((id, src["start_s"].as_f64().filter(|v| v.is_finite()).ok_or("Source start missing")?));
    }
    // ponytail: In-point sync is the engine's own "in" method; a direct offsets parameter on
    // clip.createMulticam would avoid touching the marks if this ever matters.
    // "mics": the clip itself plays camera 1; the edit's sound becomes one track per mic (lay_mics).
    let mics = proposal["audio"] == "mics";
    let latest = items.iter().map(|i| i.1).fold(f64::MIN, f64::max);
    let marks: Vec<_> = items.iter().map(|(id, _)| (*id, c.project.item(*id).and_then(|i| i.as_media()).and_then(|m| m.mark_in))).collect();
    let set = |c: &mut Session, values: Vec<(ItemId, Option<Tick>)>| {
        c.edit("Sync by footage log", |p, _| {
            for (id, mark) in &values {
                if let Some(m) = p.item_mut(*id).and_then(|i| i.as_media_mut()) {
                    m.mark_in = *mark;
                }
            }
            Ok(())
        })
        .map_err(|e| e.to_string())
    };
    set(c, items.iter().map(|(id, start)| (*id, Some(Tick::from_seconds_f64(latest - start)))).collect())?;
    let ids: Vec<u64> = items.iter().map(|i| i.0.0).collect();
    c.execute("project.select", json!({"items":ids})).map_err(|e| e.to_string())?;
    let made = c
        .execute("clip.createMulticam", json!({"items":ids,"method":"in","name":proposal["name"],"audio":if mics { json!("camera1") } else { proposal["audio"].clone() },"cameraNames":"clip"}))
        .map_err(|e| e.to_string())?;
    set(c, marks)?;
    let source = made["sequence"].as_u64().ok_or("Multi-camera source missing")?;
    let cameras: Vec<Value> = sources.iter().enumerate().map(|(k, s)| json!({"angle":k,"name":s["name"]})).collect();
    c.execute("multicam.editCameras", json!({"sequence":source,"cameras":cameras})).map_err(|e| e.to_string())?;
    let first = sources[0]["path"].as_str().unwrap_or("");
    let bound = proposal["binding"]["sequence"].as_u64().map(ItemId);
    let in_place = proposal["in_place"] == true;
    let built = bound.map(|b| build_on_bound(c, b, ItemId(source), first, in_place)).transpose()?.flatten();
    let edit = match built {
        Some(id) => id.0,
        None => {
            c.execute("file.newSequenceFromClip", json!({"items":[source]})).map_err(|e| e.to_string())?["sequence"].as_u64().ok_or("Edit sequence missing")?
        }
    };
    let dialogue = if mics { lay_mics(c, ItemId(edit), ItemId(source), sources, &items)? } else { "camera".into() };
    let mut out = json!({"operation":"multicam-build","sequence":edit,"source_sequence":source,"angles":sources.len(),"dialogue":dialogue});
    if built.is_some() && !in_place {
        out["previous_version"] = json!(bound.map(|b| b.0));
    }
    Ok(out)
}

/// Words of a footage-log transcript (`{"sentences":[{"speaker"?, "tokens":[{"text"," start","end","confidence"}]}]}`, media
/// seconds; a token not starting with a space continues the word before it). Unnamed sentences get `speaker`.
pub(super) fn analysis_transcript(path: &Path, speaker: &str) -> Result<assembly_project::Transcript> {
    use assembly_project::transcript::{Speaker, Transcript, Word};
    let doc: Value = serde_json::from_str(&std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?).map_err(|e| e.to_string())?;
    let mut t = Transcript { language: "en".into(), source: "imported".into(), ..Default::default() };
    for sentence in doc["sentences"].as_array().into_iter().flatten() {
        let name = sentence["speaker"].as_str().unwrap_or(speaker);
        let who = match t.speakers.iter().position(|s| s.name == name) {
            Some(k) => k,
            None => {
                t.speakers.push(Speaker { name: name.to_owned() });
                t.speakers.len() - 1
            }
        } as u32;
        for token in sentence["tokens"].as_array().into_iter().flatten() {
            let (Some(text), Some(a), Some(b)) = (token["text"].as_str(), token["start"].as_f64(), token["end"].as_f64()) else { continue };
            if !(a.is_finite() && b.is_finite()) {
                continue;
            }
            match t.words.last_mut() {
                Some(last) if !text.starts_with(' ') => {
                    last.end = Tick::from_seconds_f64(b);
                    last.text.push_str(text);
                }
                _ => t.words.push(Word {
                    speaker: Some(who),
                    confidence: token["confidence"].as_f64().unwrap_or(1.0) as f32,
                    ..Word::new(text.trim(), Tick::from_seconds_f64(a), Tick::from_seconds_f64(b))
                }),
            }
        }
    }
    t.normalize();
    t.check()?;
    Ok(t)
}

/// Dialogue, one track per person: the sound of the first camera's recording (or of the multi-camera clip) in the edit
/// sequence is replaced by one track per mic, named by its angle, each piece cut exactly where that sound was cut and
/// laid in sync through the mic's place in the multi-camera source. Each mic's own transcript comes from the footage
/// log when the project has none. Returns "mics", or "camera" (sound left as it was) when there are no mics, or when
/// the replaced sound had a transcript and a mic has none (captions and word steps would lose their words).
fn lay_mics(c: &mut Session, edit: ItemId, source: ItemId, sources: &[Value], items: &[(ItemId, f64)]) -> Result<String> {
    use assembly_project::{ClipId, Track, TrackId, TrackItem, TrackKind};
    let first = items.first().map(|i| i.0).ok_or("The camera plan has no sources")?;
    // Every project item of the first camera's file: the cut sound may use another item of the same file than the one
    // the build found (an episode import makes its own), however the path was spelled.
    let real = |p: &str| std::fs::canonicalize(p).unwrap_or_else(|_| p.into());
    let file = real(sources.first().and_then(|s| s["path"].as_str()).unwrap_or(""));
    let firsts: std::collections::BTreeSet<ItemId> = c
        .project
        .items
        .values()
        .filter(|i| i.as_media().is_some_and(|m| matches!(&m.media, MediaRef::File { path } if real(path) == file)))
        .map(|i| i.id)
        .chain([first])
        .collect();
    let q = c.project.sequence(source).ok_or("The multi-camera source is missing")?;
    let cams = q.multicam.as_ref().ok_or("The multi-camera source is missing")?;
    // The first camera's place in the source (source time = file time + offset), as build_on_bound swaps its pictures.
    let offset = cams
        .cameras
        .first()
        .and_then(|cam| cam.video_track)
        .and_then(|t| q.video_tracks.iter().find(|v| v.id == t))
        .and_then(|t| t.items.first())
        .map(|i| i.start - i.source_in)
        .ok_or("The first camera has no picture")?;
    // Per mic: (media, angle name, clip in the source, transcript to attach).
    let mut mics = Vec::new();
    for (k, src) in sources.iter().enumerate().filter(|(_, s)| s["role"] == "mic") {
        let (Some(&(media, _)), Some(cam)) = (items.get(k), cams.cameras.get(k)) else { continue };
        let Some(clip) = cam.audio_tracks.first().and_then(|t| q.audio_tracks.iter().find(|a| a.id == *t)).and_then(|t| t.items.first()).cloned() else {
            continue;
        };
        let transcript = match (c.project.transcripts.contains_key(&media), src["transcript"].as_str()) {
            (false, Some(path)) => Some(analysis_transcript(Path::new(path), &cam.name)?),
            _ => None,
        };
        mics.push((media, cam.name.clone(), clip, transcript));
    }
    if mics.is_empty() {
        return Ok("camera".into());
    }
    if firsts.iter().any(|f| c.project.transcripts.contains_key(f)) && mics.iter().any(|(m, _, _, t)| t.is_none() && !c.project.transcripts.contains_key(m)) {
        return Ok("camera".into());
    }
    let ours = |i: &TrackItem| (firsts.contains(&i.item) || i.item == source) && i.speed == 1.0 && !i.reverse && i.frame_hold.is_none();
    let laid = c
        .edit("One dialogue track per mic", |p, _| {
            for (media, _, _, t) in &mut mics {
                if let Some(t) = t.take() {
                    p.transcripts.insert(*media, std::sync::Arc::new(t));
                }
            }
            let q = p.sequence(edit).ok_or(crate::EngineError::NoSequence)?;
            let Some(at) = q.audio_tracks.iter().position(|t| t.items.iter().any(ours)) else { return Ok(false) };
            // The cut sound: the pieces on its first track.
            let pieces: Vec<TrackItem> = q.audio_tracks.get(at).map(|t| t.items.iter().filter(|i| ours(i)).cloned().collect()).unwrap_or_default();
            let mut tracks = Vec::new();
            for (k, (media, name, clip, _)) in mics.iter().enumerate() {
                let file = p.item(*media).map(|i| i.name.clone()).unwrap_or_else(|| name.clone());
                let mut t = Track::new(TrackId(p.alloc_id()), TrackKind::Audio, name.clone());
                let (lo, hi) = (clip.start, clip.end());
                for piece in &pieces {
                    // The piece's start as multi-camera source time, clamped to where the mic recorded.
                    let s0 = piece.source_in + if firsts.contains(&piece.item) { offset } else { Tick::ZERO };
                    let (a, b) = (s0.max(lo), (s0 + piece.duration).min(hi));
                    if b <= a {
                        continue;
                    }
                    let mut it = piece.clone();
                    (it.id, it.item, it.name, it.multicam) = (ClipId(p.alloc_id()), *media, file.clone(), None);
                    (it.start, it.duration, it.source_in) = (piece.start + (a - s0), b - a, a - lo + clip.source_in);
                    if k > 0 {
                        it.markers.clear();
                    }
                    t.items.push(it);
                }
                tracks.push(t);
            }
            let q = p.sequence_mut(edit).ok_or(crate::EngineError::NoSequence)?;
            // The replaced sound leaves the edit (the bound sequence keeps it); tracks it alone filled go with it.
            q.audio_tracks.retain_mut(|t| {
                let had = !t.items.is_empty();
                t.items.retain(|i| !ours(i));
                !(had && t.items.is_empty())
            });
            let at = at.min(q.audio_tracks.len());
            q.audio_tracks.splice(at..at, tracks);
            Ok(true)
        })
        .map_err(|e| e.to_string())?;
    Ok(if laid { "mics" } else { "camera" }.into())
}

/// When the bound sequence holds pictures of the first camera's file (e.g. the cleanup cut of the episode recording),
/// the edit sequence is a copy of it with each of those pictures swapped for the same moment of the multi-camera clip:
/// cuts made before this step stay, and the sound under it (with its transcript) stays as it was. None: no such
/// pictures, so the caller opens a fresh sequence holding the whole clip.
/// The copy is the run's new version of the cut (`version::next_name`); `in_place` (the run already made the cut) edits
/// the cut itself.
fn build_on_bound(c: &mut Session, bound: ItemId, source: ItemId, first: &str, in_place: bool) -> Result<Option<ItemId>> {
    let Some(mut copy) = c.project.sequence(bound).cloned() else { return Ok(None) };
    let project = &c.project;
    // Same file, however the path was spelled (the import may have resolved links).
    let real = |p: &str| std::fs::canonicalize(p).unwrap_or_else(|_| p.into());
    let first = real(first);
    let is_first = |id: ItemId| project.item(id).and_then(|i| i.as_media()).is_some_and(|m| matches!(&m.media, MediaRef::File { path } if real(path) == first));
    if !copy.video_tracks.iter().flat_map(|t| &t.items).any(|i| is_first(i.item)) {
        return Ok(None);
    }
    // The first camera's place inside the multi-camera source: source time = file time + offset.
    let q = project.sequence(source).ok_or("The multi-camera source is missing")?;
    let track = q.multicam.as_ref().and_then(|m| m.cameras.first()).and_then(|cam| cam.video_track).ok_or("The first camera has no picture")?;
    let clip = q.video_tracks.iter().find(|t| t.id == track).and_then(|t| t.items.first()).ok_or("The first camera has no picture")?;
    let offset = clip.start - clip.source_in;
    let swap: Vec<bool> = copy.video_tracks.iter().flat_map(|t| &t.items).map(|i| is_first(i.item)).collect();
    for (it, swap) in copy.video_tracks.iter_mut().flat_map(|t| t.items.iter_mut()).zip(swap) {
        if swap {
            it.item = source;
            it.source_in += offset;
            it.multicam = Some(assembly_edit::multicam::default_sel(0));
        }
    }
    let bin = c.project.root.parent_of(bound);
    let name = super::version::next_name(&c.project, bound);
    let id = c
        .edit("Multi-camera edit on the cut", |project, state| {
            if in_place {
                *project.sequence_mut(bound).ok_or(crate::EngineError::NoSequence)? = copy;
                state.active_sequence = Some(bound);
                return Ok(bound);
            }
            let id =
                project.add_item(&name, assembly_project::Label::Teal, assembly_project::ItemKind::Sequence(assembly_project::SharedSequence::new(copy)), bin);
            state.active_sequence = Some(id);
            state.open_sequences.push(id);
            Ok(id)
        })
        .map_err(|e| e.to_string())?;
    Ok(Some(id))
}

// ---------------------------------------------------------------- multicam.switch

/// dBFS per hop over `[0, hops)` of one angle's first audio track in the source sequence.
fn angle_levels(s: &Session, q: &Sequence, angle: usize, hops: usize, cancel: &AtomicBool) -> Result<Vec<f32>> {
    let mut out = vec![f32::NEG_INFINITY; hops];
    let cams = q.multicam.as_ref().ok_or("Not a multi-camera source")?;
    let Some(track) = cams.cameras.get(angle).and_then(|c| c.audio_tracks.first()).and_then(|id| q.audio_tracks.iter().find(|t| t.id == *id)) else {
        return Ok(out);
    };
    let hop = (LEVEL_RATE as f64 * HOP_S) as i64;
    for it in track.items.iter().filter(|i| i.enabled) {
        let src = s.source(it.item).ok_or_else(|| format!("{}: media is offline", it.name))?;
        let (a, b, src_in) =
            (it.start.to_units_floor(LEVEL_RATE as i64), it.end().to_units_floor(LEVEL_RATE as i64), it.source_in.to_units_floor(LEVEL_RATE as i64));
        let (mut h, last) = ((a + hop - 1) / hop, (b / hop).min(hops as i64));
        while h < last {
            cancelled(cancel)?;
            let n = (last - h).min(600); // one minute per read
            let buf = src.audio(src_in + h * hop - a, (n * hop) as usize, LEVEL_RATE).map_err(|e| e.to_string())?;
            let chans: Vec<&[f32]> = buf.channels.iter().map(Vec::as_slice).collect();
            let mono = assembly_audio_dsp::sync::mixdown(&chans);
            for (k, chunk) in mono.chunks(hop as usize).enumerate() {
                let rms = (chunk.iter().map(|v| v * v).sum::<f32>() / chunk.len().max(1) as f32).sqrt();
                let db = 20.0 * rms.max(1e-9).log10();
                if let Some(slot) = out.get_mut((h + k as i64) as usize) {
                    *slot = slot.max(db);
                }
            }
            h += n;
        }
    }
    Ok(out)
}

/// Prepare (job): measure each speaker's mic over the multi-camera source and plan the shots.
/// `step` is the node id; it owns the step's decision markers across reruns.
pub fn plan_switch(s: &Session, binding: &Value, settings: &Value, step: &str, cancel: &AtomicBool) -> Result<Value> {
    cancelled(cancel)?;
    let edit = binding["sequence"].as_u64().map(ItemId).and_then(|id| s.project.sequence(id)).ok_or("Open the sequence that holds the multi-camera clip")?;
    let source = edit
        .video_tracks
        .iter()
        .flat_map(|t| &t.items)
        .find(|i| i.multicam.is_some())
        .map(|i| i.item)
        .ok_or("No multi-camera clip on this sequence; build one first")?;
    let q = s.project.sequence(source).ok_or("The multi-camera source is missing")?;
    let cams = q.multicam.as_ref().ok_or("The multi-camera source is missing")?;
    let names: Vec<String> = cams.cameras.iter().map(|c| c.name.clone()).collect();
    let find = |name: &str| names.iter().position(|n| n.eq_ignore_ascii_case(name.trim())).ok_or_else(|| format!("No camera angle named \"{}\"", name.trim()));
    let pictures: Vec<usize> = cams.video_angles().map(|(i, _)| i).collect();
    let picture = |name: &str| find(name).and_then(|i| if pictures.contains(&i) { Ok(i) } else { Err(format!("\"{}\" has no picture", name.trim())) });
    let two_up = match settings["two_up_angle"].as_str().filter(|n| !n.trim().is_empty()) {
        Some(n) => picture(n)?,
        None => *pictures.first().ok_or("The multi-camera source has no picture")?,
    };
    // (mic angle, picture angle) per person: explicit "Mic = Camera" pairs, else audio-only angles
    // paired in order with the cameras other than the two-up, else those cameras' own audio.
    let speakers: Vec<(usize, usize)> = match settings["speakers"].as_str().filter(|t| !t.trim().is_empty()) {
        Some(text) => list(text)
            .iter()
            .map(|pair| {
                let (mic, cam) = pair.split_once('=').ok_or_else(|| format!("Write each speaker as \"mic = camera\": {pair}"))?;
                Ok((find(mic)?, picture(cam)?))
            })
            .collect::<Result<_>>()?,
        None => {
            let singles: Vec<usize> = pictures.iter().copied().filter(|i| *i != two_up).collect();
            let mics: Vec<usize> =
                cams.cameras.iter().enumerate().filter(|(_, c)| c.video_track.is_none() && !c.audio_tracks.is_empty()).map(|(i, _)| i).collect();
            if mics.is_empty() {
                singles.iter().filter(|i| !cams.cameras[**i].audio_tracks.is_empty()).map(|i| (*i, *i)).collect()
            } else {
                mics.into_iter().zip(singles).collect()
            }
        }
    };
    if speakers.is_empty() {
        return Err("No speaker mics found; set Speakers as \"mic = camera\"".into());
    }
    let duration = q.duration().seconds();
    let style = settings["style"].as_str().unwrap_or("conversational");
    let pace = preset(style).unwrap_or(Pace { solo_after_s: f64::INFINITY, backchannel_max_s: 0.0, min_shot_s: 0.0 });
    let num = |key: &str, default: f64| settings[key].as_f64().filter(|v| v.is_finite()).unwrap_or(default);
    let pace = Pace {
        solo_after_s: num("solo_after_s", pace.solo_after_s),
        backchannel_max_s: num("backchannel_max_s", pace.backchannel_max_s),
        min_shot_s: num("min_shot_s", pace.min_shot_s),
    };
    let talk = if style == "locked" {
        Vec::new()
    } else {
        let hops = (duration / HOP_S).ceil() as usize;
        let levels = speakers.iter().map(|(mic, _)| angle_levels(s, q, *mic, hops, cancel)).collect::<Result<Vec<_>>>()?;
        turns(&levels, HOP_S, num("gate_db", -45.0) as f32, num("crosstalk_db", 6.0) as f32)
    };
    let mut plan = if style == "locked" { vec![Turn { speaker: None, start: 0.0, end: duration }] } else { shots(&talk, pace, duration) }
        .into_iter()
        .map(|t| match t.speaker.and_then(|k| speakers.get(k)) {
            Some(&(_, angle)) => Shot { start: t.start, end: t.end, angle, reason: "single" },
            None => Shot { start: t.start, end: t.end, angle: two_up, reason: "two-up" },
        })
        .collect::<Vec<_>>();
    // Opening: on whoever speaks first (default), the two-up, or a named camera.
    let open_on = settings["open_on"].as_str().map(str::trim).filter(|o| !o.is_empty()).unwrap_or("speaker");
    let opening = match open_on {
        "two_up" => None,
        "speaker" if style == "locked" => None,
        "speaker" => opening_shot(&talk, &plan)
            .filter(|(end, _)| *end >= pace.min_shot_s)
            .and_then(|(end, k)| speakers.get(k).map(|&(_, angle)| Shot { start: 0.0, end, angle, reason: "opening" })),
        name => plan.first().map(|first| first.end).map(|end| picture(name).map(|angle| Shot { start: 0.0, end, angle, reason: "opening" })).transpose()?,
    };
    plan = overlay(plan, &opening.into_iter().collect::<Vec<_>>());
    // Exceptions: a JSON list of {"start": s, "end": s, "angle": "name"} (array settings are not in
    // the settings schema yet, so this is text).
    let mut forced = Vec::new();
    if let Some(text) = settings["exceptions"].as_str().filter(|t| !t.trim().is_empty()) {
        let list: Vec<Value> = serde_json::from_str(text).map_err(|e| format!("Exceptions must be a JSON list: {e}"))?;
        for e in list {
            let (start, end) = (e["start"].as_f64().unwrap_or(f64::NAN), e["end"].as_f64().unwrap_or(f64::NAN));
            if !(start.is_finite() && end.is_finite() && 0.0 <= start && start < end) {
                return Err(format!("Exception needs 0 <= start < end in seconds: {e}"));
            }
            forced.push(Shot { start, end: end.min(duration), angle: picture(e["angle"].as_str().unwrap_or(""))?, reason: "exception" });
        }
    }
    let plan = overlay(plan, &forced);
    let count = |r: &str| plan.iter().filter(|s| s.reason == r).count();
    // Two people on two cameras: the editor's stacked layout. V(A) host, V(B) guest, then host and guest again for
    // the together shot; every track is cut at every switch and a shot turns its tracks on and the rest off.
    let stack: Vec<(String, usize)> = match speakers.as_slice() {
        [(_, a), (_, b)] if a != b => {
            let n = |k: &usize| names.get(*k).cloned().unwrap_or_default();
            vec![(format!("A: {}", n(a)), *a), (format!("B: {}", n(b)), *b), (format!("AB: {}", n(a)), *a), (format!("AB: {}", n(b)), *b)]
        }
        _ => Vec::new(),
    };
    let shows = |angle: usize| -> Vec<usize> {
        match stack.iter().take(2).position(|(_, a)| *a == angle) {
            Some(k) => vec![k],
            None => vec![2, 3],
        }
    };
    let segments: Vec<Value> = plan
        .iter()
        .map(|s| {
            let mut v = json!({"start":(s.start * 1000.0).round() / 1000.0,"end":(s.end * 1000.0).round() / 1000.0,"angle":s.angle,"camera":names.get(s.angle),"reason":s.reason});
            if !stack.is_empty() {
                v["tracks"] = json!(shows(s.angle));
            }
            v
        })
        .collect();
    let layout: Value =
        if stack.is_empty() { Value::Null } else { json!(stack.iter().map(|(name, angle)| json!({"name":name,"angle":angle})).collect::<Vec<_>>()) };
    Ok(json!({
        "kind":"multicam_switch","binding":binding,"source_sequence":source.0,"style":style,"step":super::decision_markers::owner(step),
        "pace":{"solo_after_s":pace.solo_after_s,"backchannel_max_s":pace.backchannel_max_s,"min_shot_s":pace.min_shot_s},
        "speakers":speakers.iter().map(|(m, c)| json!({"mic":names.get(*m),"camera":names.get(*c)})).collect::<Vec<_>>(),
        "segments":segments,
        "layout":layout,
        "open_on":open_on,
        "summary":format!(
            "Cut to {} shot(s): {} single, {} two-up, {} exception{}",
            plan.len(),
            count("single"),
            count("two-up"),
            count("exception"),
            if count("opening") > 0 { ", opening on the first speaker" } else { "" }
        ),
        "before":"One camera throughout",
        "after":format!("{} camera change(s){}", plan.len().saturating_sub(1), if stack.is_empty() { "" } else { " on four camera tracks (A, B, A and B together)" }),
    }))
}

/// Apply in the candidate session: at each shot start, cut every piece of the multi-camera clip
/// to that camera (picture only; the mics keep playing). Source times map onto each piece.
pub fn apply_switch(c: &mut Session, proposal: &Value) -> Result<Value> {
    check_project(c, &proposal["binding"])?;
    let source = proposal["source_sequence"].as_u64().map(ItemId).ok_or("Multi-camera source missing")?;
    let mut plan = Vec::new();
    for s in proposal["segments"].as_array().ok_or("The camera plan has no shots")? {
        let angle = s["angle"].as_u64().ok_or("Shot camera missing")?;
        plan.push((Tick::from_seconds_f64(s["start"].as_f64().ok_or("Shot start missing")?), angle));
    }
    let edit = c.active_sequence().ok_or("Open the sequence that holds the multi-camera clip")?;
    let rate = edit.settings.frame_rate;
    let pieces: Vec<_> = edit.video_tracks.iter().flat_map(|t| &t.items).filter(|i| i.item == source && i.multicam.is_some()).cloned().collect();
    if pieces.is_empty() {
        return Err("The multi-camera clip is no longer on this sequence".into());
    }
    let angle_at = |t: Tick| plan.iter().rev().find(|(s, _)| *s <= t).or(plan.first()).map(|x| x.1);
    let mut cuts = Vec::new();
    for p in &pieces {
        cuts.extend(angle_at(p.source_in).map(|a| (p.start, a)));
        for (t, a) in plan.iter().filter(|(t, _)| *t > p.source_in && *t < p.source_out()) {
            cuts.push((rate.snap_nearest(p.start + (*t - p.source_in)), *a));
        }
    }
    cuts.sort();
    cuts.dedup_by_key(|c| c.0);
    // A marker over each exception, wherever its source range plays on this sequence.
    let mut markers = Vec::new();
    for e in proposal["segments"].as_array().into_iter().flatten().filter(|e| e["reason"] == "exception") {
        let (Some(a), Some(b)) = (e["start"].as_f64(), e["end"].as_f64()) else { continue };
        let name = format!("Camera exception: {} {a:.1}-{b:.1} s", e["camera"].as_str().unwrap_or("camera"));
        let (a, b) = (Tick::from_seconds_f64(a), Tick::from_seconds_f64(b));
        for p in pieces.iter().filter(|p| p.source_in <= a && a < p.source_out()) {
            let start = rate.snap_nearest(p.start + (a - p.source_in));
            markers.push((start, rate.snap_nearest(b - a), name.clone(), super::decision_markers::CAMERA));
        }
    }
    // Stacked camera tracks play the same moment more than once: one marker per place.
    markers.sort_by_key(|m| (m.0, m.1));
    markers.dedup_by_key(|m| (m.0, m.1));
    // Proposals from before decision markers carry no step; they place none.
    let owner = proposal["step"].as_str().map(str::to_owned);
    if let Some(layout) = proposal["layout"].as_array().filter(|l| !l.is_empty()) {
        let layout: Vec<(String, u32)> =
            layout.iter().map(|t| (t["name"].as_str().unwrap_or("").to_owned(), t["angle"].as_u64().unwrap_or(0) as u32)).collect();
        let mut shows = Vec::new();
        for s in proposal["segments"].as_array().into_iter().flatten() {
            let tracks: Vec<usize> = s["tracks"].as_array().into_iter().flatten().filter_map(Value::as_u64).map(|k| k as usize).collect();
            shows.push((Tick::from_seconds_f64(s["start"].as_f64().unwrap_or(0.0)), tracks));
        }
        let times: Vec<Tick> = cuts.iter().map(|c| c.0).collect();
        stack(c, source, &layout, &shows, &times)?;
        if let Some(owner) = &owner {
            super::decision_markers::replace(c, owner, markers).map_err(|e| e.to_string())?;
        }
        return Ok(json!({"operation":"multicam-switch","sequence":c.state.active_sequence.map(|id| id.0),"cuts":cuts.len(),"tracks":layout.len()}));
    }
    for (t, angle) in &cuts {
        c.execute("multicam.cutToCamera", json!({"angle":angle,"time":t.0,"videoOnly":true})).map_err(|e| e.to_string())?;
    }
    if let Some(owner) = &owner {
        super::decision_markers::replace(c, owner, markers).map_err(|e| e.to_string())?;
    }
    Ok(json!({"operation":"multicam-switch","sequence":c.state.active_sequence.map(|id| id.0),"cuts":cuts.len()}))
}

/// The stacked camera layout, the way editors cut a two-person show: the multi-camera clip's track becomes the first of
/// `layout` (one track per entry, each locked to its camera), each track is cut where it turns on or off at a
/// switch (`times`), and each piece is on only where the shot playing then (`shows`: source time -> layout indices)
/// uses its track. The sound is not cut: dialogue stays continuous. Nothing is deleted, so turning a clip on or off in the timeline picks another camera. A rerun rebuilds
/// the tracks above the first from it.
fn stack(c: &mut Session, source: ItemId, layout: &[(String, u32)], shows: &[(Tick, Vec<usize>)], times: &[Tick]) -> Result<()> {
    use assembly_project::{ClipId, MulticamSel, Track, TrackId, TrackItem, TrackKind};
    let ours = |i: &TrackItem| i.item == source && i.multicam.is_some();
    // The fresh motion of each copy has "auto" (NaN) anchor and position; they resolve against these sizes, as for
    // any clip placed on a timeline (a NaN cannot be saved).
    let size = |q: &Sequence| (q.settings.width, q.settings.height);
    let source_size = c.project.sequence(source).map(size).ok_or("The multi-camera source is missing")?;
    c.edit_sequence("Stack camera tracks", |q, ctx, _| {
        let frame = size(q);
        let base = q
            .video_tracks
            .iter()
            .position(|t| t.items.iter().any(ours))
            .ok_or(crate::EngineError::Other("The multi-camera clip is no longer on this sequence".into()))?;
        for t in q.video_tracks.iter_mut().skip(base + 1) {
            t.items.retain(|i| !ours(i));
        }
        if !(1..layout.len()).all(|j| q.video_tracks.get(base + j).is_some_and(|t| t.items.is_empty())) {
            for j in 1..layout.len() {
                q.video_tracks.insert(base + j, Track::new(TrackId(ctx.alloc()), TrackKind::Video, String::new()));
            }
        }
        let pieces: Vec<TrackItem> = q.video_tracks.get(base).map(|t| t.items.iter().filter(|i| ours(i)).cloned().collect()).unwrap_or_default();
        let mut ids = Vec::new();
        for (j, (name, angle)) in layout.iter().enumerate() {
            let Some(t) = q.video_tracks.get_mut(base + j) else { continue };
            t.name = name.clone();
            if j > 0 {
                for p in &pieces {
                    let mut copy = p.clone();
                    (copy.id, copy.link, copy.group) = (ClipId(ctx.alloc()), None, None);
                    copy.effects = assembly_project::effect::intrinsic_video();
                    for e in &mut copy.effects {
                        assembly_project::resolve_auto_points(e, frame, source_size);
                    }
                    copy.markers.clear();
                    t.items.push(copy);
                }
                t.items.sort_by_key(|i| i.start);
            }
            for i in t.items.iter_mut().filter(|i| ours(i)) {
                i.multicam = Some(MulticamSel { enabled: true, angle: *angle });
            }
            ids.push(t.id);
        }
        for t in times {
            assembly_edit::razor(q, &ids, *t, ctx);
        }
        for (j, t) in q.video_tracks.iter_mut().skip(base).take(layout.len()).enumerate() {
            for i in t.items.iter_mut().filter(|i| ours(i)) {
                let mid = i.source_in + Tick(i.duration.0 / 2);
                i.enabled = shows.iter().rev().find(|(s, _)| *s <= mid).or(shows.first()).is_some_and(|(_, on)| on.contains(&j));
            }
            // A track is cut only where it turns on or off: rejoin the pieces either side of a switch that left it as it was.
            let mut joined: Vec<TrackItem> = Vec::with_capacity(t.items.len());
            for i in t.items.drain(..) {
                match joined.last_mut() {
                    Some(prev)
                        if ours(prev) && ours(&i) && prev.enabled == i.enabled && prev.end() == i.start && prev.source_in + prev.duration == i.source_in =>
                    {
                        prev.duration += i.duration;
                    }
                    _ => joined.push(i),
                }
            }
            t.items = joined;
        }
        Ok(())
    })
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Level envelopes at 0.1 s hops: `talk` ranges at -14 dBFS, bleed at -55 elsewhere.
    fn mic(seconds: f64, talk: &[(f64, f64)]) -> Vec<f32> {
        (0..(seconds / HOP_S) as usize).map(|i| if talk.iter().any(|(a, b)| (*a..*b).contains(&(i as f64 * HOP_S + 0.05))) { -14.0 } else { -55.0 }).collect()
    }
    fn plan(levels: &[Vec<f32>], pace: Pace, seconds: f64) -> Vec<(Option<usize>, f64, f64)> {
        shots(&turns(levels, HOP_S, -45.0, 6.0), pace, seconds)
            .into_iter()
            .map(|t| (t.speaker, (t.start * 10.0).round() / 10.0, (t.end * 10.0).round() / 10.0))
            .collect()
    }
    const CONV: Pace = Pace { solo_after_s: 10.0, backchannel_max_s: 3.0, min_shot_s: 1.0 };

    #[test]
    fn sustained_talk_is_single_crosstalk_is_two_up_and_backchannels_are_absorbed() {
        // A 0-12, B "mm-hm" 12-13, A 13-20, both 20-26, B 26-40.
        let a = mic(40.0, &[(0.0, 12.0), (13.0, 20.0), (20.0, 26.0)]);
        let b = mic(40.0, &[(12.0, 13.0), (20.0, 26.0), (26.0, 40.0)]);
        assert_eq!(plan(&[a, b], CONV, 40.0), [(Some(0), 0.0, 20.0), (None, 20.0, 26.0), (Some(1), 26.0, 40.0)]);
    }

    #[test]
    fn short_back_and_forth_stays_two_up_and_pace_changes_the_cut() {
        // Alternating 5 s answers: never 10 s of one person.
        let turns: Vec<(f64, f64)> = (0..6).map(|k| (k as f64 * 10.0, k as f64 * 10.0 + 5.0)).collect();
        let b_turns: Vec<(f64, f64)> = turns.iter().map(|(s, e)| (s + 5.0, e + 5.0)).collect();
        let (a, b) = (mic(60.0, &turns), mic(60.0, &b_turns));
        assert_eq!(plan(&[a.clone(), b.clone()], CONV, 60.0), [(None, 0.0, 60.0)]);
        // Dynamic (4 s) gives every answer its own single shot.
        let dynamic = plan(&[a, b], preset("dynamic").unwrap(), 60.0);
        assert_eq!(dynamic.len(), 12);
        assert!(dynamic.iter().enumerate().all(|(k, s)| s.0 == Some(k % 2)), "{dynamic:?}");
    }

    #[test]
    fn hysteresis_keeps_a_fading_speaker_and_pauses_do_not_break_a_turn() {
        // A dips to -48 (between release and gate) and pauses 2 s: still one 20 s turn.
        let mut a = mic(22.0, &[(0.0, 10.0), (12.0, 20.0)]);
        for v in &mut a[50..60] {
            *v = -48.0;
        }
        let t = turns(&[a], HOP_S, -45.0, 6.0);
        assert_eq!(t.len(), 1, "{t:?}");
        assert_eq!((t[0].start, (t[0].end * 10.0).round() / 10.0), (0.0, 20.0));
    }

    #[test]
    fn silence_and_slivers_never_flicker() {
        assert_eq!(plan(&[mic(8.0, &[])], CONV, 8.0), [(None, 0.0, 8.0)]);
        // A 0.4 s solo between two-up blocks is absorbed by min shot length.
        let shots = shots(
            &[Turn { speaker: None, start: 0.0, end: 5.0 }, Turn { speaker: Some(0), start: 5.0, end: 5.4 }, Turn { speaker: None, start: 5.4, end: 9.0 }],
            Pace { solo_after_s: 0.1, ..CONV },
            9.0,
        );
        assert_eq!(shots, [Turn { speaker: None, start: 0.0, end: 9.0 }]);
    }

    #[test]
    fn the_opening_starts_on_whoever_speaks_first() {
        // ep12: the host talks 0-6.5 s (under the 7 s single-camera pace), then the guest: the plan opens on the
        // two-up (the side-by-side recording); the opening shot puts the host's camera up until his turn ends.
        let pace = Pace { solo_after_s: 7.0, ..CONV };
        let t = |speaker, start, end| Turn { speaker, start, end };
        let talk = [t(Some(0), 0.2, 6.5), t(Some(1), 6.6, 10.0), t(Some(0), 10.1, 30.0)];
        let plan: Vec<Shot> = shots(&talk, pace, 30.0)
            .into_iter()
            .map(|t| Shot { start: t.start, end: t.end, angle: t.speaker.map_or(0, |k| k + 1), reason: if t.speaker.is_some() { "single" } else { "two-up" } })
            .collect();
        assert_eq!(plan[0].reason, "two-up", "{plan:?}");
        assert_eq!(opening_shot(&talk, &plan), Some((6.5, 0)));
        let opened = overlay(plan.clone(), &[Shot { start: 0.0, end: 6.5, angle: 1, reason: "opening" }]);
        assert_eq!((opened[0].start, opened[0].end, opened[0].angle), (0.0, 6.5, 1));
        // Already opening on a single camera, or crosstalk first: nothing to change.
        assert_eq!(opening_shot(&talk, &opened), None);
        assert_eq!(opening_shot(&[t(None, 0.0, 3.0)], &plan), None);
    }

    #[test]
    fn exceptions_force_a_camera_for_a_range() {
        let s = |start, end, angle, reason| Shot { start, end, angle, reason };
        let base = vec![s(0.0, 20.0, 1, "single"), s(20.0, 40.0, 2, "single")];
        let out = overlay(base, &[s(15.0, 25.0, 0, "exception"), s(38.0, 40.0, 2, "exception")]);
        assert_eq!(out, [s(0.0, 15.0, 1, "single"), s(15.0, 25.0, 0, "exception"), s(25.0, 40.0, 2, "single")]);
    }
}
