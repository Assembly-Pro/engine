//! Proxies and ingest (Clip ▸ Proxy ▸ Create / Attach / Reconnect Full Resolution, Toggle Proxies,
//! Project Settings ▸ Ingest Settings).
//!
//! - **Create.** A background job transcodes each clip with our own encoders (ProRes 422 Proxy /
//!   LT or H.264 at ¼ or ½ size, audio included) and attaches the results when it finishes
//!   ([`poll`] applies finished jobs; the frontend calls it every frame through
//!   `Session::poll_persistence`).
//! - **Attach.** A proxy must have the original's duration (±1 frame), frame rate, and audio
//!   presence; its frame size and aspect may differ.
//! - **Toggle.** `media.toggleProxies` flips Preferences ▸ Media ▸ Enable proxies; the media pool
//!   then hands proxies to monitors and playback. Export always uses full resolution.
//! - **Ingest.** With ingest enabled, `file.import` copies (verified by fingerprint), transcodes
//!   and/or creates proxies.

use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use assembly_export::{ExportSettings, Format, Progress, Report};
use assembly_media::{MediaKind, SharedSource};
use assembly_project::{IngestAction, ItemId, ItemKind, MediaClip, MediaRef, Project, SequenceSettings, TrackKind};
use assembly_time::{Tick, TimeRange};
use serde::Serialize;
use serde_json::{Value, json};

use crate::commands::{CommandSpec, always, bad, bool_p, str_p, u64_p};
use crate::{EngineError, Result, Session};

/// A proxy / transcode preset.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Preset {
    pub id: &'static str,
    pub label: &'static str,
    #[serde(skip)]
    pub format: Format,
    /// Frame size relative to the original.
    pub scale: f32,
    /// ProRes flavour (`proxy`, `lt`, `hq`) or DNxHR profile (`lb`, `sq`, `hq`).
    pub profile: &'static str,
    pub extension: &'static str,
    /// Offered for proxies (else only for transcodes).
    pub proxy: bool,
    /// Burn a "Proxy" watermark into the picture (Create Proxies ▸ Add proxy watermark).
    pub watermark: bool,
    /// Encode through the OS hardware encoder when there is one (smart import: a proxy made for
    /// this machine). Create Proxies keeps our own encoders, so its proxies are the same file on
    /// every machine.
    #[serde(skip)]
    pub hardware: bool,
}

pub const PRESETS: &[Preset] = &[
    Preset {
        id: "prores_proxy_quarter",
        label: "ProRes 422 Proxy, ¼ size",
        format: Format::ProRes,
        scale: 0.25,
        profile: "proxy",
        extension: "mov",
        proxy: true,
        watermark: false,
        hardware: false,
    },
    Preset {
        id: "prores_proxy_half",
        label: "ProRes 422 Proxy, ½ size",
        format: Format::ProRes,
        scale: 0.5,
        profile: "proxy",
        extension: "mov",
        proxy: true,
        watermark: false,
        hardware: false,
    },
    Preset {
        id: "prores_lt_half",
        label: "ProRes 422 LT, ½ size",
        format: Format::ProRes,
        scale: 0.5,
        profile: "lt",
        extension: "mov",
        proxy: true,
        watermark: false,
        hardware: false,
    },
    Preset {
        id: "dnxhr_lb_quarter",
        label: "DNxHR LB, ¼ size",
        format: Format::DnxHr,
        scale: 0.25,
        profile: "lb",
        extension: "mov",
        proxy: true,
        watermark: false,
        hardware: false,
    },
    Preset {
        id: "dnxhr_lb_half",
        label: "DNxHR LB, ½ size",
        format: Format::DnxHr,
        scale: 0.5,
        profile: "lb",
        extension: "mov",
        proxy: true,
        watermark: false,
        hardware: false,
    },
    Preset {
        id: "h264_quarter",
        label: "H.264, ¼ size",
        format: Format::H264,
        scale: 0.25,
        profile: "",
        extension: "mp4",
        proxy: true,
        watermark: false,
        hardware: false,
    },
    Preset {
        id: "h264_half",
        label: "H.264, ½ size",
        format: Format::H264,
        scale: 0.5,
        profile: "",
        extension: "mp4",
        proxy: true,
        watermark: false,
        hardware: false,
    },
    Preset {
        id: "prores_lt",
        label: "ProRes 422 LT (full size)",
        format: Format::ProRes,
        scale: 1.0,
        profile: "lt",
        extension: "mov",
        proxy: false,
        watermark: false,
        hardware: false,
    },
    Preset {
        id: "prores_hq",
        label: "ProRes 422 HQ (full size)",
        format: Format::ProRes,
        scale: 1.0,
        profile: "hq",
        extension: "mov",
        proxy: false,
        watermark: false,
        hardware: false,
    },
    Preset {
        id: "h264",
        label: "H.264 (full size)",
        format: Format::H264,
        scale: 1.0,
        profile: "",
        extension: "mp4",
        proxy: false,
        watermark: false,
        hardware: false,
    },
];

pub const DEFAULT_PROXY_PRESET: &str = "prores_proxy_quarter";
pub const DEFAULT_TRANSCODE_PRESET: &str = "prores_lt";

pub fn preset(id: &str) -> Option<&'static Preset> {
    PRESETS.iter().find(|p| p.id == id)
}

/// What to do with a finished job's outputs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnDone {
    /// Attach outputs as proxies.
    AttachProxies,
    /// Smart import: attach outputs as proxies and turn proxies on.
    AttachAndUseProxies,
    /// Point the clips at the outputs (ingest transcode).
    ReplaceMedia,
    /// Nothing (the job's own result is the product, e.g. Project Manager).
    Nothing,
}

/// A media job whose outputs still have to be applied to the project.
pub struct PendingJob {
    pub job: u64,
    pub on_done: OnDone,
    /// (item, output path) for each finished output.
    pub outputs: Arc<Mutex<Vec<(ItemId, String)>>>,
    /// The items the job works on (the Project panel shows its progress on them).
    pub items: Vec<ItemId>,
}

