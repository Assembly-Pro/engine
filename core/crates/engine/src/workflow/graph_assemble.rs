//! `assemble.sequence` (toolkit decided 2026-11-04): picked moments become a NEW editable sequence through
//! review.native -> native.apply as one Undo. Deterministic pass, no AI; nothing renders or exports.
//!
//! Moments come from a connected paper edit (`moments.pick`: `{cam, in, out, note?, quote?}` per clip) or from the
//! `moments` setting (`{source, in, out}` or `{source, from, to}` with moment references resolved on the camera's
//! analysis transcript). A source is a name from a connected Import media result, a camera in the analysed footage
//! folder, a project media item, or a project sequence (placed nested; a name without " vNN" picks the latest
//! version). Lavs synced to a camera (sync map) land on one audio track per transmitter, as
//! the retired rough-cut converter did. Settings add orientation, a two-picture layout, a target length, transitions,
//! per-moment speed and freeze frames, music and cuts snapped to beat tags. Retires `roughcut.plan` (paper edit ->
//! sequence), `assembly.plan` (story sequence) and `montage.plan` (cold open). A rerun replaces the sequence this
//! step made before (output identity per workflow and step); manual sequences and media stay.
use super::moment_ref::{self, MomentRange, Tolerances};
use crate::{Session, Targeting};
use assembly_edit::transcript::SeqWord;
use assembly_project::{ClipId, ItemId, MediaRef, SequenceSettings, TrackId};
use assembly_time::{FrameRate, Tick, TimeRange};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

type Result<T> = std::result::Result<T, String>;
pub const IDENTITY: &str = "assemble.graph.outputIdentity";
const MAX_MOMENTS: usize = 64;
/// Short crossfade / dip length. ponytail: fixed; a setting when someone asks for longer ones.
const TRANSITION_FRAMES: i64 = 8;
const MAX_FILE_BYTES: u64 = 16 << 20;
/// The Transitions setting's values.
pub const TRANSITIONS: [&str; 4] = ["cut", "crossfade", "dip", "zoom_blur"];
/// Video and audio transition for a Transitions value; `None` is a hard cut.
fn transition_effects(kind: &str) -> Option<(&'static str, &'static str)> {
    match kind {
        "crossfade" => Some(("cross_dissolve", "constant_power")),
        "dip" => Some(("dip_to_black", "constant_power")),
        "zoom_blur" => Some(("zoom_blur", "constant_power")),
        _ => None,
    }
}

fn cancelled(flag: &AtomicBool) -> Result<()> {
    if flag.load(Ordering::Acquire) { Err("Assembly cancelled".into()) } else { Ok(()) }
}
fn read_text(path: &Path) -> Result<String> {
    let size = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?.len();
    if size > MAX_FILE_BYTES {
        return Err(format!("{} exceeds 16 MB", path.display()));
    }
    std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))
}
fn stem(path: &str) -> String {
    Path::new(path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

/// One picture/sound source the sequence uses.
#[derive(Clone)]
struct Source {
    name: String,
    path: Option<String>,
    item: Option<u64>,
    cam: Option<String>,
    duration: Tick,
    rate: Option<FrameRate>,
    size: Option<(u32, u32)>,
    audio: bool,
    /// The footage log's transcript of this camera, attached to its project item when it has none.
    transcript: Option<String>,
}
impl Source {
    fn json(&self) -> Value {
        json!({"name":self.name,"path":self.path,"item":self.item,"cam":self.cam,"duration":self.duration.0,"size":self.size,"audio":self.audio,
            "video":self.size.is_some(),"transcript":self.transcript})
    }
}

struct Inputs<'a> {
    folder: Option<PathBuf>,
    analysis: Option<PathBuf>,
    sync_rows: Vec<(String, String, f64)>,
    media: BTreeMap<String, u64>,
    session: &'a Session,
    identity: &'a str,
}
impl Inputs<'_> {
    /// The source and, when a sequence name picked its latest version, a note saying which.
    fn source(&self, name: &str) -> Result<(Source, Option<String>)> {
        let name = name.trim();
        let from_info = |name: &str, path: Option<String>, item: Option<u64>, cam: Option<String>, info: &assembly_media::MediaInfo| Source {
            name: name.into(),
            path,
            item,
            cam,
            duration: info.duration,
            rate: info.video.as_ref().map(|v| v.frame_rate),
            size: info.video.as_ref().map(|v| (v.width, v.height)),
            audio: info.has_audio(),
            transcript: None,
        };
        let item_source = |id: u64| -> Result<Source> {
            let media = self.session.project.item(ItemId(id)).and_then(|i| i.as_media()).ok_or_else(|| format!("{name}: the imported item is gone"))?;
            let path = match &media.media {
                MediaRef::File { path } => Some(path.clone()),
                _ => None,
            };
            Ok(from_info(name, path, Some(id), None, &media.info))
        };
        if let Some(id) = self.media.get(name) {
            return Ok((item_source(*id)?, None));
        }
        if let Some(folder) = &self.folder {
            let hits: Vec<PathBuf> = std::fs::read_dir(folder)
                .map_err(|e| format!("{}: {e}", folder.display()))?
                .filter_map(|e| Some(e.ok()?.path()))
                .filter(|p| p.file_stem().is_some_and(|s| s == name))
                .filter(|p| p.extension().is_some_and(|x| matches!(x.to_ascii_lowercase().to_str(), Some("mov" | "mp4"))))
                .collect();
            if let [path] = hits.as_slice() {
                let path = path.to_string_lossy().into_owned();
                let opened = self.session.media.open_file(&path, self.session.services.as_ref()).map_err(|e| format!("{name}: {e}"))?;
                let mut source = from_info(name, Some(path), None, Some(name.into()), opened.info());
                let transcript = self.analysis.as_ref().map(|d| d.join("cam-transcripts").join(format!("{name}.json"))).filter(|t| t.is_file());
                source.transcript = transcript.map(|t| t.to_string_lossy().into_owned());
                return Ok((source, None));
            }
        }
        let named: Vec<u64> =
            self.session.project.items.values().filter(|i| i.as_media().is_some() && (i.name == name || stem(&i.name) == name)).map(|i| i.id.0).collect();
        match named.as_slice() {
            [id] => return Ok((item_source(*id)?, None)),
            [] => {}
            _ => return Err(format!("{name}: several project items have this name")),
        }
        self.sequence_source(name)
    }
    /// A project sequence by exact name, else the latest " vNN" version of that name. Two equal names are an error.
    fn sequence_source(&self, name: &str) -> Result<(Source, Option<String>)> {
        let project = &self.session.project;
        let exact: Vec<_> = project.sequences().filter(|i| i.name == name).collect();
        let (item, note) = match exact.as_slice() {
            [item] => (*item, None),
            [] => {
                let versions: Vec<_> = project.sequences().map(|i| (i, super::version::split(&i.name))).filter(|(_, (base, _))| *base == name).collect();
                let top = versions
                    .iter()
                    .map(|(_, (_, n))| *n)
                    .max()
                    .ok_or_else(|| format!("{name}: not an imported item, a camera in the footage folder, a project item or a sequence"))?;
                match versions.iter().filter(|(_, (_, n))| *n == top).map(|(i, _)| *i).collect::<Vec<_>>().as_slice() {
                    [item] => (*item, Some(format!("{name}: used the latest version, \"{}\"", item.name))),
                    _ => return Err(format!("{name}: several sequences are version {top} of this name; rename one or name it exactly")),
                }
            }
            _ => return Err(format!("{name}: several sequences have this name; rename one so the source is clear")),
        };
        if item.metadata.get(IDENTITY).is_some_and(|v| v == self.identity) {
            return Err(format!("{name}: this is the sequence this step makes, so it cannot be one of its sources"));
        }
        let q = item.as_sequence().ok_or("Sequence missing")?;
        let source = Source {
            name: name.into(),
            path: None,
            item: Some(item.id.0),
            cam: None,
            duration: q.duration(),
            rate: Some(q.settings.frame_rate),
            size: Some((q.settings.width, q.settings.height)),
            audio: item.has_audio(),
            transcript: None,
        };
        Ok((source, note))
    }
    /// Words a camera heard, in camera time: its own transcript (parakeet JSON from the analysis).
    fn words(&self, cam: &str) -> Result<Vec<SeqWord>> {
        let dir = self.analysis.as_ref().ok_or("Quotes need the footage analysis; connect the sync map from Footage log")?;
        let doc: Value = serde_json::from_str(&read_text(&dir.join("cam-transcripts").join(format!("{cam}.json")))?).map_err(|e| e.to_string())?;
        let mut words: Vec<(f64, f64, String)> = Vec::new();
        for token in doc["sentences"].as_array().into_iter().flatten().flat_map(|s| s["tokens"].as_array().into_iter().flatten()) {
            let (Some(text), Some(a), Some(b)) = (token["text"].as_str(), token["start"].as_f64(), token["end"].as_f64()) else { continue };
            match words.last_mut() {
                Some(last) if !text.starts_with(' ') => {
                    last.1 = b;
                    last.2.push_str(text);
                }
                _ => words.push((a, b, text.trim().to_owned())),
            }
        }
        Ok(words
            .into_iter()
            .enumerate()
            .map(|(index, (a, b, text))| SeqWord {
                text,
                start: Tick::from_seconds_f64(a),
                end: Tick::from_seconds_f64(b),
                clip: ClipId(0),
                item: ItemId(0),
                index,
                track: 0,
                speaker: None,
                confidence: 1.0,
            })
            .collect())
    }
}

