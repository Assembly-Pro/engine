//! Bobblehead: the subject's head, cut out every frame, on its own layer that scales around the neck.
//!
//! - `bobblehead.make {clip?, subject?, size?, wait?}` renders the clip's frames as the timeline shows them, runs the
//!   local cutout helper (Apple Vision finds the person and gives the soft edges; apps/editor/skills/bobblehead/
//!   runtime) in a background job (`jobs.list` progress, `jobs.cancel` stops it and changes nothing), then in one Undo
//!   step imports the head frames (at the sequence frame rate, so they never drift from the picture), puts them on a
//!   new "Big head" track right above the clip at 100%, keys Motion anchor = position = the neck every 2 frames and
//!   Motion scale from the stored head shape. All of it lands on a copy of the sequence tagged as the next version of
//!   its edit (product rule: every variant is a version), shown in the edit's one tab; Undo removes it.
//! - `bobblehead.setSize {clip?, size, merge?}` rescales the whole head: scale(t) = 100 + shape(t) * (size - 100),
//!   shape = 1 while the head is in view, ramping to 0 over 6 frames into and out of gaps. Only a few scale keys per
//!   run are rewritten, so a slider can call it live; `merge` (same key while dragging) keeps one Undo step.
//! - `bobblehead.inspect {clip?}` reads it back.
//!
//! Stored on the head clip's media item (engine item metadata; `metadata.get clip=<head clip>` shows it):
//! `appa.effect = "bobblehead"`, `appa.headSize` (the last size set; the clip's own scale keys win when they differ,
//! as in a duplicated sequence that shares the item), `appa.headShape` = {"v":1,"n":frames,"ramp":6,"runs":[[a,b],...]}
//! (inclusive frame runs where the head is in view), `appa.bobbleheadSource` (the clip it was made from),
//! `appa.bobbleheadEdges` (the helper's edge step, "vision"). Everything survives save and reopen.

use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use assembly_geom::Vec2;
use assembly_project::{ClipId, ItemId, ItemKind, Keyframe, ParamValue, TrackKind};
use assembly_time::Tick;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::commands::{CommandSpec, always, bad, bool_p, has_seq, str_p, u64_p};
use crate::{EngineError, Result, Session};

pub const EFFECT: &str = "bobblehead";
pub const META_EFFECT: &str = "appa.effect";
pub const META_SIZE: &str = "appa.headSize";
pub const META_SHAPE: &str = "appa.headShape";
pub const META_SOURCE: &str = "appa.bobbleheadSource";
pub const META_EDGES: &str = "appa.bobbleheadEdges";
pub const TRACK_NAME: &str = "Big head";
/// Frames over which the head grows from / shrinks to its natural size at the edges of a gap (no popping).
pub const RAMP: usize = 6;
pub const MIN_SIZE: f64 = 100.0;
pub const MAX_SIZE: f64 = 250.0;
pub const DEFAULT_SIZE: f64 = 160.0;
/// Longest clip one job cuts out (3 minutes at 30 fps).
pub const MAX_FRAMES: usize = 5400;
const RENDER_SHARE: u64 = 150; // of 1000 progress steps: rendering the frames; the helper gets the rest

pub(crate) fn commands() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: "bobblehead.make",
            label: "Make Bobblehead",
            menu: &[],
            shortcut: None,
            params: r#"{"clip":id? (default: the clip under the playhead on V1),"subject":"auto"|"face:<x,y>" (x, y = 0..1 of the frame, at the playhead)?,"size":100..250=160,"wait":bool=false} background job (jobs.list / jobs.cancel); when it finishes: the sequence copied as the next version of its edit ("Bobblehead", in the edit's one tab) with a "Big head" track above the clip, one Undo"#,
            enabled: has_seq,
            run: make,
            journal: true,
        },
        CommandSpec {
            id: "bobblehead.setSize",
            label: "Set Bobblehead Size",
            menu: &[],
            shortcut: None,
            params: r#"{"clip":id? (default: the bobblehead in the active sequence),"size":100..250,"merge":str? (same key while dragging = one Undo)}"#,
            enabled: has_seq,
            run: set_size,
            journal: true,
        },
        CommandSpec {
            id: "bobblehead.inspect",
            label: "Inspect Bobblehead",
            menu: &[],
            shortcut: None,
            params: r#"{"clip":id?} -> {headClip, size, framesWithHead, framesTotal, gaps, edges}"#,
            enabled: always,
            run: inspect,
            journal: false,
        },
    ]
}