/// Transcode `range` (whole media when None) of one media clip to `out` with `preset`, blocking.
/// `progress.total` is the caller's; this adds one per frame to `progress.done`.
pub fn transcode(
    clip: &MediaClip,
    name: &str,
    src: SharedSource,
    range: Option<TimeRange>,
    out: &str,
    preset: &Preset,
    progress: &Progress,
) -> std::result::Result<Report, String> {
    let info = &clip.info;
    let rate = clip.frame_rate();
    let mut st = SequenceSettings::default();
    if let Some(v) = &info.video {
        st.width = v.width;
        st.height = v.height;
    }
    st.frame_rate = rate;
    st.sample_rate = info.audio.as_ref().map_or(48_000, |a| a.sample_rate.max(8000));
    let mut p = Project::new("transcode");
    let mut c = clip.clone();
    c.offline = false;
    c.proxy = None;
    let item = p.add_item(name, assembly_project::Label::Iris, ItemKind::Media(c), None);
    let has_v = info.video.is_some();
    let has_a = info.audio.is_some();
    let seq = p.new_sequence("transcode", st, usize::from(has_v), usize::from(has_a), None);
    let range = range.unwrap_or(TimeRange { start: Tick::ZERO, duration: info.duration });
    let mut placed = Vec::new();
    if has_v && let Some(ti) = p.make_track_item(item, TrackKind::Video, Tick::ZERO, range, rate) {
        placed.push((TrackKind::Video, ti));
    }
    if has_a && let Some(ti) = p.make_track_item(item, TrackKind::Audio, Tick::ZERO, range, rate) {
        placed.push((TrackKind::Audio, ti));
    }
    let q = p.sequence_mut(seq).ok_or("no sequence")?;
    for (k, ti) in placed {
        let t = if k == TrackKind::Video { &mut q.video_tracks[0] } else { &mut q.audio_tracks[0] };
        t.items.push(ti);
    }
    let format = if has_v { preset.format } else { Format::Wav };
    let mut settings = ExportSettings {
        format,
        path: out.to_string(),
        scale: preset.scale,
        include_audio: has_a,
        quality: 85,
        bitrate_kbps: ((info.video.as_ref().map_or(1920 * 1080, |v| v.width * v.height) as f64 * (preset.scale * preset.scale) as f64) / 200.0).max(800.0)
            as u32,
        part_of_batch: true,
        prores_profile: preset.profile.to_string(),
        dnx_profile: preset.profile.to_string(),
        // our encoders unless the preset says otherwise: a proxy is the same file on every machine
        hardware_encoding: preset.hardware,
        ..Default::default()
    };
    if preset.watermark && has_v {
        settings.effects.name_overlay =
            assembly_export::TextOverlay { enabled: true, text: "Proxy".into(), size_percent: 8.0, opacity: 60.0, ..Default::default() };
    }
    let project = Arc::new(p);
    let provider = move |id: ItemId| (id == item).then(|| src.clone());
    assembly_export::export(&project, seq, &settings, &provider, progress).map_err(|e| e.to_string())
}

/// Frames a transcode of `clip` will write (for progress totals).
pub fn frame_count(clip: &MediaClip, range: Option<TimeRange>) -> u64 {
    let rate = clip.frame_rate();
    let d = range.map_or(clip.info.duration, |r| r.duration);
    if clip.info.video.is_none() { 1 } else { rate.frame_at(d).max(1) as u64 }
}

/// `<dir>/<stem><suffix>.<ext>`, numbered when the name is taken.
pub fn unique_path(dir: &Path, stem: &str, suffix: &str, ext: &str, taken: &[String]) -> PathBuf {
    let mut n = 1;
    loop {
        let name = if n == 1 { format!("{stem}{suffix}.{ext}") } else { format!("{stem}{suffix} {n}.{ext}") };
        let p = dir.join(name);
        // A dangling link still occupies the name and may redirect a later copy.
        if std::fs::symlink_metadata(&p).is_err() && !taken.contains(&p.to_string_lossy().into_owned()) {
            return p;
        }
        n += 1;
    }
}

fn media_path(p: &Project, item: ItemId) -> Option<(MediaClip, String, String)> {
    let it = p.item(item)?;
    let m = it.as_media()?;
    match &m.media {
        MediaRef::File { path } => Some((m.clone(), path.clone(), it.name.clone())),
        MediaRef::Generator(_) => None,
    }
}

fn items_param(s: &Session, p: &Value) -> Vec<ItemId> {
    match p.get("items").and_then(Value::as_array) {
        Some(a) => a.iter().filter_map(Value::as_u64).map(ItemId).collect(),
        None => u64_p(p, "item").map(|i| vec![ItemId(i)]).unwrap_or_else(|| s.state.project_selection.clone()),
    }
}

/// Start a background transcode job over `work` (item, output path, preset). Returns the job id.
pub fn start_job(s: &mut Session, label: String, work: Vec<(ItemId, String, Preset)>, on_done: OnDone, wait: bool) -> Result<u64> {
    start_checked_job(s, label, work.into_iter().map(|(i, o, p)| (i, o, p, false)).collect(), on_done, wait)
}