/// `cam,...,mic,mic_starts_at_cam_s,...` rows of the analysis sync map. ponytail: plain comma split (no quoted fields).
fn sync_rows(sync_map: &Value, flag: &AtomicBool) -> Result<Vec<(String, String, f64)>> {
    let path = Path::new(sync_map["file"]["path"].as_str().unwrap_or(""));
    if super::graph_content::hash_file(path, flag)? != sync_map["file"]["sha256"].as_str().unwrap_or("") {
        return Err("The sync map changed after the footage log step; rerun Footage log".into());
    }
    let text = read_text(path)?;
    let mut lines = text.lines();
    let header: Vec<&str> = lines.next().unwrap_or("").split(',').map(str::trim).collect();
    let col = |n: &str| header.iter().position(|h| *h == n).ok_or_else(|| format!("The sync map has no {n} column"));
    let (cam, mic, off) = (col("cam")?, col("mic")?, col("mic_starts_at_cam_s")?);
    let mut rows = Vec::new();
    for line in lines.filter(|l| !l.trim().is_empty()) {
        let cells: Vec<&str> = line.split(',').map(str::trim).collect();
        let get = |i: usize| cells.get(i).copied().unwrap_or("");
        if let Ok(offset) = get(off).parse::<f64>()
            && offset.is_finite()
            && !get(mic).is_empty()
        {
            rows.push((get(cam).to_owned(), get(mic).to_owned(), offset));
        }
    }
    rows.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
    Ok(rows)
}

/// 23.976 -> 24000/1001; the rates sequences support.
fn frame_rate(fps: f64) -> Result<FrameRate> {
    [
        FrameRate::FPS_23_976,
        FrameRate::FPS_24,
        FrameRate::FPS_25,
        FrameRate::FPS_29_97,
        FrameRate::FPS_30,
        FrameRate::FPS_48,
        FrameRate::FPS_50,
        FrameRate::FPS_59_94,
        FrameRate::FPS_60,
    ]
    .into_iter()
    .find(|r| (r.as_f64() - fps).abs() < 0.01)
    .ok_or_else(|| format!("Unsupported frame rate {fps}"))
}

fn seconds(value: &Value, name: &str) -> Result<f64> {
    value.as_f64().filter(|n| n.is_finite() && (0.0..=86400.0).contains(n)).ok_or_else(|| format!("{name} must be seconds"))
}

/// Region of the frame a picture fills: `(x, y, w, h, cover)`; cover crops to fill, otherwise it fits whole.
fn region(layout: &str, second: bool, w: f64, h: f64) -> (f64, f64, f64, f64, bool) {
    match (layout, second) {
        ("stacked", false) => (0.0, 0.0, w, h / 2.0, true),
        ("stacked", true) => (0.0, h / 2.0, w, h / 2.0, true),
        ("side_by_side", false) => (0.0, 0.0, w / 2.0, h, false),
        ("side_by_side", true) => (w / 2.0, 0.0, w / 2.0, h, false),
        ("duet", false) => (0.0, 0.0, w / 2.0, h, true),
        ("duet", true) => (w / 2.0, 0.0, w / 2.0, h, true),
        ("reaction_pip", true) => (w * 0.66, h * 0.66, w * 0.3, h * 0.3, false),
        _ => (0.0, 0.0, w, h, true),
    }
}
/// Motion scale (percent), position and crop (left, top, right, bottom percent) that put `size` into its region.
fn framing(layout: &str, second: bool, frame: (u32, u32), size: (u32, u32)) -> Value {
    let (fw, fh) = (f64::from(frame.0), f64::from(frame.1));
    let (sw, sh) = (f64::from(size.0.max(1)), f64::from(size.1.max(1)));
    let (x, y, w, h, cover) = region(layout, second, fw, fh);
    let scale = if cover { (w / sw).max(h / sh) } else { (w / sw).min(h / sh) };
    let crop_x = if cover { ((sw * scale - w) / 2.0 / (sw * scale) * 100.0).max(0.0) } else { 0.0 };
    let crop_y = if cover { ((sh * scale - h) / 2.0 / (sh * scale) * 100.0).max(0.0) } else { 0.0 };
    let r = |n: f64| (n * 1000.0).round() / 1000.0;
    json!({"scale":r(scale * 100.0),"position":[r(x + w / 2.0), r(y + h / 2.0)],"crop":[r(crop_x), r(crop_y), r(crop_x), r(crop_y)]})
}