// ------------------------------------------------------------------------------------ head shape (pure)

/// The stored shape: frame count, ramp and the inclusive runs where the head is in view.
#[derive(Clone, Debug, PartialEq)]
pub struct Shape {
    pub n: usize,
    pub ramp: usize,
    pub runs: Vec<(usize, usize)>,
}

impl Shape {
    pub fn to_json(&self) -> String {
        json!({"v": 1, "n": self.n, "ramp": self.ramp, "runs": self.runs.iter().map(|(a, b)| [a, b]).collect::<Vec<_>>()}).to_string()
    }
    pub fn parse(text: &str) -> Option<Shape> {
        let v: Value = serde_json::from_str(text).ok()?;
        let n = v["n"].as_u64()? as usize;
        let ramp = v["ramp"].as_u64().unwrap_or(RAMP as u64) as usize;
        let runs = v["runs"].as_array()?.iter().map(|r| Some((r[0].as_u64()? as usize, r[1].as_u64()? as usize))).collect::<Option<Vec<_>>>()?;
        runs.iter().all(|(a, b)| a <= b && *b < n).then_some(Shape { n, ramp, runs })
    }
    pub fn frames_with_head(&self) -> usize {
        self.runs.iter().map(|(a, b)| b - a + 1).sum()
    }
    /// Inclusive frame ranges without a head.
    pub fn gaps(&self) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        let mut at = 0;
        for (a, b) in &self.runs {
            if *a > at {
                out.push((at, a - 1));
            }
            at = b + 1;
        }
        if at < self.n {
            out.push((at, self.n - 1));
        }
        out
    }
    /// Shape keys (frame, 0..1), linear between: 1 in a run, ramping to 0 at gap edges (never at the clip's ends).
    pub fn keys(&self) -> Vec<(usize, f64)> {
        let mut k: Vec<(usize, f64)> = Vec::new();
        let mut put = |f: usize, v: f64| match k.iter_mut().find(|x| x.0 == f) {
            Some(x) => x.1 = x.1.min(v),
            None => k.push((f, v)),
        };
        for &(a, b) in &self.runs {
            let r = self.ramp.min((b - a) / 2);
            if a == 0 {
                put(0, 1.0);
            } else {
                put(a, 0.0);
                put(a + r, 1.0);
            }
            if b + 1 >= self.n {
                put(b, 1.0);
            } else {
                put(b - r, 1.0);
                put(b + 1, 0.0);
            }
        }
        if k.is_empty() {
            k.push((0, 0.0));
        }
        k.sort_by_key(|x| x.0);
        k
    }
}