/// [`start_job`] where each task may first check playback ([`probe_playback`]): a clip that
/// plays smoothly is skipped (smart import, Auto).
pub fn start_checked_job(s: &mut Session, label: String, work: Vec<(ItemId, String, Preset, bool)>, on_done: OnDone, wait: bool) -> Result<u64> {
    let mut tasks = Vec::new();
    let mut total = 0;
    let items: Vec<ItemId> = work.iter().map(|w| w.0).collect();
    for (item, out, pr, check) in work {
        let (clip, _, name) = media_path(&s.project, item).ok_or_else(|| bad("media.createProxies", format!("item {} is not file media", item.0)))?;
        let src = s.media.full_res_source(&s.project, item, &*s.services).ok_or_else(|| EngineError::Other(format!("{name}: no source")))?;
        if s.media.offline_status(item).is_some() {
            return Err(EngineError::Other(format!("{name} is offline; link it first")));
        }
        // a decoder of the job's own: on the shared source the check and the transcode fought
        // playback for one decoder (seeking it back and forth), which also slowed the check
        // into asking for proxies the machine doesn't need (docs/perf-lanes/bimodal.md)
        let src = s.media.private_full_res_source(&s.project, item, &*s.services).unwrap_or(src);
        total += frame_count(&clip, None);
        tasks.push((item, clip, name, src, out, pr, check));
    }
    let id = s.jobs.iter().map(|j| j.id).max().unwrap_or(0) + 1;
    let job = crate::Job { id, label, progress: Default::default(), result: Default::default() };
    job.progress.total.store(total, std::sync::atomic::Ordering::Relaxed);
    let outputs: Arc<Mutex<Vec<(ItemId, String)>>> = Arc::default();
    let (prog, res, outs) = (job.progress.clone(), job.result.clone(), outputs.clone());
    let run = move || {
        let t0 = std::time::Instant::now();
        let mut bytes = 0;
        let mut err = None;
        let mut notes = Vec::new();
        let n = tasks.len();
        for (k, (item, clip, name, src, out, pr, check)) in tasks.into_iter().enumerate() {
            if prog.cancel.load(std::sync::atomic::Ordering::Relaxed) {
                err = Some("cancelled".to_string());
                break;
            }
            if check {
                *prog.status.lock().unwrap_or_else(|e| e.into_inner()) = format!("Checking playback: {name} ({} of {n})", k + 1);
                match probe_playback(&src) {
                    Ok(p) if p.smooth => {
                        notes.push(format!("{name} plays smoothly ({:.0} fps decode for {:.0} fps)", p.decode_fps, p.media_fps));
                        prog.done.fetch_add(frame_count(&clip, None), std::sync::atomic::Ordering::Relaxed);
                        continue;
                    }
                    Ok(p) => notes.push(format!("{name} needs a proxy ({:.0} fps decode for {:.0} fps)", p.decode_fps, p.media_fps)),
                    // a clip that can't even be checked gets its proxy (the transcode reports real errors)
                    Err(e) => notes.push(format!("{name}: playback check failed ({e})")),
                }
            }
            *prog.status.lock().unwrap_or_else(|e| e.into_inner()) = format!("{name} ({} of {n})", k + 1);
            if let Some(d) = Path::new(&out).parent() {
                let _ = std::fs::create_dir_all(d);
            }
            match transcode(&clip, &name, src, None, &out, &pr, &prog) {
                Ok(r) => {
                    bytes += r.bytes;
                    outs.lock().unwrap_or_else(|e| e.into_inner()).push((item, out));
                }
                Err(e) => {
                    err = Some(format!("{name}: {e}"));
                    break;
                }
            }
        }
        let secs = t0.elapsed().as_secs_f64();
        let frames = prog.done.load(std::sync::atomic::Ordering::Relaxed);
        let r = match err {
            Some(e) => {
                *prog.error.lock().unwrap_or_else(|x| x.into_inner()) = Some(e.clone());
                Err(e)
            }
            None => Ok(Report {
                renderer: String::new(),
                decode_ahead: None,
                path: String::new(),
                frames,
                seconds: secs,
                bytes,
                render_fps: frames as f64 / secs.max(1e-6),
                extra_files: Vec::new(),
            }),
        };
        *prog.status.lock().unwrap_or_else(|e| e.into_inner()) = match &r {
            Ok(_) if notes.is_empty() => format!("Done in {secs:.1}s"),
            Ok(_) => format!("{}. Done in {secs:.1}s", notes.join("; ")),
            Err(e) => e.clone(),
        };
        prog.finished.store(true, std::sync::atomic::Ordering::Relaxed);
        *res.lock().unwrap_or_else(|x| x.into_inner()) = Some(r);
    };
    let run = crate::export_tools::guard_job(job.progress.clone(), job.result.clone(), run);
    s.jobs.push(job);
    s.media_jobs.push(PendingJob { job: id, on_done, outputs, items });
    if wait || cfg!(target_arch = "wasm32") {
        run();
        poll(s);
    } else {
        std::thread::Builder::new().name("assembly-proxies".into()).spawn(run).map_err(|e| EngineError::Other(e.to_string()))?;
    }
    Ok(id)
}

/// Apply the outputs of finished media jobs (attach proxies, switch to transcodes).
pub fn poll(s: &mut Session) {
    use std::sync::atomic::Ordering;
    let finished: Vec<usize> = s
        .media_jobs
        .iter()
        .enumerate()
        .filter(|(_, pj)| s.jobs.iter().find(|j| j.id == pj.job).is_none_or(|j| j.progress.finished.load(Ordering::Relaxed)))
        .map(|(i, _)| i)
        .collect();
    for i in finished.into_iter().rev() {
        let pj = s.media_jobs.remove(i);
        let outs = std::mem::take(&mut *pj.outputs.lock().unwrap_or_else(|e| e.into_inner()));
        if outs.is_empty() {
            continue;
        }
        let r = match pj.on_done {
            OnDone::AttachProxies => attach(s, &outs, false).map(|_| ()),
            OnDone::AttachAndUseProxies => attach(s, &outs, false).and_then(|_| use_proxies(s, outs.len())),
            OnDone::ReplaceMedia => replace_media(s, &outs),
            OnDone::Nothing => Ok(()),
        };
        if let Err(e) = r {
            s.error_toast("job", e.to_string());
        }
    }
}