/// Prepare job: the reviewed proposal plus a preview made by applying it to an isolated copy of the project.
#[allow(clippy::too_many_arguments)]
pub fn plan(
    session: &Session,
    binding: &Value,
    paper_edit: Option<&Value>,
    sync_map: Option<&Value>,
    media: Option<&Value>,
    settings: &Value,
    identity: &str,
    flag: &AtomicBool,
) -> Result<Value> {
    cancelled(flag)?;
    let mut notes: Vec<String> = Vec::new();
    let mut inputs = Inputs { folder: None, analysis: None, sync_rows: Vec::new(), media: BTreeMap::new(), session, identity };
    if let Some(map) = sync_map {
        let (folder, analysis) = (map["folder"].as_str().unwrap_or(""), map["analysis_dir"].as_str().unwrap_or(""));
        if !Path::new(folder).is_absolute() || !Path::new(analysis).is_absolute() {
            return Err("The sync map has no footage or analysis folder".into());
        }
        inputs.folder = Some(folder.into());
        inputs.analysis = Some(analysis.into());
        inputs.sync_rows = sync_rows(map, flag)?;
    }
    if let Some(result) = media {
        if result["operation"] != "media-import" {
            return Err("Connect the result of an Import media step to Media".into());
        }
        for (name, id) in result["items"].as_object().into_iter().flatten() {
            inputs.media.insert(name.clone(), id.as_u64().ok_or("Imported item ID missing")?);
        }
    }
    // Moment rows: {source, in?, out?, from?, to?, with?, note?}.
    let set_moments = settings["moments"].as_array().filter(|m| !m.is_empty());
    let (rows, title): (Vec<Value>, String) = match (paper_edit, set_moments) {
        (Some(_), Some(_)) => return Err("Use either a connected paper edit or the Moments setting, not both".into()),
        (Some(paper), None) => {
            if paper["contract"] != "paper-edit" || paper["check"]["valid"] != true {
                return Err("Connect a checked paper edit from Pick moments".into());
            }
            if sync_map.is_none() {
                return Err("A paper edit names cameras; connect the sync map from Footage log too".into());
            }
            let clips = paper["paper_edit"]["clips"].as_array().ok_or("The paper edit has no clips")?;
            let rows = clips.iter().map(|c| json!({"source":c["cam"],"in":c["in"],"out":c["out"],"note":c["note"]})).collect();
            (rows, paper["paper_edit"]["title"].as_str().unwrap_or("").to_owned())
        }
        (None, Some(rows)) => (rows.clone(), String::new()),
        (None, None) => return Err("Connect a paper edit from Pick moments or add Moments".into()),
    };
    if rows.len() > MAX_MOMENTS {
        return Err(format!("At most {MAX_MOMENTS} moments"));
    }
    let name = settings["name"]
        .as_str()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| if title.trim().is_empty() { "Assembled sequence".into() } else { title.trim().to_owned() });
    let layout = settings["layout"].as_str().unwrap_or("single");
    let orientation = settings["orientation"].as_str().unwrap_or("horizontal");
    let frame: (u32, u32) = match orientation {
        "vertical" => (1080, 1920),
        "square" => (1080, 1080),
        _ => (1920, 1080),
    };
    // Sources, deduplicated by name in first-use order.
    let mut sources: Vec<Source> = Vec::new();
    fn index(sources: &mut Vec<Source>, notes: &mut Vec<String>, inputs: &Inputs, name: &str) -> Result<usize> {
        if let Some(i) = sources.iter().position(|s| s.name == name.trim()) {
            return Ok(i);
        }
        let (source, note) = inputs.source(name)?;
        notes.extend(note);
        sources.push(source);
        Ok(sources.len() - 1)
    }
    struct Moment {
        source: usize,
        with: Option<usize>,
        source_in: Tick,
        length: Tick,
        note: Value,
    }
    let partner = settings["second_source"].as_str().map(str::trim).filter(|s| !s.is_empty());
    let mut moments = Vec::new();
    let mut resolutions = Vec::new();
    for (k, row) in rows.iter().enumerate() {
        cancelled(flag)?;
        let label = format!("Moment {}", k + 1);
        let src_name = row["source"].as_str().filter(|s| !s.trim().is_empty()).ok_or_else(|| format!("{label}: source missing"))?;
        let source = index(&mut sources, &mut notes, &inputs, src_name)?;
        let (a, b) = if row.get("from").is_some() || row.get("to").is_some() {
            let range: MomentRange = serde_json::from_value(json!({"from":row["from"],"to":row["to"]})).map_err(|e| format!("{label}: {e}"))?;
            let cam = sources[source].cam.clone().ok_or_else(|| format!("{label}: quotes resolve only on analysed cameras"))?;
            let rate = sources[source].rate.unwrap_or(FrameRate::FPS_30);
            let scope = TimeRange::new(Tick::ZERO, sources[source].duration);
            let (resolved, report) = moment_ref::resolve_range(&inputs.words(&cam)?, scope, &range, rate, Tolerances::default())
                .map_err(|reports| format!("{label}: {}", reports.iter().map(moment_ref::describe_failure).collect::<Vec<_>>().join("; ")))?;
            resolutions.push(json!({"moment":k + 1,"report":report}));
            (resolved.start.seconds(), resolved.end().seconds())
        } else if row["in"].is_null()
            && row["out"].is_null()
            && sources[source].item.is_some_and(|i| inputs.session.project.sequence(assembly_project::ItemId(i)).is_some())
        {
            (0.0, sources[source].duration.seconds()) // a whole sequence, e.g. [teaser][episode]
        } else {
            (seconds(&row["in"], &format!("{label} in"))?, seconds(&row["out"], &format!("{label} out"))?)
        };
        // Cut on word edges (picked marks are rounded): an out inside a spoken word moves to that word's end, so the
        // soundbite keeps its last word whole; an in inside a word moves to its end too, since a word that started
        // before the in belongs to the sentence before (moments start just before their first line).
        let (mut a, mut b) = (a, b);
        if let Some(cam) = sources[source].cam.clone()
            && inputs.analysis.as_ref().is_some_and(|d| d.join("cam-transcripts").join(format!("{cam}.json")).is_file())
        {
            for w in inputs.words(&cam)? {
                let (ws, we) = (w.start.seconds(), w.end.seconds());
                if ws < a && a < we {
                    notes.push(format!("{label}: in moved to the end of \"{}\" ({we:.2} s)", w.text));
                    a = we;
                }
                if ws < b && b < we {
                    notes.push(format!("{label}: out moved to the end of \"{}\" ({we:.2} s)", w.text));
                    b = we.min(sources[source].duration.seconds());
                }
            }
        }
        if a >= b {
            return Err(format!("{label}: in must be before out"));
        }
        let with = match row["with"].as_str().or(partner).filter(|_| layout != "single") {
            Some(w) => Some(index(&mut sources, &mut notes, &inputs, w)?),
            None => None,
        };
        let src = &sources[source];
        let source_in = src.rate.map_or(Tick::from_seconds_f64(a), |r| r.snap_nearest(Tick::from_seconds_f64(a)));
        let length = Tick::from_seconds_f64(b - a);
        if source_in + length > src.duration {
            return Err(format!("{label}: out ({b:.3} s) is past the end of {} ({:.3} s)", src.name, src.duration.seconds()));
        }
        moments.push(Moment { source, with, source_in, length, note: row["note"].clone() });
    }
    if layout != "single" && moments.iter().any(|m| m.with.is_none()) {
        return Err("This layout shows two pictures; set the second source or a with per moment".into());
    }
    let rate = match paper_edit.and_then(|p| p["paper_edit"]["fps"].as_f64()) {
        Some(fps) => frame_rate(fps)?,
        None => moments.first().and_then(|m| sources[m.source].rate).unwrap_or(FrameRate::FPS_30),
    };
    let fd = rate.frame_duration();
    let frames = |t: Tick| if fd.0 > 0 { (t.0 + fd.0 / 2) / fd.0 } else { 0 };
    // Exceptions: speed and freeze per moment number.
    let mut speed = BTreeMap::new();
    for row in settings["speed"].as_array().into_iter().flatten() {
        let k = row["moment"].as_u64().filter(|k| (1..=moments.len() as u64).contains(k)).ok_or("A speed change names a moment that is not there")?;
        speed.insert(k as usize - 1, row["rate"].as_f64().filter(|r| r.is_finite() && (0.1..=10.0).contains(r)).ok_or("Speed rate must be 0.1 to 10")?);
    }
    let mut freeze: BTreeMap<(usize, bool), i64> = BTreeMap::new();
    for row in settings["freeze"].as_array().into_iter().flatten() {
        let k = row["moment"].as_u64().filter(|k| (1..=moments.len() as u64).contains(k)).ok_or("A freeze frame names a moment that is not there")?;
        let held = frames(Tick::from_seconds_f64(seconds(&row["seconds"], "Freeze length")?)).max(1);
        freeze.insert((k as usize - 1, row["edge"] == "start"), held);
    }
    // Transition into a moment, overriding the Transitions setting at that cut.
    let mut transition_into = BTreeMap::new();
    for row in settings["transition_into"].as_array().into_iter().flatten() {
        let k = row["moment"]
            .as_u64()
            .filter(|k| (2..=moments.len() as u64).contains(k))
            .ok_or("A transition names a moment that is not there or has no cut before it")?;
        let kind = row["transition"].as_str().filter(|t| TRANSITIONS.contains(t)).ok_or("Unknown transition")?;
        transition_into.insert(k as usize - 1, kind);
    }
    // Record lengths in sequence frames: main = source length / speed.
    let mut rec: Vec<i64> =
        moments.iter().enumerate().map(|(k, m)| ((frames(m.length) as f64) / speed.get(&k).copied().unwrap_or(1.0)).round().max(1.0) as i64).collect();
    let total = |rec: &[i64], upto: usize| -> i64 {
        (0..upto).map(|k| rec[k] + freeze.get(&(k, true)).copied().unwrap_or(0) + freeze.get(&(k, false)).copied().unwrap_or(0)).sum()
    };
    // Target length: keep moments in order while the total stays within the target plus 10 %; never split one.
    let mut keep = moments.len();
    if let Some(target) = settings["target_seconds"].as_f64().filter(|t| t.is_finite() && *t > 0.0) {
        let limit = frames(Tick::from_seconds_f64(target * 1.1));
        keep = (1..=moments.len()).take_while(|&k| k == 1 || total(&rec, k) <= limit).last().unwrap_or(1);
        if keep < moments.len() {
            notes.push(format!("Left out moments {}-{} to stay near the {target} s target", keep + 1, moments.len()));
        }
        let length = fd.seconds() * total(&rec, keep) as f64;
        if length < target * 0.9 {
            notes.push(format!("The moments add up to {length:.1} s, under the {target} s target"));
        }
    }
    moments.truncate(keep);
    rec.truncate(keep);
    // Music from Import media.
    let music = match settings["music"].as_str().map(str::trim).filter(|m| !m.is_empty()) {
        Some(m) if inputs.media.contains_key(m) => Some(index(&mut sources, &mut notes, &inputs, m)?),
        Some(m) => return Err(format!("Music \"{m}\" is not in the connected Import media result")),
        None => None,
    };
    // Cut on beats: snap each cut to the nearest beat tag on the music, within a second and half the moment.
    if settings["cut_on_beats"] == true {
        let beats = match (music, &inputs.analysis) {
            (Some(m), Some(dir)) => beat_frames(dir, &sources[m], rate)?,
            _ => Vec::new(),
        };
        if beats.is_empty() {
            notes.push("Cut on beats: no beat tags for the music, so cuts stay where the moments end".into());
        } else {
            let mut snapped = 0;
            for k in 0..rec.len() {
                let cut = total(&rec, k + 1);
                let window = rec[k].min(frames(Tick::from_units(1, 1)) * 2) / 2;
                let Some(beat) = beats.iter().copied().filter(|b| (b - cut).abs() <= window).min_by_key(|b| ((b - cut).abs(), *b)) else { continue };
                let new = rec[k] + beat - cut;
                let r = speed.get(&k).copied().unwrap_or(1.0);
                let source_len = Tick(((new * fd.0) as f64 * r).round() as i64);
                let m = &moments[k];
                if new >= 1 && m.source_in + source_len <= sources[m.source].duration && m.with.is_none_or(|w| m.source_in + source_len <= sources[w].duration)
                {
                    snapped += usize::from(new != rec[k]);
                    rec[k] = new;
                }
            }
            notes.push(format!("Cut on beats: moved {snapped} cut(s) onto the music's beats"));
        }
    }
    // Lay out segments.
    let mut lav_skip = false;
    let mut segments = Vec::new();
    let mut lav_tracks: BTreeSet<String> = BTreeSet::new();
    let mut at: i64 = 0;
    for (k, m) in moments.iter().enumerate() {
        let r = speed.get(&k).copied().unwrap_or(1.0);
        let before = freeze.get(&(k, true)).copied().unwrap_or(0);
        let after = freeze.get(&(k, false)).copied().unwrap_or(0);
        let start = at + before;
        let duration = rate.tick_of(rec[k]);
        let source_len = if r == 1.0 { duration } else { Tick((duration.0 as f64 * r).round() as i64) };
        let src = &sources[m.source];
        if source_len > src.duration || m.source_in + source_len > src.duration {
            return Err(format!("Moment {}: the speed change runs past the end of {}", k + 1, src.name));
        }
        for (held, on) in [(before, "start"), (after, "end")] {
            if held > 0 && src.size.is_none() {
                return Err(format!("Moment {}: freeze frames need picture", k + 1));
            }
            if rate.tick_of(held) > src.duration {
                return Err(format!("Moment {}: the freeze at the {on} is longer than {}", k + 1, src.name));
            }
        }
        let mut lavs = Vec::new();
        if let Some(cam) = &src.cam {
            let rows: Vec<_> = inputs.sync_rows.iter().filter(|row| &row.0 == cam).collect();
            if !rows.is_empty() && r != 1.0 {
                lav_skip = true;
            }
            for (_, mic, off) in rows.into_iter().filter(|_| r == 1.0) {
                let folder = inputs.folder.as_ref().ok_or("Footage folder missing")?;
                let path = folder.join(format!("{mic}.wav"));
                if !path.is_file() {
                    return Err(format!("The sync map lav {mic} is not in the footage folder"));
                }
                let path = path.to_string_lossy().into_owned();
                let opened = session.media.open_file(&path, session.services.as_ref()).map_err(|e| format!("{mic}: {e}"))?;
                let ldur = opened.info().duration.seconds();
                let src_s = m.source_in.seconds();
                let fps = rate.as_f64();
                let n = rec[k];
                let tx = transmitter(mic);
                let mut lo = (((off - src_s) * fps).ceil() as i64).max(0);
                let hi = (((off + ldur - src_s) * fps).floor() as i64).min(n);
                // Same transmitter, next file: no overlap with what this moment already placed.
                if let Some(prev) = lavs.iter().rfind(|l: &&Value| l["track"] == tx.as_str()) {
                    lo = lo.max(prev["end_frame"].as_i64().unwrap_or(0));
                }
                if hi > lo {
                    let lav_in = Tick::from_seconds_f64((src_s + lo as f64 / fps - off).max(0.0));
                    let lav_index = match sources.iter().position(|s| s.path.as_deref() == Some(path.as_str()) && s.size.is_none()) {
                        Some(i) => i,
                        None => {
                            sources.push(Source {
                                name: path.clone(),
                                path: Some(path.clone()),
                                item: None,
                                cam: None,
                                duration: opened.info().duration,
                                rate: None,
                                size: None,
                                audio: true,
                                transcript: None,
                            });
                            sources.len() - 1
                        }
                    };
                    lav_tracks.insert(tx.clone());
                    lavs.push(json!({"track":tx,"source":lav_index,"time":rate.tick_of(start + lo).0,"source_in":lav_in.0,"duration":rate.tick_of(hi - lo).0,"end_frame":hi}));
                }
            }
        }
        segments.push(json!({
            "moment":k + 1,"source":m.source,"with":m.with,"note":m.note,
            "time":rate.tick_of(start).0,"duration":duration.0,"source_in":m.source_in.0,"source_len":source_len.0,"speed":r,
            "freeze_start":rate.tick_of(before).0,"freeze_end":rate.tick_of(after).0,"lavs":lavs,"transition":transition_into.get(&k),
        }));
        at = start + rec[k] + after;
    }
    if lav_skip {
        notes.push("Lav audio is left out of moments with a speed change; the camera audio follows the speed".into());
    }
    let duration = rate.tick_of(at);
    let music = match music {
        Some(i) => {
            let length = sources[i].duration.min(duration);
            if length < duration {
                notes.push(format!("The music ({:.1} s) is shorter than the sequence ({:.1} s)", length.seconds(), duration.seconds()));
            }
            let gain = settings["music_gain_db"].as_f64().filter(|g| g.is_finite() && (-96.0..=15.0).contains(g)).unwrap_or(-18.0);
            json!({"source":i,"duration":length.0,"gain_db":gain})
        }
        None => Value::Null,
    };
    let sources_json: Vec<Value> = sources.iter().map(Source::json).collect();
    let lav_tracks: Vec<String> = lav_tracks.into_iter().collect();
    let mut proposal = json!({
        "kind":"assemble-sequence","binding":binding,"output_identity":identity,"name":name,
        "orientation":orientation,"layout":layout,"transitions":settings["transitions"].as_str().unwrap_or("cut"),
        "settings":{"width":frame.0,"height":frame.1,"fps":[rate.num,rate.den],"sample_rate":48000},
        "sources":sources_json,"segments":segments,"lav_tracks":lav_tracks,"music":music,"duration_ticks":duration.0,
        "resolutions":resolutions,"notes":notes,
    });
    proposal["frames"] =
        json!(sources.iter().map(|s| s.size.map(|size| [framing(layout, false, frame, size), framing(layout, true, frame, size)])).collect::<Vec<_>>());
    proposal["summary"] = json!(format!(
        "Create the editable sequence \"{name}\": {} moment{}, {:.1} s, {orientation}{}. Running this step again replaces it.",
        segments_len(&proposal),
        if segments_len(&proposal) == 1 { "" } else { "s" },
        duration.seconds(),
        if layout == "single" { String::new() } else { format!(", {} layout", layout.replace('_', " ")) }
    ));
    let mut candidate = crate::podcast_assistant::snapshot(session);
    candidate.path = session.path.clone();
    proposal["preview"] = apply(&mut candidate, &proposal, flag)?;
    Ok(proposal)
}
fn segments_len(proposal: &Value) -> usize {
    proposal["segments"].as_array().map_or(0, Vec::len)
}

