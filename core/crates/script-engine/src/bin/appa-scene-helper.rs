//! `appa-scene-helper <frame-file>`: hosts one script [`Engine`] in its own process so a crash or
//! hang in V8/wgpu/the GPU driver cannot take the app down. Protocol and client:
//! `appa_script_engine::scene_helper`. Reads JSON requests from stdin, one per line, and answers
//! each with one JSON reply line on stdout; frame pixels go to the frame file. Exits on stdin EOF.

use std::fs::{File, OpenOptions};
use std::io::{BufRead, Read, Seek, SeekFrom, Write};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use appa_script_engine::scene_helper::{FreeCamera, PROGRESS_PREFIX, PROTOCOL, RawVideo, Reply, Request, SceneLoad, VERSION, check_size, rgba_len};
use appa_script_engine::{Engine, EngineConfig, VideoSource};

struct Loaded {
    scene: SceneLoad,
    engine: Engine,
    width: u32,
    height: u32,
    /// The editor's free camera and the controls track, re-applied after a size reload.
    view: Option<FreeCamera>,
    track: Vec<String>,
}

fn main() -> ExitCode {
    let Some(path) = std::env::args_os().nth(1) else {
        eprintln!("usage: appa-scene-helper <frame-file>");
        return ExitCode::FAILURE;
    };
    let file = match OpenOptions::new().read(true).write(true).open(&path) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("appa-scene-helper: frame file: {e}");
            return ExitCode::FAILURE;
        }
    };
    let mut loaded: Option<Loaded> = None;
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let reply = match serde_json::from_str::<Request>(&line) {
            Ok(req) => handle(req, &mut loaded, &file),
            Err(e) => Err(format!("bad request: {e}")),
        };
        let reply = reply.unwrap_or_else(|error| Reply { error: Some(error), ..Reply::default() });
        let Ok(text) = serde_json::to_string(&reply) else {
            return ExitCode::FAILURE;
        };
        if writeln!(out, "{text}").and_then(|_| out.flush()).is_err() {
            break; // client is gone
        }
    }
    ExitCode::SUCCESS
}

fn handle(req: Request, loaded: &mut Option<Loaded>, file: &File) -> Result<Reply, String> {
    let t = Instant::now();
    match req {
        Request::Hello => Ok(Reply { protocol: Some(PROTOCOL), version: Some(VERSION.into()), ..Reply::default() }),
        Request::Load(scene) => {
            *loaded = None; // drop the old engine (and its GPU device) first
            let (w, h) = (scene.width, scene.height);
            let cur = load(scene, w, h)?;
            let controls_schema = cur.engine.controls_schema();
            *loaded = Some(cur);
            Ok(Reply { width: w, height: h, engine_ms: ms(t), controls_schema, ..Reply::default() })
        }
        Request::SetOverrides(o) => {
            let cur = loaded.as_mut().ok_or("failed to set overrides: no scene loaded")?;
            cur.engine.set_overrides(o.clone()).map_err(|e| format!("failed to set overrides: {e}"))?;
            cur.scene.overrides = Some(o); // kept for size reloads
            Ok(Reply { engine_ms: ms(t), ..Reply::default() })
        }
        Request::Outline { n } => {
            let cur = loaded.as_mut().ok_or(format!("scene outline at frame {n}: no scene loaded"))?;
            let outline = cur.engine.scene_outline(n)?;
            Ok(Reply { engine_ms: ms(t), outline: Some(outline), ..Reply::default() })
        }
        Request::ControlsTrack { track } => {
            let cur = loaded.as_mut().ok_or("failed to set the controls track: no scene loaded")?;
            cur.engine.set_controls_track(track.clone());
            cur.track = track;
            Ok(Reply { engine_ms: ms(t), ..Reply::default() })
        }
        Request::SetView { view } => {
            let cur = loaded.as_mut().ok_or("failed to set the view camera: no scene loaded")?;
            cur.engine.set_view(view)?;
            cur.view = view;
            Ok(Reply { engine_ms: ms(t), ..Reply::default() })
        }
        Request::Snapshot { n, scene, controls_json } => {
            let cur = loaded.as_mut().ok_or(format!("scene snapshot at frame {n}: no scene loaded"))?;
            if let Some(c) = &controls_json {
                cur.engine.set_controls(c).map_err(|e| format!("scene snapshot at frame {n}: {e}"))?;
            }
            let snapshot = cur.engine.scene_snapshot(n, scene)?;
            Ok(Reply { engine_ms: ms(t), snapshot: Some(snapshot), ..Reply::default() })
        }
        Request::Pick { n, x, y } => {
            let cur = loaded.as_mut().ok_or(format!("pick at frame {n}: no scene loaded"))?;
            let pick = cur.engine.pick(n, x, y)?;
            Ok(Reply { engine_ms: ms(t), pick, ..Reply::default() })
        }
        Request::Frame { n, width, height, controls_json, overlay, sub, depth } => {
            check_size(width, height).map_err(|e| format!("failed at frame {n}: {e}"))?;
            if !(0.0..1.0).contains(&sub) {
                return Err(format!("failed at frame {n}: sub-frame {sub} is outside 0..1"));
            }
            let cur = loaded.take().ok_or(format!("failed at frame {n}: no scene loaded"))?;
            // ponytail: a code scene's size is fixed at creation, so another size reloads.
            let mut cur = if (cur.width, cur.height) == (width, height) {
                cur
            } else {
                let Loaded { scene, engine, view, track, .. } = cur;
                // V8 aborts if a second isolate is created while the old one is alive.
                drop(engine);
                // A setup failure here leaves nothing loaded; the client reloads on its next load.
                let mut next = load(scene, width, height)?;
                if view.is_some() {
                    next.engine.set_view(view)?;
                    next.view = view;
                }
                next.engine.set_controls_track(track.clone());
                next.track = track;
                next
            };
            let res = match &controls_json {
                Some(c) => cur.engine.set_controls(c).map_err(|e| format!("failed at frame {n}: {e}")),
                None => Ok(()),
            }
            .and_then(|()| if depth { cur.engine.render_depth(n, sub) } else { cur.engine.render_at(n, sub, overlay.as_ref()) });
            *loaded = Some(cur);
            let frame = res?;
            if frame.rgba.len() != rgba_len(width, height) {
                return Err(format!("failed at frame {n}: engine returned a wrong-sized frame"));
            }
            let engine_ms = ms(t); // excludes the frame-file write, which counts as transport
            // Seek + write on the shared handle: same on Unix and Windows (one frame in flight).
            let mut f = file;
            f.seek(SeekFrom::Start(0)).and_then(|_| f.write_all(&frame.rgba)).map_err(|e| format!("failed at frame {n}: could not write frame: {e}"))?;
            Ok(Reply { width, height, engine_ms, ..Reply::default() })
        }
    }
}