/// Check a proxy file against its clip: duration within one frame, same frame rate and audio presence.
fn check_proxy(s: &Session, item: ItemId, path: &str) -> Result<()> {
    let (clip, _, name) = media_path(&s.project, item).ok_or_else(|| bad("media.attachProxies", format!("item {} is not file media", item.0)))?;
    let src = s.media.open_file(path, &*s.services).map_err(|e| EngineError::Other(format!("{path}: {e}")))?;
    let pi = src.info();
    let fd = clip.info.frame_rate().frame_duration();
    if (pi.duration - clip.info.duration).0.abs() > fd.0 {
        return Err(EngineError::Other(format!(
            "{}: the proxy is {:.3}s long but {name} is {:.3}s",
            Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            pi.duration.seconds(),
            clip.info.duration.seconds()
        )));
    }
    if let (Some(a), Some(b)) = (&pi.video, &clip.info.video)
        && a.frame_rate != b.frame_rate
    {
        return Err(EngineError::Other(format!("the proxy runs at {} fps but {name} at {} fps", a.frame_rate.label(), b.frame_rate.label())));
    }
    if pi.video.is_none() && clip.info.video.is_some() {
        return Err(EngineError::Other("the proxy has no video".into()));
    }
    if pi.audio.is_some() != clip.info.audio.is_some() {
        return Err(EngineError::Other(format!("the proxy's audio presence does not match {name}")));
    }
    Ok(())
}

/// Attach proxies (checked unless `force`). One undo step.
pub fn attach(s: &mut Session, pairs: &[(ItemId, String)], force: bool) -> Result<Value> {
    if !force {
        for (i, p) in pairs {
            check_proxy(s, *i, p)?;
        }
    }
    let pairs = pairs.to_vec();
    s.edit("Attach Proxies", |proj, _| {
        for (i, p) in &pairs {
            if let Some(m) = proj.item_mut(*i).and_then(|it| it.as_media_mut()) {
                m.proxy = Some(MediaRef::File { path: p.clone() });
            }
        }
        Ok(())
    })?;
    Ok(json!({"attached": pairs.iter().map(|(i, p)| json!({"item": i.0, "path": p})).collect::<Vec<_>>()}))
}

fn replace_media(s: &mut Session, outs: &[(ItemId, String)]) -> Result<()> {
    for (i, p) in outs {
        let q = json!({"item": i.0, "path": p, "force": true, "relinkOthers": false});
        crate::relink::relink(s, &q)?;
    }
    Ok(())
}

/// Where proxies of `media` go: the chosen folder, else `<media dir>/Proxies`.
pub fn proxy_dir(media: &str, dest: Option<&str>) -> PathBuf {
    match dest {
        Some(d) if !d.is_empty() => PathBuf::from(d),
        _ => Path::new(media).parent().unwrap_or(Path::new(".")).join("Proxies"),
    }
}

fn owns_copy(path: &Path, original: &std::fs::Metadata) -> bool {
    let Ok(current) = std::fs::symlink_metadata(path) else { return false };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        current.is_file() && current.dev() == original.dev() && current.ino() == original.ino()
    }
    #[cfg(not(unix))]
    {
        // No portable stable file ID: leave a partial copy rather than delete a replacement.
        let _ = (current, original);
        false
    }
}

fn copy_new<R: Read>(source: &mut R, out: &Path, permissions: Option<std::fs::Permissions>) -> io::Result<u64> {
    let mut target = std::fs::OpenOptions::new().write(true).create_new(true).open(out)?;
    let original = target.metadata()?;
    let result = io::copy(source, &mut target).and_then(|n| {
        if let Some(permissions) = permissions {
            target.set_permissions(permissions)?;
        }
        Ok(n)
    });
    drop(target);
    if result.is_err() && owns_copy(out, &original) {
        let _ = std::fs::remove_file(out);
    }
    result
}

/// `media.createProxies {items?, preset?, destination?, wait?}`.
pub fn create(s: &mut Session, p: &Value) -> Result<Value> {
    let pr = preset(str_p(p, "preset").unwrap_or(DEFAULT_PROXY_PRESET)).ok_or_else(|| bad("media.createProxies", "unknown preset (see media.proxyPresets)"))?;
    let items = items_param(s, p);
    let width = match u64_p(p, "width") {
        Some(w) if (16..=8192).contains(&w) => Some(w as u32),
        Some(_) => return Err(bad("media.createProxies", "`width` must be 16–8192 pixels")),
        None => None,
    };
    let watermark = bool_p(p, "watermark").unwrap_or(false);
    // default: Project Settings ▸ Scratch Disks ▸ Captured and Generated, else next to the media
    let dest = str_p(p, "destination")
        .map(str::to_string)
        .or_else(|| s.project.settings.scratch.captured.clone().filter(|d| !d.is_empty()).map(|d| format!("{d}/Proxies")));
    let mut work = Vec::new();
    let mut taken = Vec::new();
    let mut skipped = Vec::new();
    for i in items {
        let Some((clip, path, name)) = media_path(&s.project, i) else {
            skipped.push(json!({"item": i.0, "reason": "not file media"}));
            continue;
        };
        if !matches!(clip.info.kind, MediaKind::Movie) || clip.info.video.is_none() {
            skipped.push(json!({"item": i.0, "reason": format!("{name} has no video to proxy")}));
            continue;
        }
        let stem = Path::new(&path).file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or(name);
        let out = unique_path(&proxy_dir(&path, dest.as_deref()), &stem, "_Proxy", pr.extension, &taken).to_string_lossy().into_owned();
        taken.push(out.clone());
        // a custom frame width (never upscaled) and the watermark override the preset
        let mut look = *pr;
        if let (Some(w), Some(v)) = (width, clip.info.video.as_ref()) {
            look.scale = (w as f32 / v.width.max(1) as f32).min(1.0);
        }
        look.watermark = watermark;
        work.push((i, out, look));
    }
    if work.is_empty() {
        return Err(EngineError::Other(format!("nothing to proxy: {}", skipped.iter().filter_map(|v| v["reason"].as_str()).collect::<Vec<_>>().join("; "))));
    }
    let outputs: Vec<Value> = work.iter().map(|(i, o, _)| json!({"item": i.0, "path": o})).collect();
    let n = work.len();
    let label = format!("Create Proxies ({n} clip{})", if n == 1 { "" } else { "s" });
    let attach = bool_p(p, "attach").unwrap_or(true);
    // `useProxies`: also switch playback to them when they are attached (Chat's heavy-footage suggestion, after Confirm).
    let on_done = match (attach, bool_p(p, "useProxies").unwrap_or(false)) {
        (false, _) => OnDone::Nothing,
        (true, false) => OnDone::AttachProxies,
        (true, true) => OnDone::AttachAndUseProxies,
    };
    let job = start_job(s, label, work, on_done, bool_p(p, "wait").unwrap_or(false))?;
    Ok(json!({"job": job, "preset": pr.id, "outputs": outputs, "skipped": skipped}))
}