/// The dialogue track a lav file lands on: its transmitter for recorder files named "TX01_0003" (one transmitter's
/// files follow each other on one track), else the whole file name (a person's own recording, e.g. a remote guest's
/// local audio file, is that person's track).
fn transmitter(mic: &str) -> String {
    let first = mic.split('_').next().unwrap_or(mic);
    let letters = first.trim_end_matches(|ch: char| ch.is_ascii_digit());
    let recorder = mic.contains('_') && letters.len() < first.len() && (1..=4).contains(&letters.len()) && letters.chars().all(|ch| ch.is_ascii_alphabetic());
    if recorder { first.to_owned() } else { mic.to_owned() }
}

/// Beat tags (`{clip,start,end,kind:"beat",...}` lines in `<analysis>/tags/beats/*.jsonl`) on the music, as sequence
/// frames from the sequence start (the music starts at 0 from its own start).
fn beat_frames(analysis: &Path, music: &Source, rate: FrameRate) -> Result<Vec<i64>> {
    let dir = analysis.join("tags").join("beats");
    let Ok(entries) = std::fs::read_dir(&dir) else { return Ok(Vec::new()) };
    let mut files: Vec<PathBuf> = entries.filter_map(|e| Some(e.ok()?.path())).filter(|p| p.extension().is_some_and(|x| x == "jsonl")).collect();
    files.sort();
    let want: BTreeSet<String> = [Some(music.name.clone()), music.path.as_deref().map(stem), music.path.clone()].into_iter().flatten().collect();
    let mut beats = BTreeSet::new();
    for file in files {
        for line in read_text(&file)?.lines() {
            let Ok(tag) = serde_json::from_str::<Value>(line) else { continue };
            let clip = tag["clip"].as_str().unwrap_or("");
            if tag["kind"] == "beat"
                && (want.contains(clip) || want.contains(&stem(clip)))
                && let Some(t) = tag["start"].as_f64().filter(|t| t.is_finite() && *t >= 0.0)
            {
                beats.insert(rate.frame_at(rate.snap_nearest(Tick::from_seconds_f64(t))));
            }
        }
    }
    Ok(beats.into_iter().collect())
}