/// Head size -> Motion scale keys (frame, percent).
pub fn scale_keys(shape: &Shape, size: f64) -> Vec<(usize, f64)> {
    shape.keys().into_iter().map(|(f, v)| (f, round2(MIN_SIZE + v * (size - MIN_SIZE)))).collect()
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// Neck keys: every 2nd frame with a head plus each run's first and last frame (the anchor holds through gaps).
pub fn neck_frames(shape: &Shape) -> Vec<usize> {
    let mut out = Vec::new();
    for &(a, b) in &shape.runs {
        for f in a..=b {
            if f % 2 == 0 || f == a || f == b {
                out.push(f);
            }
        }
    }
    out
}

// ------------------------------------------------------------------------------------ the helper

/// The installed cutout helper (apps/editor/skills/bobblehead/runtime/setup.sh): `APPA_BOBBLEHEAD_HOME`, else
/// `<Assembly Pro>/helpers/bobblehead`. Never downloads anything.
#[derive(Clone, Debug)]
pub struct Helper {
    pub home: PathBuf,
    pub python: PathBuf,
    pub script: PathBuf,
    pub vision: PathBuf,
    pub models: PathBuf,
}

impl Helper {
    pub fn find() -> std::result::Result<Self, String> {
        let home = std::env::var_os("APPA_BOBBLEHEAD_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| crate::autosave::assembly_pro_dir().map(|d| d.join("helpers/bobblehead")))
            .ok_or("No per-user Assembly Pro folder is available")?;
        let h = Helper {
            python: home.join("venv/bin/python"),
            script: home.join("runtime/bobblehead.py"),
            vision: home.join("bin/vision_pass"),
            models: home.join("models"),
            home,
        };
        for (p, what) in [(&h.python, "its Python"), (&h.script, "bobblehead.py"), (&h.vision, "the Apple Vision helper")] {
            if !p.is_file() {
                return Err(format!(
                    "Bobblehead needs its local helper ({what} is missing in {}). Install it once with apps/editor/skills/bobblehead/runtime/setup.sh; nothing was downloaded.",
                    h.home.display()
                ));
            }
        }
        Ok(h)
    }
}

// ------------------------------------------------------------------------------------ make

/// A running bobblehead job; applied by [`poll`] when it finishes.
pub struct PendingBobblehead {
    pub job: u64,
    pub seq: ItemId,
    pub clip: ClipId,
    pub size: f64,
    pub dir: PathBuf,
    pub result: Arc<Mutex<Option<Value>>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn size_p(p: &Value, cmd: &str, default: Option<f64>) -> Result<f64> {
    let v = match p.get("size") {
        None | Some(Value::Null) => default.ok_or_else(|| bad(cmd, "need `size` (100..250)"))?,
        Some(v) => v
            .as_f64()
            .or_else(|| v.as_str().and_then(|s| s.trim().trim_end_matches('%').parse().ok()))
            .ok_or_else(|| bad(cmd, "`size` must be a number 100..250"))?,
    };
    if !v.is_finite() {
        return Err(bad(cmd, "`size` must be a number 100..250"));
    }
    Ok(v.clamp(MIN_SIZE, MAX_SIZE))
}

fn is_head_item(s: &Session, item: ItemId) -> bool {
    s.project.item(item).is_some_and(|i| i.metadata.get(META_EFFECT).map(String::as_str) == Some(EFFECT))
}

/// The clip to make a bobblehead from: `clip`, else the clip under the playhead on V1, else the selected video clip.
fn source_clip(s: &Session, p: &Value) -> Result<ClipId> {
    const CMD: &str = "bobblehead.make";
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let video = |c: ClipId| q.find_item(c).is_some_and(|(t, _)| q.track(t).is_some_and(|t| t.kind == TrackKind::Video));
    let c = match u64_p(p, "clip").map(ClipId) {
        Some(c) if video(c) => c,
        Some(c) => return Err(bad(CMD, format!("clip {} is not a video clip on this sequence", c.0))),
        None => q
            .video_tracks
            .first()
            .and_then(|t| t.item_at(s.playhead()))
            .map(|it| it.id)
            .or_else(|| s.state.selection.iter().copied().find(|c| video(*c)))
            .ok_or_else(|| bad(CMD, "put the playhead over the clip on V1, or pass `clip`"))?,
    };
    let (_, it) = q.find_item(c).ok_or_else(|| bad(CMD, "no such clip"))?;
    if is_head_item(s, it.item) {
        return Err(bad(CMD, "that clip is already a bobblehead layer; use bobblehead.setSize to change it"));
    }
    if !matches!(s.project.item(it.item).map(|i| &i.kind), Some(ItemKind::Media(_))) {
        return Err(bad(CMD, "the clip has no footage to cut the head out of"));
    }
    Ok(c)
}

/// Where the job's frames go: beside the saved project ("Bobblehead/"), else in the Assembly Pro folder.
fn output_root(s: &Session) -> Result<PathBuf> {
    if let Some(dir) = crate::media_import::project_folder(s) {
        return Ok(dir.join("Bobblehead"));
    }
    crate::autosave::assembly_pro_dir().map(|d| d.join("bobblehead")).ok_or_else(|| EngineError::Other("No per-user Assembly Pro folder is available".into()))
}

fn make(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "bobblehead.make";
    // a window that draws no frames (hidden, App Nap) never polled: settle finished jobs first
    poll(s);
    let seq = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let clip = source_clip(s, p)?;
    let size = size_p(p, CMD, Some(DEFAULT_SIZE))?;
    let subject = str_p(p, "subject").unwrap_or("auto").trim().to_string();
    if subject != "auto" {
        let ok = subject
            .strip_prefix("face:")
            .and_then(|xy| xy.split_once(','))
            .is_some_and(|(x, y)| [x, y].iter().all(|v| v.trim().parse::<f64>().is_ok_and(|v| (0.0..=1.0).contains(&v))));
        if !ok {
            return Err(bad(CMD, "`subject` is \"auto\" or \"face:<x,y>\" with x, y between 0 and 1"));
        }
    }
    if s.bobblehead_jobs.iter().any(|j| j.seq == seq) {
        return Err(EngineError::Other("A bobblehead is already being made on this sequence".into()));
    }
    let helper = Helper::find().map_err(EngineError::Other)?;
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let it = q.find_item(clip).map(|(_, it)| it.clone()).ok_or_else(|| bad(CMD, "no such clip"))?;
    let rate = q.settings.frame_rate;
    let fd = rate.frame_duration().0.max(1);
    let n = (it.duration.0 / fd) as usize;
    if n < 2 {
        return Err(bad(CMD, "the clip is too short for a bobblehead"));
    }
    if n > MAX_FRAMES {
        return Err(bad(CMD, format!("{n} frames is more than one bobblehead job cuts out ({MAX_FRAMES}); use a shorter clip")));
    }
    let subject_frame = ((s.playhead() - it.start).0.max(0) / fd).min(n as i64 - 1);
    let script = std::fs::read(&helper.script).map_err(|e| EngineError::Other(e.to_string()))?;
    // Same clip, footage, sequence, subject and helper = the same frames: a finished job is reused.
    let key = Sha256::digest(
        serde_json::to_vec(&json!([it, s.project.item(it.item), q.settings, subject, subject_frame, format!("{:x}", Sha256::digest(&script))]))
            .map_err(|e| EngineError::Other(e.to_string()))?,
    );
    let hex = format!("{key:x}");
    let dir = output_root(s)?.join(format!("clip{}-{}", it.id.0, hex.get(..16).unwrap_or(&hex)));
    let wait = bool_p(p, "wait").unwrap_or(false);
    let id = s.jobs.iter().map(|j| j.id).max().unwrap_or(0) + 1;
    let job = crate::Job { id, label: format!("Bobblehead ({})", it.name), progress: Default::default(), result: Default::default() };
    job.progress.total.store(1000, Ordering::Relaxed);
    let result: Arc<Mutex<Option<Value>>> = Arc::default();
    let (prog, res, out) = (job.progress.clone(), job.result.clone(), result.clone());
    let project = s.project.clone();
    let provider = s.job_media(wait).full_res_provider(s.project.clone(), s.services.clone());
    let (work_dir, start) = (dir.clone(), it.start);
    let run = move || {
        let t0 = web_time::Instant::now();
        let r = cut_out(&project, seq, clip, start, rate, n, &provider, &helper, &subject, subject_frame, &work_dir, prog.clone());
        let secs = t0.elapsed().as_secs_f64();
        *lock(&prog.status) = match &r {
            Ok(_) => format!("Bobblehead ready ({secs:.0} s)"),
            Err(e) if e == "stopped" => "Stopped: nothing was changed".into(),
            Err(e) => e.clone(),
        };
        let report = match r {
            Ok(track) => {
                *lock(&out) = Some(track);
                Ok(assembly_export::Report {
                    renderer: String::new(),
                    decode_ahead: None,
                    path: work_dir.to_string_lossy().into_owned(),
                    frames: n as u64,
                    seconds: secs,
                    bytes: 0,
                    render_fps: n as f64 / secs.max(1e-6),
                    extra_files: Vec::new(),
                })
            }
            Err(e) => Err(e),
        };
        *lock(&res) = Some(report);
        prog.finished.store(true, Ordering::Relaxed);
    };
    let run = crate::export_tools::guard_job(job.progress.clone(), job.result.clone(), run);
    s.jobs.push(job);
    s.bobblehead_jobs.push(PendingBobblehead { job: id, seq, clip, size, dir, result });
    if wait || cfg!(target_arch = "wasm32") {
        run();
        if let Some(Err(e)) = s.jobs.iter().find(|j| j.id == id).and_then(|j| lock(&j.result).clone()) {
            s.bobblehead_jobs.retain(|j| j.job != id);
            return Err(EngineError::Other(e));
        }
        let pj =
            s.bobblehead_jobs.iter().position(|j| j.job == id).map(|i| s.bobblehead_jobs.remove(i)).ok_or_else(|| EngineError::Other("job lost".into()))?;
        let track = lock(&pj.result).take().ok_or_else(|| EngineError::Other("the cutout gave no result".into()))?;
        let mut r = apply(s, &pj, &track)?;
        r["job"] = json!(id);
        return Ok(r);
    }
    std::thread::Builder::new().name("assembly-bobblehead".into()).spawn(run).map_err(|e| EngineError::Other(e.to_string()))?;
    Ok(json!({"job": id, "framesTotal": n, "status": "running", "size": size}))
}

/// The job body (background thread): render the frames, run the helper, read its track. Cached by `dir`.
#[allow(clippy::too_many_arguments)]
fn cut_out(
    project: &assembly_project::Project,
    seq: ItemId,
    clip: ClipId,
    start: Tick,
    rate: assembly_time::FrameRate,
    n: usize,
    provider: &crate::media_pool::PoolProvider,
    helper: &Helper,
    subject: &str,
    subject_frame: i64,
    dir: &Path,
    prog: Arc<assembly_export::Progress>,
) -> std::result::Result<Value, String> {
    let stopped = || prog.cancel.load(Ordering::Relaxed);
    let track_path = dir.join("track.json");
    if dir.join("done.json").is_file()
        && let Ok(text) = std::fs::read_to_string(&track_path)
        && let Ok(v) = serde_json::from_str::<Value>(&text)
    {
        prog.done.store(1000, Ordering::Relaxed);
        return Ok(v);
    }
    let frames = dir.join("frames");
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(&frames).map_err(|e| format!("{}: {e}", frames.display()))?;
    for k in 0..n {
        if stopped() {
            let _ = std::fs::remove_dir_all(dir);
            return Err("stopped".into());
        }
        let t = start + rate.tick_of(k as i64);
        let img = assembly_render::render_clip(project, seq, clip, t, Default::default(), provider)
            .ok_or_else(|| format!("The clip has no picture at {:.2} s (offline media?)", t.seconds()))?;
        let png = assembly_export::encode_png(img.to_rgba8(), img.w as u32, img.h as u32).map_err(|e| e.to_string())?;
        std::fs::write(frames.join(format!("frame-{k:06}.png")), png).map_err(|e| e.to_string())?;
        prog.done.store(RENDER_SHARE * (k as u64 + 1) / n as u64, Ordering::Relaxed);
        *lock(&prog.status) = format!("Reading frames: {} of {n}", k + 1);
    }
    let mut cmd = std::process::Command::new(&helper.python);
    cmd.arg("-I").arg(&helper.script);
    cmd.args(["--frames".as_ref(), frames.as_os_str(), "--work".as_ref(), dir.as_os_str()]);
    cmd.args(["--vision".as_ref(), helper.vision.as_os_str(), "--models".as_ref(), helper.models.as_os_str()]);
    // the two swappable steps of the helper; only the license-clean, nothing-to-install pair ships
    cmd.args(["--finder", "apple-vision", "--edges", "vision"]);
    cmd.args(["--subject", subject, "--subject-frame", &subject_frame.to_string()]);
    let mut child = cmd
        .env("PYTHONNOUSERSITE", "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("Could not start the bobblehead helper ({}): {e}", helper.python.display()))?;
    // stderr drains on its own thread (warnings can fill the pipe)
    let err_pipe = child.stderr.take();
    let err_text = std::thread::spawn(move || {
        let mut t = String::new();
        if let Some(mut e) = err_pipe {
            let _ = std::io::Read::read_to_string(&mut e, &mut t);
        }
        t
    });
    let finished = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let out = child.stdout.take().ok_or("no helper output")?;
    let child = Arc::new(Mutex::new(child));
    // jobs.cancel: the watcher kills the helper (reading its output blocks this thread)
    let watch = {
        let (child, finished, prog) = (child.clone(), finished.clone(), prog.clone());
        std::thread::spawn(move || {
            while !finished.load(Ordering::Relaxed) {
                if prog.cancel.load(Ordering::Relaxed) {
                    let _ = lock(&child).kill();
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        })
    };
    for line in std::io::BufReader::new(out).lines().map_while(std::result::Result::ok) {
        let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
        if let Some(f) = v["progress"].as_f64() {
            prog.done.store(RENDER_SHARE + ((1000 - RENDER_SHARE) as f64 * f.clamp(0.0, 1.0)) as u64, Ordering::Relaxed);
        }
        if let Some(st) = v["status"].as_str() {
            *lock(&prog.status) = st.to_string();
        }
    }
    let status = lock(&child).wait().map_err(|e| e.to_string());
    finished.store(true, Ordering::Relaxed);
    let status = status?;
    let _ = watch.join();
    let err = err_text.join().unwrap_or_default();
    if stopped() {
        let _ = std::fs::remove_dir_all(dir);
        return Err("stopped".into());
    }
    if !status.success() || !track_path.is_file() {
        let last = err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("no message");
        let message = serde_json::from_str::<Value>(last).ok().and_then(|v| v["message"].as_str().map(str::to_owned)).unwrap_or_else(|| last.to_owned());
        return Err(format!("Bobblehead failed: {message}"));
    }
    let track: Value = serde_json::from_str(&std::fs::read_to_string(&track_path).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    if track["frames"].as_u64() != Some(n as u64) {
        return Err("Bobblehead failed: the helper cut out a different number of frames".into());
    }
    // the rendered frames and the scratch masks are big; the head frames and the track are what the layer reads
    for scratch in ["frames", "alpha", "vision"] {
        let _ = std::fs::remove_dir_all(dir.join(scratch));
    }
    std::fs::write(dir.join("done.json"), json!({"frames": n}).to_string()).map_err(|e| e.to_string())?;
    Ok(track)
}

/// Apply finished jobs (one Undo each) and drop finished / cancelled ones. Called once per UI frame.
pub fn poll(s: &mut Session) {
    let mut i = 0;
    while i < s.bobblehead_jobs.len() {
        let job = s.jobs.iter().find(|j| j.id == s.bobblehead_jobs[i].job);
        let finished = job.is_none_or(|j| j.progress.finished.load(Ordering::Relaxed));
        let cancelled = job.is_some_and(|j| j.progress.cancel.load(Ordering::Relaxed));
        if !finished {
            i += 1;
            continue;
        }
        let pj = s.bobblehead_jobs.remove(i);
        let Some(track) = lock(&pj.result).take().filter(|_| !cancelled) else { continue };
        match apply(s, &pj, &track) {
            Ok(r) => s.toast(format!(
                "Bobblehead ready: the head is on {} of {} frames",
                r["framesWithHead"].as_u64().unwrap_or(0),
                r["framesTotal"].as_u64().unwrap_or(0)
            )),
            Err(e) => s.error_toast("bobblehead.make", format!("Bobblehead: {e}")),
        }
    }
}

fn runs_of(track: &Value) -> Vec<(usize, usize)> {
    track["runs"].as_array().into_iter().flatten().filter_map(|r| Some((r[0].as_u64()? as usize, r[1].as_u64()? as usize))).collect()
}

/// In one Undo step: copy the job's sequence as the next version of its edit ("Bobblehead", stage "effect"; an
/// untagged sequence becomes v1 of an edit named after it), build the layer on the copy, and show the copy in the
/// tab of the version it was made from (one tab per edit). Undo removes the version and returns to the source.
fn apply(s: &mut Session, pj: &PendingBobblehead, track: &Value) -> Result<Value> {
    const CMD: &str = "bobblehead.make";
    let n = track["frames"].as_u64().ok_or_else(|| bad(CMD, "track has no frame count"))? as usize;
    let shape = Shape { n, ramp: RAMP, runs: runs_of(track) };
    if shape.runs.is_empty() {
        return Err(bad(CMD, "the subject's head was never found in this clip"));
    }
    let neck: Vec<[f64; 2]> =
        track["neck"].as_array().map(|a| a.iter().map(|p| [p[0].as_f64().unwrap_or(0.0), p[1].as_f64().unwrap_or(0.0)]).collect()).unwrap_or_default();
    if neck.len() != n {
        return Err(bad(CMD, "track neck points do not match the frames"));
    }
    let first = pj.dir.join("head/frame-000000.png").to_string_lossy().into_owned();
    let edges = track["edges"].as_str().unwrap_or("vision").to_string();
    let (src, clip, size) = (pj.seq, pj.clip, pj.size);
    let r = crate::podcast_sources::atomic(s, "Make Bobblehead", |w| {
        let before = w.state.active_sequence;
        let fields = [
            ("appa.stage", "effect".to_string()),
            ("appa.versionName", "Bobblehead".to_string()),
            ("appa.versionNote", format!("Big head {}%", fmt_size(size))),
        ];
        let (seq, edit, number, next) = w.edit("Bobblehead Version", |pr, _| crate::revisions::next_version(pr, src, &fields))?;
        w.state.active_sequence = Some(seq);
        let q = w.active_sequence().ok_or(EngineError::NoSequence)?;
        let (tid, it) = q.find_item(clip).map(|(t, it)| (t, it.clone())).ok_or_else(|| bad(CMD, "the clip was removed while the bobblehead was being made"))?;
        let track_no = q.video_tracks.iter().position(|t| t.id == tid).ok_or_else(|| bad(CMD, "the clip is not on a video track"))? + 1;
        let rate = q.settings.frame_rate;
        let (item, frames, _) = crate::commands::import_image_sequence(w, &first, None)?;
        if frames != n {
            return Err(bad(CMD, format!("found {frames} head frames, expected {n}")));
        }
        w.edit("Interpret Footage", |pr, _| {
            let i = pr.item_mut(item).ok_or_else(|| bad(CMD, "head frames missing"))?;
            i.name = format!("Big head - {}", it.name);
            if let ItemKind::Media(m) = &mut i.kind {
                m.interpret.frame_rate = Some(rate); // the sequence's own rate: one head frame per picture frame
            }
            for (k, v) in [
                (META_EFFECT, EFFECT.to_string()),
                (META_SIZE, fmt_size(size)),
                (META_SHAPE, shape.to_json()),
                (META_SOURCE, it.id.0.to_string()),
                (META_EDGES, edges.clone()),
            ] {
                i.metadata.insert(k.to_string(), v);
            }
            Ok(())
        })?;
        w.execute("sequence.addTracks", json!({"video": 1, "audio": 0, "videoPlacement": format!("V{track_no}"), "name": TRACK_NAME}))?;
        let placed = w.execute(
            "timeline.place",
            json!({"item": item.0, "track": format!("V{}", track_no + 1), "time": it.start.0, "sourceIn": 0, "duration": rate.tick_of(n as i64).0.min(it.duration.0), "audio": false, "fit": "none"}),
        )?;
        let head = placed["clips"][0].as_u64().map(ClipId).ok_or_else(|| bad(CMD, "placing the head failed"))?;
        w.edit("Bobblehead keys", |pr, _| {
            let q = pr.sequence_mut(seq).ok_or(EngineError::NoSequence)?;
            let (_, h) = q.find_item_mut(head).ok_or(assembly_edit::EditError::NoItem(head))?;
            let m = motion(h)?;
            for p in ["anchor", "position"] {
                let prm = m.params.get_mut(p).ok_or_else(|| bad(CMD, "motion has no anchor/position"))?;
                prm.keyframes = neck_frames(&shape)
                    .into_iter()
                    .filter_map(|f| neck.get(f).map(|p| Keyframe::new(rate.tick_of(f as i64), ParamValue::Vec2(Vec2::new(p[0], p[1])))))
                    .collect();
                if let Some(k) = prm.keyframes.first() {
                    prm.value = k.value.clone();
                }
            }
            write_scale(m, &shape, size, rate)?;
            Ok(())
        })?;
        // One tab per edit: the edit's tabs close and the new version opens where the first of them was.
        let p = w.project.clone();
        let same_edit = |id: &ItemId| *id == src || p.item(*id).and_then(|i| i.metadata.get("appa.edit")) == Some(&edit);
        let st = &mut w.state;
        let at = st.open_sequences.iter().position(same_edit);
        st.open_sequences.retain(|id| !same_edit(id));
        st.open_sequences.insert(at.unwrap_or(st.open_sequences.len()), seq);
        if let Some(t) = st.playheads.get(&src).copied() {
            st.playheads.insert(seq, t);
        }
        // The user's view moves to the new version unless they were on another edit by the time the job finished.
        st.active_sequence = if before.is_none_or(|b| same_edit(&b)) { Some(seq) } else { before };
        st.selection.clear();
        Ok(json!({"headClip": head.0, "item": item.0, "sequence": seq.0, "edit": edit, "version": next, "parent": number}))
    })?;
    let gaps = shape.gaps();
    Ok(json!({
        "headClip": r["headClip"], "size": size, "framesWithHead": shape.frames_with_head(), "framesTotal": n,
        "gaps": gaps.iter().map(|(a, b)| [a, b]).collect::<Vec<_>>(),
        "warnings": track["warnings"].clone(), "edges": edges, "folder": pj.dir,
        "sequence": r["sequence"], "replaces": src.0, "edit": r["edit"], "version": r["version"], "parent": r["parent"],
    }))
}

fn fmt_size(size: f64) -> String {
    let r = round2(size);
    if r.fract() == 0.0 { format!("{}", r as i64) } else { format!("{r}") }
}

fn motion(h: &mut assembly_project::TrackItem) -> Result<&mut assembly_project::EffectInstance> {
    let m = h.effects.iter_mut().find(|e| e.effect == "motion").ok_or_else(|| bad("bobblehead", "the head clip has no Motion"))?;
    m.enabled = true;
    for p in ["anchor", "position", "scale"] {
        if !m.params.contains_key(p)
            && let Some(d) = m.def().and_then(|d| d.param(p))
        {
            m.params.insert(p.to_string(), assembly_project::Param::new(d.default.clone()));
        }
    }
    Ok(m)
}

fn write_scale(m: &mut assembly_project::EffectInstance, shape: &Shape, size: f64, rate: assembly_time::FrameRate) -> Result<()> {
    let prm = m.params.get_mut("scale").ok_or_else(|| bad("bobblehead", "motion has no scale"))?;
    prm.keyframes = scale_keys(shape, size).into_iter().map(|(f, v)| Keyframe::new(rate.tick_of(f as i64), ParamValue::Float(v))).collect();
    if let Some(k) = prm.keyframes.first() {
        prm.value = k.value.clone();
    }
    Ok(())
}

// ------------------------------------------------------------------------------------ setSize / inspect

/// The bobblehead layer: `clip` (must be one), else the one under the playhead, else the first in the active sequence.
fn head_clip(s: &Session, p: &Value, cmd: &str) -> Result<(ClipId, ItemId, Shape, f64)> {
    let q = s.active_sequence().ok_or(EngineError::NoSequence)?;
    let heads: Vec<&assembly_project::TrackItem> = q.video_tracks.iter().flat_map(|t| t.items.iter()).filter(|it| is_head_item(s, it.item)).collect();
    let it = match u64_p(p, "clip").map(ClipId) {
        Some(c) => *heads.iter().find(|it| it.id == c).ok_or_else(|| bad(cmd, format!("clip {} is not a bobblehead layer", c.0)))?,
        None => {
            let t = s.playhead();
            *heads
                .iter()
                .find(|it| it.start <= t && t < it.end())
                .or(heads.first())
                .ok_or_else(|| bad(cmd, "this sequence has no bobblehead; make one first"))?
        }
    };
    let meta = &s.project.item(it.item).ok_or_else(|| bad(cmd, "no such item"))?.metadata;
    let shape = meta.get(META_SHAPE).and_then(|t| Shape::parse(t)).ok_or_else(|| bad(cmd, "the bobblehead's stored head shape is missing or damaged"))?;
    // The clip's own scale keys are the truth (a duplicated sequence shares the item, not the keys); the stored
    // size is the fallback for a head that was never in view.
    let keyed = it
        .effects
        .iter()
        .find(|e| e.effect == "motion")
        .and_then(|m| m.params.get("scale"))
        .map(|p| p.keyframes.iter().filter_map(|k| k.value.as_f64()).fold(f64::NAN, f64::max))
        .filter(|v| v.is_finite() && shape.frames_with_head() > 0);
    let size = keyed.or_else(|| meta.get(META_SIZE).and_then(|v| v.parse().ok())).unwrap_or(DEFAULT_SIZE);
    Ok((it.id, it.item, shape, size))
}

fn set_size(s: &mut Session, p: &Value) -> Result<Value> {
    const CMD: &str = "bobblehead.setSize";
    poll(s);
    let (clip, item, shape, _) = head_clip(s, p, CMD)?;
    let size = size_p(p, CMD, None)?;
    let seq = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let rate = s.sequence_rate();
    let body = move |pr: &mut assembly_project::Project, _: &mut crate::EditorState| -> Result<()> {
        let q = pr.sequence_mut(seq).ok_or(EngineError::NoSequence)?;
        let (_, h) = q.find_item_mut(clip).ok_or(assembly_edit::EditError::NoItem(clip))?;
        write_scale(motion(h)?, &shape, size, rate)?;
        if let Some(i) = pr.item_mut(item) {
            i.metadata.insert(META_SIZE.to_string(), fmt_size(size));
        }
        Ok(())
    };
    match str_p(p, "merge") {
        Some(k) => s.edit_merged("Bobblehead Head Size", &format!("bobblehead:{k}"), body)?,
        None => s.edit("Bobblehead Head Size", body)?,
    }
    Ok(json!({"headClip": clip.0, "size": size}))
}

fn inspect(s: &mut Session, p: &Value) -> Result<Value> {
    poll(s); // a finished job is applied before it is read back
    let (clip, item, shape, size) = head_clip(s, p, "bobblehead.inspect")?;
    let edges = s.project.item(item).and_then(|i| i.metadata.get(META_EDGES).cloned()).unwrap_or_default();
    Ok(json!({
        "headClip": clip.0, "size": size, "framesWithHead": shape.frames_with_head(), "framesTotal": shape.n,
        "gaps": shape.gaps().iter().map(|(a, b)| [a, b]).collect::<Vec<_>>(), "edges": edges,
    }))
}

#[cfg(test)]
#[path = "bobblehead_tests.rs"]
mod tests;