/// Ingest freshly imported items per the project's ingest settings.
pub fn ingest(s: &mut Session, items: &[ItemId]) -> Result<Value> {
    let ing = s.project.settings.ingest.clone();
    if !ing.enabled || items.is_empty() {
        return Ok(Value::Null);
    }
    let mut copied = Vec::new();
    let copy = matches!(ing.action, IngestAction::Copy | IngestAction::CopyAndCreateProxies);
    if copy {
        for &i in items {
            let Some((_, path, _)) = media_path(&s.project, i) else { continue };
            let dir = match &ing.destination {
                Some(d) if !d.is_empty() => PathBuf::from(d),
                _ => Path::new(&path).parent().unwrap_or(Path::new(".")).join("Ingested Media"),
            };
            let fname = Path::new(&path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let out = dir.join(&fname);
            if Path::new(&path) == out {
                continue;
            }
            std::fs::create_dir_all(&dir).map_err(|e| EngineError::Other(format!("{}: {e}", dir.display())))?;
            let mut source = std::fs::File::open(&path).map_err(|e| EngineError::Other(format!("copying {fname}: {e}")))?;
            let permissions = source.metadata().map_err(|e| EngineError::Other(format!("copying {fname}: {e}")))?.permissions();
            copy_new(&mut source, &out, Some(permissions)).map_err(|e| EngineError::Other(format!("copying {fname}: {e}")))?;
            let out_s = out.to_string_lossy().into_owned();
            // verify the copy before switching to it
            let a = crate::relink::identity_of(&*s.services, &path).map_err(|e| EngineError::Other(e.to_string()))?;
            let b = crate::relink::identity_of(&*s.services, &out_s).map_err(|e| EngineError::Other(e.to_string()))?;
            if a != b {
                return Err(EngineError::Other(format!("the copy of {fname} doesn't match the original")));
            }
            crate::relink::relink(s, &json!({"item": i.0, "path": out_s, "relinkOthers": false}))?;
            copied.push(json!({"item": i.0, "path": out_s}));
        }
    }
    let mut job = Value::Null;
    match ing.action {
        IngestAction::CreateProxies | IngestAction::CopyAndCreateProxies => {
            let p = json!({"items": items.iter().map(|i| i.0).collect::<Vec<_>>(), "preset": if ing.preset.is_empty() { DEFAULT_PROXY_PRESET } else { ing.preset.as_str() }, "destination": ing.destination});
            if items.iter().any(|i| s.project.item(*i).and_then(|x| x.as_media()).is_some_and(|m| m.info.video.is_some() && m.info.kind == MediaKind::Movie)) {
                job = create(s, &p)?;
            }
        }
        IngestAction::Transcode => {
            let pr =
                preset(if ing.preset.is_empty() { DEFAULT_TRANSCODE_PRESET } else { ing.preset.as_str() }).ok_or_else(|| bad("ingest", "unknown preset"))?;
            let mut work = Vec::new();
            let mut taken = Vec::new();
            for &i in items {
                let Some((clip, path, name)) = media_path(&s.project, i) else { continue };
                if clip.info.video.is_none() {
                    continue;
                }
                let dir = match &ing.destination {
                    Some(d) if !d.is_empty() => PathBuf::from(d),
                    _ => Path::new(&path).parent().unwrap_or(Path::new(".")).join("Ingested Media"),
                };
                let stem = Path::new(&path).file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or(name);
                let out = unique_path(&dir, &stem, "", pr.extension, &taken).to_string_lossy().into_owned();
                taken.push(out.clone());
                work.push((i, out, *pr));
            }
            if !work.is_empty() {
                let id = start_job(s, format!("Ingest: transcode {} clip(s)", work.len()), work, OnDone::ReplaceMedia, false)?;
                job = json!({"job": id});
            }
        }
        IngestAction::Copy => {}
    }
    Ok(json!({"copied": copied, "job": job}))
}

// ------------------------------------------------------------------ smart import

/// The preset smart import makes: half-size ProRes 422 Proxy (through the hardware encoder when
/// there is one). Intra-only, so a seek or a scrub step in the proxy is one frame decode (an H.264
/// proxy decoded from its keyframe, up to a GOP of frames per jump); it costs about four times the
/// disk of the H.264 proxy it replaced (~45 Mbit/s at 1080p30).
pub const SMART_PROXY_PRESET: &str = "prores_proxy_half";

/// Footage at or under this pixel rate (1080p at 30 fps) is assumed to play smoothly and is not
/// probed: every machine the app supports plays HD.
pub const SMOOTH_PIXEL_RATE: f64 = 1920.0 * 1080.0 * 30.0;

/// Smart import's playback check: decoding must run at least this many times the media's frame
/// rate (headroom for effects and compositing on top of the decode).
pub const SMOOTH_HEADROOM: f64 = 1.25;

/// Frames decoded (and timed) by the playback check, after one untimed frame that seeks.
const PROBE_FRAMES: i64 = 24;

/// What a smart-import check found for one clip.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Probe {
    /// Frames per second the decoder kept up while reading full-size frames in order.
    pub decode_fps: f64,
    /// The media's frame rate.
    pub media_fps: f64,
    /// Whether it plays smoothly (`decode_fps >= media_fps * SMOOTH_HEADROOM`).
    pub smooth: bool,
}