fn patch(s: &mut Session, seq: ItemId, video: Option<TrackId>, audio: Option<TrackId>) {
    s.state
        .targeting
        .insert(seq, Targeting { targeted: video.into_iter().chain(audio).collect(), video_dest: video, audio_dest: audio, audio_channel_dests: Vec::new() });
}
fn run(s: &mut Session, id: &str, args: Value) -> Result<Value> {
    s.execute(id, args).map_err(|e| format!("{id}: {e}"))
}
fn place(s: &mut Session, item: ItemId, time: Tick, source_in: Tick, duration: Tick) -> Result<Vec<u64>> {
    let placed = run(s, "timeline.place", json!({"item":item.0,"time":time.0,"sourceIn":source_in.0,"duration":duration.0,"insert":false}))?;
    let clips: Vec<u64> = placed["clips"].as_array().into_iter().flatten().filter_map(Value::as_u64).collect();
    if clips.is_empty() {
        return Err("A moment placed no clip".into());
    }
    Ok(clips)
}
fn video_clip(s: &Session, clips: &[u64]) -> Option<u64> {
    let q = s.active_sequence()?;
    clips.iter().copied().find(|c| q.video_tracks.iter().any(|t| t.items.iter().any(|i| i.id.0 == *c)))
}
fn frame_it(s: &mut Session, clip: u64, framing: &Value) -> Result<()> {
    let crop: Vec<f64> = framing["crop"].as_array().into_iter().flatten().filter_map(Value::as_f64).collect();
    if crop.iter().any(|c| *c > 0.0) {
        run(s, "effects.apply", json!({"clips":[clip],"effect":"crop"}))?;
        for (param, value) in ["left", "top", "right", "bottom"].iter().zip(crop) {
            run(s, "effects.setParam", json!({"clip":clip,"effect":"crop","param":param,"value":value}))?;
        }
    }
    run(s, "effects.setParam", json!({"clip":clip,"effect":"motion","param":"scale","value":framing["scale"]}))?;
    run(s, "effects.setParam", json!({"clip":clip,"effect":"motion","param":"position","value":framing["position"]}))?;
    Ok(())
}
fn tick(value: &Value) -> Result<Tick> {
    value.as_i64().filter(|t| *t >= 0).map(Tick).ok_or_else(|| "Assembly time missing".into())
}