fn load(scene: SceneLoad, width: u32, height: u32) -> Result<Loaded, String> {
    try_load(scene, width, height).map_err(|e| if e.starts_with("failed ") { e } else { format!("failed during setup: {e}") })
}

fn try_load(scene: SceneLoad, width: u32, height: u32) -> Result<Loaded, String> {
    check_size(width, height).map_err(|e| e.to_string())?;
    let mut engine = Engine::new(EngineConfig {
        width,
        height,
        fps: scene.fps,
        duration_frames: scene.duration_frames,
        seed: scene.seed,
        assets_dir: scene.assets_dir.clone(),
        vendor_dir: scene.vendor_dir.clone(),
        frame_limit: Duration::from_millis(scene.frame_limit_ms),
        setup_limit: Duration::from_millis(scene.setup_limit_ms),
    })?;
    engine.set_page(scene.page.clone());
    for v in &scene.videos {
        engine.add_video(&v.name, raw_video(v)?)?;
    }
    engine.load(&scene.script, &scene.controls_json)?;
    // A long sequential replay tells the client it is still working (stdout is the protocol).
    engine.on_progress(|k| {
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{PROGRESS_PREFIX}{k}}}").and_then(|_| out.flush());
    });
    if let Some(o) = &scene.overrides {
        engine.set_overrides(o.clone())?;
    }
    Ok(Loaded { scene, engine, width, height, view: None, track: Vec::new() })
}

fn raw_video(v: &RawVideo) -> Result<VideoSource, String> {
    let file = File::open(&v.path).map_err(|e| format!("video {:?}: {e}", v.name))?;
    let len = file.metadata().map_err(|e| format!("video {:?}: {e}", v.name))?.len();
    let size = rgba_len(v.width, v.height) as u64;
    let frames = len / size.max(1);
    if frames == 0 {
        return Err(format!("video {:?}: file holds no {}x{} frame", v.name, v.width, v.height));
    }
    let mut file = file;
    let read = move |n: u32, out: &mut [u8]| {
        file.seek(SeekFrom::Start(u64::from(n).min(frames - 1) * size)).and_then(|_| file.read_exact(out)).map_err(|e| e.to_string())
    };
    Ok(VideoSource { width: v.width, height: v.height, read: Box::new(read) })
}

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1000.0
}