/// Decode a second or so of `src` at full size, from a third of the way in, and time it.
pub fn probe_playback(src: &SharedSource) -> std::result::Result<Probe, String> {
    let info = src.info();
    let v = info.video.as_ref().ok_or("no video")?;
    let rate = v.frame_rate;
    let media_fps = rate.as_f64();
    if !(media_fps.is_finite() && media_fps > 0.0) {
        return Err("unknown frame rate".into());
    }
    let frames = rate.frame_at(info.duration).max(1);
    let first = frames / 3;
    let n = PROBE_FRAMES.min(frames.saturating_sub(first + 1)).max(1);
    let req = |f: i64| assembly_media::FrameRequest { time: rate.tick_of(f), scale: 1.0 };
    src.video_frame(req(first)).map_err(|e| e.to_string())?;
    let t0 = std::time::Instant::now();
    let mut done = 0;
    for f in first + 1..=first + n {
        src.video_frame(req(f)).map_err(|e| e.to_string())?;
        done += 1;
        // hopelessly slow (a software decoder on 8K): no need to wait for the rest
        if t0.elapsed().as_secs_f64() > 4.0 {
            break;
        }
    }
    let decode_fps = done as f64 / t0.elapsed().as_secs_f64().max(1e-6);
    Ok(Probe { decode_fps, media_fps, smooth: decode_fps >= media_fps * SMOOTH_HEADROOM })
}

/// Turn proxies on after smart import attached `n` of them (Auto / Always switch automatically).
fn use_proxies(s: &mut Session, n: usize) -> Result<()> {
    if !s.prefs.media.enable_proxies {
        let mut next = s.prefs.clone();
        next.media.enable_proxies = true;
        s.set_prefs(next).map_err(|e| EngineError::Other(format!("saving preferences: {e}")))?;
    }
    s.toast(format!(
        "{n} clip{} now play{} from {} proxy (export still uses the originals)",
        if n == 1 { "" } else { "s" },
        if n == 1 { "s" } else { "" },
        if n == 1 { "its" } else { "their" }
    ));
    Ok(())
}

/// Smart import (Settings ▸ Media ▸ Make proxies on import, `media.proxyMode`): after an import,
/// queue a background job that makes half-size ProRes Proxy proxies ([`SMART_PROXY_PRESET`]) and
/// switches to them when done.
/// `auto` makes them only for footage that won't play smoothly here (heavier than 1080p30 and
/// failing [`probe_playback`]); `always` for every movie; `off` never. Skipped while project ingest
/// is on (it has its own proxy step) and for clips that already have a proxy.
pub fn smart_import(s: &mut Session, items: &[ItemId]) -> Result<Value> {
    let always = match s.prefs.media.proxy_mode.as_str() {
        "off" => return Ok(Value::Null),
        "always" => true,
        _ => false,
    };
    if s.project.settings.ingest.enabled || items.is_empty() {
        return Ok(Value::Null);
    }
    let pr = preset(SMART_PROXY_PRESET).ok_or_else(|| EngineError::Other("smart proxy preset missing".into()))?;
    let dest = s.project.settings.scratch.captured.clone().filter(|d| !d.is_empty()).map(|d| format!("{d}/Proxies"));
    let mut work = Vec::new();
    let mut taken = Vec::new();
    for &i in items {
        let Some((clip, path, name)) = media_path(&s.project, i) else { continue };
        let Some(v) = clip.info.video.as_ref() else { continue };
        if clip.proxy.is_some() || clip.offline || clip.info.kind != MediaKind::Movie {
            continue;
        }
        let heavy = v.width as f64 * v.height as f64 * v.frame_rate.as_f64() > SMOOTH_PIXEL_RATE;
        if !always && !heavy {
            continue;
        }
        let stem = Path::new(&path).file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or(name);
        let out = unique_path(&proxy_dir(&path, dest.as_deref()), &stem, "_Proxy", pr.extension, &taken).to_string_lossy().into_owned();
        taken.push(out.clone());
        work.push((i, out, Preset { hardware: true, ..*pr }, !always));
    }
    if work.is_empty() {
        return Ok(Value::Null);
    }
    let outputs: Vec<Value> = work.iter().map(|(i, o, _, check)| json!({"item": i.0, "path": o, "checkFirst": check})).collect();
    let n = work.len();
    let label = format!("Smart Proxies ({n} clip{})", if n == 1 { "" } else { "s" });
    let job = start_checked_job(s, label, work, OnDone::AttachAndUseProxies, false)?;
    Ok(json!({"job": job, "mode": if always { "always" } else { "auto" }, "preset": pr.id, "outputs": outputs}))
}

/// Long side (pixels) from which footage counts as 4K for [`heavy_footage`].
pub const HEAVY_LONG_SIDE: u32 = 3840;