/// Apply inside the isolated candidate session (the runtime publishes it as one undo): build the new sequence with
/// editor actions, then remove the sequence a previous run of this step made.
pub fn apply(c: &mut Session, proposal: &Value, flag: &AtomicBool) -> Result<Value> {
    cancelled(flag)?;
    if proposal["kind"] != "assemble-sequence" {
        return Err("Expected an assemble-sequence proposal".into());
    }
    if proposal["binding"]["project_path"].as_str().is_none() || proposal["binding"]["project_path"].as_str() != c.path.as_deref() {
        return Err("This sequence was planned for another project".into());
    }
    let identity = proposal["output_identity"]
        .as_str()
        .filter(|i| i.len() == 64 && i.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or("Assembly output identity missing")?
        .to_owned();
    let name = proposal["name"].as_str().filter(|n| !n.trim().is_empty() && n.len() <= 240).ok_or("Sequence name missing")?.to_owned();
    let segments = proposal["segments"].as_array().filter(|s| (1..=MAX_MOMENTS).contains(&s.len())).ok_or("The assembly has no moments")?;
    let sources = proposal["sources"].as_array().ok_or("Assembly sources missing")?;
    let lav_tracks: Vec<String> = proposal["lav_tracks"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
    let two = segments.iter().any(|s| s["with"].is_u64());
    let has_music = proposal["music"].is_object();
    let mut settings = SequenceSettings::default();
    let fps = &proposal["settings"]["fps"];
    settings.width = proposal["settings"]["width"].as_u64().and_then(|w| u32::try_from(w).ok()).ok_or("Sequence width missing")?;
    settings.height = proposal["settings"]["height"].as_u64().and_then(|h| u32::try_from(h).ok()).ok_or("Sequence height missing")?;
    settings.frame_rate = FrameRate { num: fps[0].as_i64().ok_or("Frame rate missing")?, den: fps[1].as_i64().ok_or("Frame rate missing")? };
    settings.sample_rate = 48000;
    if settings.frame_rate.num <= 0 || settings.frame_rate.den <= 0 || settings.frame_rate.frame_duration() <= Tick::ZERO {
        return Err("Invalid sequence frame rate".into());
    }
    let rate = settings.frame_rate;
    let previous: BTreeSet<ItemId> = c.project.sequences().filter(|q| q.metadata.get(IDENTITY).is_some_and(|v| v == &identity)).map(|q| q.id).collect();
    let (videos, audios) = (1 + usize::from(two), 1 + lav_tracks.len() + usize::from(has_music));
    let seq = c
        .edit("Create assembled sequence", |project, state| {
            let id = project.new_sequence(&name, settings, videos, audios, None);
            project.item_mut(id).ok_or(crate::EngineError::NoSequence)?.metadata.insert(IDENTITY.into(), identity.clone());
            let q = project.sequence_mut(id).ok_or(crate::EngineError::NoSequence)?;
            for (track, tx) in q.audio_tracks.iter_mut().skip(1).zip(&lav_tracks) {
                track.name = tx.clone();
            }
            // Role names: with lavs the cameras' own sound is only a guide track (turned off where a lav plays).
            for (track, name) in q.video_tracks.iter_mut().zip(["Picture", "Second picture"]) {
                track.name = name.into();
            }
            if let Some(track) = q.audio_tracks.first_mut() {
                track.name = if lav_tracks.is_empty() { "Sound" } else { "Camera sound" }.into();
            }
            if has_music && let Some(track) = q.audio_tracks.last_mut() {
                track.name = "Music".into();
            }
            project.last_active_sequence = Some(id);
            state.active_sequence = Some(id);
            state.open_sequences.push(id);
            state.playheads.insert(id, Tick::ZERO);
            state.selection.clear();
            Ok(id)
        })
        .map_err(|e| e.to_string())?;
    let q = c.project.sequence(seq).ok_or("New sequence missing")?;
    let (v1, v2) = (q.video_tracks.first().map(|t| t.id).ok_or("Picture track missing")?, q.video_tracks.get(1).map(|t| t.id));
    let a1 = q.audio_tracks.first().map(|t| t.id).ok_or("Sound track missing")?;
    let lav_ids: BTreeMap<String, TrackId> = lav_tracks.iter().cloned().zip(q.audio_tracks.iter().skip(1).map(|t| t.id)).collect();
    let music_track = if has_music { q.audio_tracks.last().map(|t| t.id) } else { None };
    // Project items per source: the planned item, else one already holding the file, else a streamed import.
    let mut items: Vec<ItemId> = Vec::new();
    for source in sources {
        cancelled(flag)?;
        let planned = source["item"].as_u64().map(ItemId).filter(|id| c.project.item(*id).is_some_and(|i| i.as_media().is_some() || i.as_sequence().is_some()));
        let item = match (planned, source["path"].as_str()) {
            (Some(id), _) => id,
            (None, Some(path)) => {
                let existing = c.project.items.values().find(|i| i.as_media().is_some_and(|m| matches!(&m.media, MediaRef::File { path: p } if p == path)));
                match existing {
                    Some(item) => item.id,
                    None => crate::commands::import_streamed(c, path, None).map_err(|e| format!("{path}: {e}"))?,
                }
            }
            (None, None) => return Err(format!("{}: the source item is gone", source["name"].as_str().unwrap_or("source"))),
        };
        if Some(c.project.item(item).ok_or("Source item missing")?.duration().0) != source["duration"].as_i64() {
            return Err(format!("{}: the media changed after review; run Assemble sequence again", source["name"].as_str().unwrap_or("source")));
        }
        items.push(item);
    }
    // Words for captions and word steps: the footage log's camera transcript on items that have none.
    let mut heard = Vec::new();
    for (source, item) in sources.iter().zip(&items) {
        if let Some(path) = source["transcript"].as_str()
            && !c.project.transcripts.contains_key(item)
            && !heard.iter().any(|(i, _)| i == item)
        {
            let speaker = source["name"].as_str().unwrap_or("Camera");
            heard.push((*item, std::sync::Arc::new(super::graph_multicam::analysis_transcript(Path::new(path), speaker)?)));
        }
    }
    if !heard.is_empty() {
        c.edit("Attach camera transcripts", move |project, _| {
            project.transcripts.extend(heard);
            Ok(())
        })
        .map_err(|e| e.to_string())?;
    }
    // A sequence source goes in nested (one clip), whatever the sequences-as-clips toggle says.
    let as_clips = std::mem::replace(&mut c.state.sequences_as_clips, false);
    let item_of = |i: &Value| -> Result<ItemId> { i.as_u64().and_then(|i| items.get(i as usize).copied()).ok_or_else(|| "Assembly source missing".into()) };
    let frames = &proposal["frames"];
    let mut notes: Vec<Value> = proposal["notes"].as_array().cloned().unwrap_or_default();
    let mut cut_clips: Vec<(Option<u64>, Option<u64>)> = Vec::new();
    for segment in segments {
        cancelled(flag)?;
        let (time, duration, source_in, source_len) =
            (tick(&segment["time"])?, tick(&segment["duration"])?, tick(&segment["source_in"])?, tick(&segment["source_len"])?);
        let src = segment["source"].as_u64().ok_or("Assembly source missing")? as usize;
        let item = item_of(&segment["source"])?;
        let picture = sources.get(src).is_some_and(|s| s["video"] == true);
        let sound = sources.get(src).is_some_and(|s| s["audio"] == true);
        // Picture layers: the moment's own source, then the second source of a two-picture layout.
        let mut layers: Vec<(ItemId, TrackId, bool, usize)> = Vec::new();
        if picture {
            layers.push((item, v1, false, src));
        }
        if let (Some(w), Some(track)) = (segment["with"].as_u64(), v2) {
            layers.push((item_of(&segment["with"])?, track, true, w as usize));
        }
        let speed = segment["speed"].as_f64().unwrap_or(1.0);
        let (fs, fe) = (tick(&segment["freeze_start"])?, tick(&segment["freeze_end"])?);
        let mut first_video = None;
        let mut first_audio = None;
        let mut camera_sound: Vec<u64> = Vec::new();
        for (k, (layer_item, track, second, source)) in layers.iter().enumerate() {
            let audio = (k == 0 && sound).then_some(a1);
            patch(c, seq, Some(*track), audio);
            let clips = place(c, *layer_item, time, source_in, source_len)?;
            if speed != 1.0 {
                run(c, "clip.speedDuration", json!({"clips":clips,"speed":speed * 100.0,"duration":duration.0}))?;
            }
            let clip = video_clip(c, &clips).ok_or("A moment placed no picture")?;
            if k == 0 {
                camera_sound.extend(clips.iter().copied().filter(|id| *id != clip));
            }
            if k == 0 {
                first_audio = clips.iter().copied().find(|id| Some(*id) != Some(clip));
            }
            let framing = &frames[*source][usize::from(*second)];
            if framing.is_object() {
                frame_it(c, clip, framing)?;
            }
            // Freeze frames: a held picture before or after the moment on the same track.
            for (held, at, frame) in [(fs, time - fs, source_in), (fe, time + duration, source_in + source_len - rate.frame_duration())] {
                if held <= Tick::ZERO {
                    continue;
                }
                patch(c, seq, Some(*track), None);
                let media = c.project.item(*layer_item).ok_or("Source item missing")?.duration();
                let start = Tick(frame.0.min(media.0.saturating_sub(held.0)).max(0));
                let hold = place(c, *layer_item, at, start, held)?;
                let hold = video_clip(c, &hold).ok_or("Freeze frame placed no picture")?;
                run(c, "clip.frameHoldOptions", json!({"clips":[hold],"holdOn":"sourceTimecode","time":frame.0.max(0)}))?;
                if framing.is_object() {
                    frame_it(c, hold, framing)?;
                }
                if k == 0 && at < time {
                    first_video = Some(hold);
                }
            }
            if k == 0 && first_video.is_none() {
                first_video = Some(clip);
            }
        }
        if !picture && sound {
            patch(c, seq, None, Some(a1));
            let clips = place(c, item, time, source_in, source_len)?;
            if speed != 1.0 {
                run(c, "clip.speedDuration", json!({"clips":clips,"speed":speed * 100.0,"duration":duration.0}))?;
            }
            first_audio = clips.first().copied();
        }
        // A sequence source keeps its captions: its caption tracks' cues under this moment come along, shifted to
        // where it plays (a nested sequence's own captions are not drawn through the clip).
        if speed == 1.0
            && let Some(nested) = c.project.sequence(item).filter(|q| !q.caption_tracks.is_empty()).cloned()
        {
            let source_name = c.project.item(item).map(|i| i.name.clone()).unwrap_or_default();
            let (from, to) = (source_in, source_in + source_len);
            c.edit_sequence("Captions of the sequence source", |q, ctx, _| {
                for track in &nested.caption_tracks {
                    let cues: Vec<assembly_project::Caption> = track
                        .captions
                        .iter()
                        .filter(|cue| cue.start >= from && cue.start < to)
                        .map(|cue| {
                            let mut cue = cue.clone();
                            cue.id = assembly_project::ClipId(ctx.alloc());
                            cue.duration = cue.duration.min(to - cue.start);
                            cue.start = time + (cue.start - from);
                            cue
                        })
                        .collect();
                    if cues.is_empty() {
                        continue;
                    }
                    // Cues keep their track's style: a teaser's dramatic captions and an episode's bottom line never share
                    // one track (one style draws them all). A same-named track in another style is named for its source.
                    let at = match q.caption_tracks.iter().position(|t| t.name == track.name && t.style == track.style) {
                        Some(k) => k,
                        None => {
                            let mut copy = track.clone();
                            copy.id = TrackId(ctx.alloc());
                            copy.captions.clear();
                            if q.caption_tracks.iter().any(|t| t.name == track.name) {
                                copy.name = format!("{} ({})", track.name, source_name);
                            }
                            q.caption_tracks.push(copy);
                            q.caption_tracks.len() - 1
                        }
                    };
                    if let Some(t) = q.caption_tracks.get_mut(at) {
                        t.captions.extend(cues);
                        t.captions.sort_by_key(|cue| cue.start);
                    }
                }
                Ok(())
            })
            .map_err(|e| e.to_string())?;
        }
        let lavs = segment["lavs"].as_array().cloned().unwrap_or_default();
        let mut lav_words = true;
        for lav in &lavs {
            lav_words &= c.project.transcripts.contains_key(&item_of(&lav["source"])?);
            let track = lav["track"].as_str().and_then(|t| lav_ids.get(t)).copied().ok_or("Lav track missing")?;
            patch(c, seq, None, Some(track));
            place(c, item_of(&lav["source"])?, tick(&lav["time"])?, tick(&lav["source_in"])?, tick(&lav["duration"])?)?;
        }
        // The lavs carry the dialogue: the camera's own sound is turned off (kept, never deleted), so it is not heard
        // twice and its words are not read twice. Kept on when it has words and a lav has none (captions need them).
        let camera_words = c.project.transcripts.contains_key(&item);
        if !lavs.is_empty() && !camera_sound.is_empty() && (lav_words || !camera_words) {
            run(c, "timeline.select", json!({"clips":camera_sound,"linked":false}))?;
            run(c, "clip.enable", json!({"clips":camera_sound,"linked":false}))?;
        }
        cut_clips.push((first_video, if fs > Tick::ZERO { None } else { first_audio }));
    }
    if let (Some(music), Some(track)) = (proposal["music"].as_object(), music_track) {
        patch(c, seq, None, Some(track));
        place(c, item_of(&music["source"])?, Tick::ZERO, Tick::ZERO, tick(&music["duration"])?)?;
        run(c, "timeline.setTrack", json!({"track":track.0,"volumeDb":music["gain_db"]}))?;
    }
    c.state.sequences_as_clips = as_clips;
    let built = c.project.sequence(seq).ok_or("Assembled sequence missing")?.duration();
    if Some(built.0) != proposal["duration_ticks"].as_i64() {
        return Err(format!(
            "The built sequence is {:.3} s, the plan said {:.3} s",
            built.seconds(),
            Tick(proposal["duration_ticks"].as_i64().unwrap_or(0)).seconds()
        ));
    }
    // Transitions on every cut after the first moment (a moment's own transition wins). A cut without media handles
    // keeps the hard cut and a note.
    let default = proposal["transitions"].as_str().unwrap_or("cut");
    let mut missed = 0;
    for (segment, (video_clip, audio_clip)) in segments.iter().zip(&cut_clips).skip(1) {
        let Some((video, audio)) = transition_effects(segment["transition"].as_str().unwrap_or(default)) else { continue };
        for (clip, command, effect) in [(video_clip, "sequence.applyVideoTransition", video), (audio_clip, "sequence.applyAudioTransition", audio)] {
            if let Some(clip) = clip
                && c.execute(command, json!({"clip":clip,"edge":"in","effect":effect,"frames":TRANSITION_FRAMES})).is_err()
            {
                missed += 1;
            }
        }
    }
    if missed > 0 {
        notes.push(json!(format!("{missed} transition(s) kept a hard cut: the media has no room past the cut")));
    }
    // Replace what an earlier run of this step made; manual sequences stay.
    let replaced: Vec<u64> = previous.iter().map(|id| id.0).collect();
    c.edit("Replace previous assembled sequence", |project, state| {
        for id in &previous {
            project.items.remove(id);
            project.root.remove_item(*id);
        }
        state.open_sequences.retain(|id| !previous.contains(id));
        state.active_sequence = Some(seq);
        project.last_active_sequence = Some(seq);
        Ok(())
    })
    .map_err(|e| e.to_string())?;
    c.fix_state();
    cancelled(flag)?;
    Ok(json!({
        "operation":"assemble-sequence","sequence":seq.0,"name":name,"output_identity":identity,"duration_ticks":built.0,
        "duration_seconds":built.seconds(),"moments":segments.len(),"replaced_sequences":replaced,"notes":notes,
    }))
}

#[cfg(test)]
mod transmitter_tests {
    #[test]
    fn recorder_files_share_a_transmitter_and_own_recordings_keep_their_name() {
        assert_eq!(super::transmitter("TX01_0003"), "TX01");
        assert_eq!(super::transmitter("TX01_lav"), "TX01");
        let own = "show_138_guest-webcam-00h_00m_00s_639ms-recorder";
        assert_eq!(super::transmitter(own), own, "not one \"SHOW\" track for both people");
        assert_eq!(super::transmitter("Guest"), "Guest");
    }
}
