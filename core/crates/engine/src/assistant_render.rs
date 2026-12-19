//! Bounded, in-memory visual evidence for Assistant proposals.
use crate::{Result, Session, commands::bad};
use assembly_time::Tick;
use serde_json::{Value, json};

const CMD: &str = "podcast.assistant.render";

fn dimension(p: &Value, key: &str, default: u32, maximum: u32) -> Result<u32> {
    match p.get(key) {
        None => Ok(default),
        Some(v) => v
            .as_u64()
            .filter(|v| *v > 0 && *v <= u64::from(maximum))
            .map(|v| v as u32)
            .ok_or_else(|| bad(CMD, format!("{key} must be an integer from 1 to {maximum}"))),
    }
}

pub(crate) fn frame(s: &Session, time: Tick, width: u32, height: u32, phase: &str) -> Result<Value> {
    let sequence = s.state.active_sequence.ok_or(crate::EngineError::NoSequence)?;
    let q = s.project.sequence(sequence).ok_or(crate::EngineError::NoSequence)?;
    if q.settings.width == 0 || q.settings.height == 0 {
        return Err(bad(CMD, "sequence dimensions must be nonzero"));
    }
    let scale = (width as f32 / q.settings.width as f32).min(height as f32 / q.settings.height as f32).min(1.0);
    let provider = s.media.provider(s.project.clone(), s.services.clone());
    let image =
        assembly_render::render_sequence(&s.project, sequence, time, assembly_render::RenderOptions { scale, captions: true, ..Default::default() }, &provider);
    if image.w > width as usize || image.h > height as usize {
        return Err(bad(CMD, "render exceeded the requested image bounds"));
    }
    let png = assembly_export::encode_png(image.over_black_rgba8(), image.w as u32, image.h as u32)
        .map_err(|e| bad(CMD, format!("could not encode preview: {e}")))?;
    Ok(json!({"phase":phase,"mimeType":"image/png","data":assembly_project::gtemplate::base64_encode(&png),
        "time":time.0,"width":image.w,"height":image.h}))
}

/// The chat's preview card: `id` runs with `params` in an isolated copy of `s` and the program frame at `time` is
/// rendered before and after (fitted in `width` x `height`). Nothing in `s` changes: project, history, selection and
/// playhead stay as they are. The caller runs the gate first and only previews project edits (risk small or big).
/// A command that fails is an error; frames that cannot be rendered come back as `error` (the chat then asks without them).
pub fn preview_command(s: &Session, id: &str, params: Value, time: Tick, width: u32, height: u32) -> Result<Value> {
    // A 3D scene change would run the helper here, on the caller's (UI) thread: seconds to load,
    // and a reload or schema probe on the copy. Nothing runs; no frames make Chat's card a plain confirm.
    if id.starts_with("scene3d.") {
        return Ok(json!({"time": time.seconds(), "error": "3D scene changes have no preview"}));
    }
    // A stage rule lives in the run folder, not the project: a preview would change the real file.
    if id == "workflow.stages" {
        return Ok(json!({"time": time.seconds(), "error": "Stage rule changes have no preview"}));
    }
    let mut work = super::snapshot(s);
    let result = work.execute(id, params)?;
    // A make action names where it put the new graphic or photo (assistant_make.rs `at`): show a frame a second into it.
    let time = result["at"].as_f64().filter(|at| at.is_finite() && *at >= 0.0).map_or(time, |at| Tick::from_seconds_f64(at + 1.0));
    Ok(match frame(s, time, width, height, "before").and_then(|before| Ok((before, frame(&work, time, width, height, "after")?))) {
        Ok((before, after)) => json!({"time":time.seconds(),"before":before,"after":after,"result":result}),
        Err(error) => json!({"time":time.seconds(),"error":error.to_string(),"result":result}),
    })
}

pub(super) fn render(s: &mut Session, p: &Value) -> Result<Value> {
    let object = p.as_object().ok_or_else(|| bad(CMD, "expected an object"))?;
    if object.keys().any(|key| !matches!(key.as_str(), "time" | "width" | "height" | "request")) {
        return Err(bad(CMD, "unknown render parameter"));
    }
    let time = Tick(p["time"].as_i64().filter(|time| *time >= 0).ok_or_else(|| bad(CMD, "time must be nonnegative native ticks"))?);
    let width = dimension(p, "width", 960, 1280)?;
    let height = dimension(p, "height", 540, 720)?;
    let duration = s.active_sequence().ok_or(crate::EngineError::NoSequence)?.duration();
    // Validate first, and reuse this one isolated session for the proposed image.
    // Neither execution nor rendering changes the live history, selection or playhead.
    let proposal = if let Some(request) = p.get("request") {
        if crate::assistant_graph::contains(request) {
            return Err(bad(CMD, "graph library saves have no rendered timeline preview; use assistant_preview"));
        }
        if super::workflow::contains(request) {
            return Err(bad(CMD, "workflow settings have no rendered timeline preview; use assistant_preview"));
        }
        let mut work = super::snapshot(s);
        let result = super::apply_batch(&mut work, request)?;
        Some((work, result))
    } else {
        None
    };
    let after_duration = proposal.as_ref().and_then(|(work, _)| work.active_sequence()).map(|q| q.duration()).unwrap_or(duration);
    if time > duration.max(after_duration) {
        return Err(bad(CMD, "time is beyond both the current and proposed sequence duration"));
    }
    let mut frames = vec![frame(s, time, width, height, "before")?];
    let mut result = json!({"applied":false,"revision":s.revision,"sequence":s.state.active_sequence.map(|id|id.0),
        "ticksPerSecond":assembly_time::TICKS_PER_SECOND,"renderer":"native CPU program frame; captions included; display output over black"});
    if let Some((work, validated)) = proposal {
        frames.push(frame(&work, time, width, height, "after")?);
        result["validatedCommands"] = validated["applied"].clone();
        result["results"] = validated["results"].clone();
    }
    result["frames"] = json!(frames);
    Ok(result)
}