/// Footage Chat suggests proxies for (product decision, 2026-11-28: proxies are never switched on by default; Chat
/// recommends them). A deterministic rule on the stored media info, nothing probed: a movie file 4K or
/// larger (long side at least [`HEAVY_LONG_SIDE`]) in AV1, or in HEVC that is HDR (HLG / PQ) or 10-bit or
/// more: the long-GOP formats the decoder can't scrub smoothly (4K 10-bit HLG phone video showed about half
/// the frames while dragging, in testing). Online, with no proxy attached and none being
/// made. Each entry: {item, name, format} with `format` like "4K HEVC HDR" (from the info, for the chat's line).
pub fn heavy_footage(s: &Session) -> Vec<Value> {
    let mut out = Vec::new();
    for (id, it) in &s.project.items {
        let Some(m) = it.as_media() else { continue };
        let (Some(v), MediaRef::File { .. }) = (m.info.video.as_ref(), &m.media) else { continue };
        if m.info.kind != MediaKind::Movie || m.proxy.is_some() || m.offline || s.media.offline_status(*id).is_some() || proxy_progress(s, *id).is_some() {
            continue;
        }
        if v.width.max(v.height) < HEAVY_LONG_SIDE {
            continue;
        }
        let hdr = matches!(v.color.transfer, assembly_color::Transfer::Hlg | assembly_color::Transfer::Pq);
        let deep = ["10-bit", "12-bit", "16-bit"].iter().any(|b| v.pixel_format.contains(b));
        let format = if v.codec.starts_with("AV1") {
            "4K AV1"
        } else if v.codec == "HEVC" && hdr {
            "4K HEVC HDR"
        } else if v.codec == "HEVC" && deep {
            "4K HEVC 10-bit"
        } else {
            continue;
        };
        out.push(json!({"item": id.0, "name": it.name, "format": format}));
    }
    out
}

/// Progress (0..1) of an unfinished proxy job working on `item`, for the Project panel.
pub fn proxy_progress(s: &Session, item: ItemId) -> Option<f32> {
    use std::sync::atomic::Ordering;
    let pj = s.media_jobs.iter().find(|pj| matches!(pj.on_done, OnDone::AttachProxies | OnDone::AttachAndUseProxies) && pj.items.contains(&item))?;
    let job = s.jobs.iter().find(|j| j.id == pj.job)?;
    (!job.progress.finished.load(Ordering::Relaxed)).then(|| job.progress.fraction())
}

/// `media.saveProxyPreset {name, preset, width?, watermark?}`: same name replaces (PRJ-022).
fn save_user_preset(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "media.saveProxyPreset";
    let name: String = str_p(p, "name").unwrap_or("").trim().chars().take(128).collect();
    if name.is_empty() {
        return Err(bad(CMD, "need `name`"));
    }
    let base = str_p(p, "preset").unwrap_or(DEFAULT_PROXY_PRESET);
    if !preset(base).is_some_and(|x| x.proxy) {
        return Err(bad(CMD, "unknown proxy preset (see media.proxyPresets)"));
    }
    let width = match u64_p(p, "width") {
        Some(w) if (16..=8192).contains(&w) => Some(w as u32),
        Some(_) => return Err(bad(CMD, "`width` must be 16–8192 pixels")),
        None => None,
    };
    let user = crate::autosave::UserProxyPreset { name: name.clone(), preset: base.into(), width, watermark: bool_p(p, "watermark").unwrap_or(false) };
    let mut prefs = s.prefs.clone();
    prefs.proxy_presets.retain(|x| x.name != name);
    prefs.proxy_presets.push(user);
    s.set_prefs(prefs).map_err(|e| EngineError::Other(format!("saving preferences: {e}")))?;
    Ok(json!({"presets": s.prefs.proxy_presets.len()}))
}

pub fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: "media.saveProxyPreset",
            label: "Save Proxy Preset",
            menu: &[],
            shortcut: None,
            params: r#"{"name":str,"preset":str,"width":int?,"watermark":bool?}"#,
            enabled: always,
            run: save_user_preset,
            journal: false,
        },
        CommandSpec {
            id: "media.deleteProxyPreset",
            label: "Delete Proxy Preset",
            menu: &[],
            shortcut: None,
            params: r#"{"name":str}"#,
            enabled: always,
            run: |s, p| {
                let name = str_p(p, "name").ok_or_else(|| bad("media.deleteProxyPreset", "need `name`"))?;
                let mut prefs = s.prefs.clone();
                let n = prefs.proxy_presets.len();
                prefs.proxy_presets.retain(|x| x.name != name);
                if prefs.proxy_presets.len() == n {
                    return Err(bad("media.deleteProxyPreset", format!("no proxy preset named `{name}`")));
                }
                s.set_prefs(prefs).map_err(|e| EngineError::Other(format!("saving preferences: {e}")))?;
                Ok(json!({"presets": s.prefs.proxy_presets.len()}))
            },
            journal: false,
        },
        CommandSpec {
            id: "media.createProxies",
            label: "Create Proxies…",
            menu: &["Clip", "Proxy"],
            shortcut: None,
            params: r#"{"items":[id]?,"preset":"prores_proxy_quarter|prores_proxy_half|prores_lt_half|dnxhr_lb_quarter|dnxhr_lb_half|h264_quarter|h264_half","destination":str?,"attach":bool=true,"useProxies":bool=false,"wait":bool=false}"#,
            enabled: has_file_media,
            run: create,
            journal: true,
        },
        CommandSpec {
            id: "media.attachProxies",
            label: "Attach Proxies…",
            menu: &["Clip", "Proxy"],
            shortcut: None,
            params: r#"{"item":id,"path":str}|{"items":[id],"paths":[str]},"force":bool=false"#,
            enabled: has_file_media,
            run: |s, p| {
                let pairs: Vec<(ItemId, String)> = match (p.get("items").and_then(Value::as_array), p.get("paths").and_then(Value::as_array)) {
                    (Some(i), Some(ps)) => i.iter().zip(ps).filter_map(|(i, p)| Some((ItemId(i.as_u64()?), p.as_str()?.to_string()))).collect(),
                    _ => vec![(
                        u64_p(p, "item").map(ItemId).ok_or_else(|| bad("media.attachProxies", "need `item`"))?,
                        str_p(p, "path").ok_or_else(|| bad("media.attachProxies", "need `path`"))?.to_string(),
                    )],
                };
                attach(s, &pairs, bool_p(p, "force").unwrap_or(false))
            },
            journal: true,
        },
        CommandSpec {
            id: "media.detachProxies",
            label: "Detach Proxies",
            menu: &["Clip", "Proxy"],
            shortcut: None,
            params: r#"{"items":[id]?}"#,
            enabled: has_file_media,
            run: |s, p| {
                let items = items_param(s, p);
                let n = s.edit("Detach Proxies", |proj, _| {
                    let mut n = 0;
                    for i in &items {
                        if let Some(m) = proj.item_mut(*i).and_then(|it| it.as_media_mut())
                            && m.proxy.take().is_some()
                        {
                            n += 1;
                        }
                    }
                    Ok(n)
                })?;
                Ok(json!({"detached": n}))
            },
            journal: true,
        },
        CommandSpec {
            id: "media.reconnectFullRes",
            label: "Reconnect Full Resolution Media…",
            menu: &["Clip", "Proxy"],
            shortcut: None,
            params: r#"{"item":id,"path":str}"#,
            enabled: has_file_media,
            run: |s, p| {
                let item = u64_p(p, "item").map(ItemId).ok_or_else(|| bad("media.reconnectFullRes", "need `item`"))?;
                if s.project.item(item).and_then(|i| i.as_media()).is_none_or(|m| m.proxy.is_none()) {
                    return Err(EngineError::Other("the clip has no proxy attached".into()));
                }
                let mut q = p.clone();
                q["match"] = json!({"fileName": false, "extension": false});
                q["relinkOthers"] = json!(false);
                crate::relink::relink(s, &q)
            },
            journal: true,
        },
        CommandSpec {
            id: "media.toggleProxies",
            label: "Toggle Proxies",
            menu: &["View"],
            shortcut: None,
            params: r#"{"enabled":bool?}"#,
            enabled: always,
            run: |s, p| {
                let on = bool_p(p, "enabled").unwrap_or(!s.prefs.media.enable_proxies);
                let mut next = s.prefs.clone();
                next.media.enable_proxies = on;
                s.set_prefs(next).map_err(|e| EngineError::Other(format!("saving preferences: {e}")))?;
                let attached = s.project.items.values().filter(|i| i.as_media().is_some_and(|m| m.proxy.is_some())).count();
                Ok(json!({"enabled": on, "clipsWithProxies": attached}))
            },
            journal: false,
        },
        CommandSpec {
            id: "media.proxyPresets",
            label: "Proxy Presets",
            menu: &[],
            shortcut: None,
            params: "{}",
            enabled: always,
            run: |_, _| Ok(serde_json::to_value(PRESETS).unwrap_or_default()),
            journal: false,
        },
        CommandSpec {
            id: "project.ingestSettings",
            label: "Ingest Settings…",
            menu: &[],
            shortcut: None,
            params: r#"{"enabled":bool?,"action":"copy|transcode|createProxies|copyAndCreateProxies"?,"destination":str?,"preset":str?}"#,
            enabled: always,
            run: |s, p| {
                let mut ing = s.project.settings.ingest.clone();
                if let Some(b) = bool_p(p, "enabled") {
                    ing.enabled = b;
                }
                if let Some(a) = p.get("action") {
                    ing.action = serde_json::from_value(a.clone()).map_err(|e| bad("project.ingestSettings", e.to_string()))?;
                }
                if let Some(d) = p.get("destination") {
                    ing.destination = d.as_str().filter(|d| !d.is_empty()).map(str::to_string);
                }
                if let Some(pr) = str_p(p, "preset") {
                    if !pr.is_empty() && preset(pr).is_none() {
                        return Err(bad("project.ingestSettings", format!("unknown preset `{pr}`")));
                    }
                    ing.preset = pr.to_string();
                }
                if ing != s.project.settings.ingest {
                    let v = ing.clone();
                    s.edit("Ingest Settings", |proj, _| {
                        proj.settings.ingest = v;
                        Ok(())
                    })?;
                }
                Ok(serde_json::to_value(&s.project.settings.ingest).unwrap_or_default())
            },
            journal: true,
        },
    ]
}

fn has_file_media(s: &Session) -> std::result::Result<(), String> {
    if s.project.items.values().any(|i| i.as_media().is_some_and(|m| matches!(m.media, MediaRef::File { .. }))) {
        Ok(())
    } else {
        Err("the project has no file-based media".into())
    }
}

#[cfg(test)]
mod copy_tests {
    use super::*;

    #[cfg(unix)]
    struct FailingReader(bool);

    #[cfg(unix)]
    impl Read for FailingReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.0 {
                Err(io::Error::other("read failed"))
            } else {
                self.0 = true;
                let n = buf.len().min(7);
                buf[..n].copy_from_slice(&b"partial"[..n]);
                Ok(n)
            }
        }
    }

    #[test]
    fn copy_collision_preserves_existing_file() {
        let dir = std::env::temp_dir().join(format!("assembly-copy-collision-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("take.wav");
        std::fs::write(&out, b"original").unwrap();
        let mut source = io::Cursor::new(b"replacement");
        assert_eq!(copy_new(&mut source, &out, None).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&out).unwrap(), b"original");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn failed_copy_cleans_only_its_own_partial_file() {
        let dir = std::env::temp_dir().join(format!("assembly-copy-partial-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("take.wav");
        assert!(copy_new(&mut FailingReader(false), &out, None).is_err());
        assert!(!out.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn failed_copy_does_not_remove_a_replacement() {
        struct ReplacingReader<'a>(&'a Path, &'a Path);
        impl Read for ReplacingReader<'_> {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                std::fs::rename(self.0, self.1)?;
                std::fs::write(self.0, b"replacement")?;
                Err(io::Error::other("read failed"))
            }
        }

        let dir = std::env::temp_dir().join(format!("assembly-copy-replacement-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("take.wav");
        let moved = dir.join("moved.wav");
        assert!(copy_new(&mut ReplacingReader(&out, &moved), &out, None).is_err());
        assert_eq!(std::fs::read(&out).unwrap(), b"replacement");
        assert!(moved.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
