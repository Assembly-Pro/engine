//! Stored source metadata only; inspecting media never probes files or starts jobs.
use crate::{Result, Session, commands::bad};
use assembly_project::{ItemId, ProjectItem};
use serde_json::{Value, json};

const CMD: &str = "podcast.assistant.inspect";

fn row(item: &ProjectItem) -> Result<Value> {
    let media = item.as_media().ok_or_else(|| bad(CMD, "item is not source media"))?;
    Ok(json!({
        "item": item.id.0,
        "name": item.name,
        "kind": media.info.kind,
        "source": media.media,
        "durationTicks": media.info.duration.0,
        "video": media.info.video,
        "audio": media.info.audio,
        "container": media.info.container,
        "startTimecodeFrames": media.info.start_timecode,
        "fileSizeBytes": media.info.file_size,
        "sourceMarks": {
            "inTicks": media.mark_in.map(|t| t.0),
            "outTicks": media.mark_out.map(|t| t.0),
            "outInclusive": true
        },
        "interpretation": media.interpret,
        "effectiveFrameRate": media.frame_rate(),
        "offline": media.offline,
        "proxy": media.proxy,
        "readability": "unknown",
        "units": {
            "durationTicks": "native ticks",
            "sourceMarks": "source media native ticks; Out is the inclusive final frame",
            "ticksPerSecond": assembly_time::TICKS_PER_SECOND,
            "startTimecodeFrames": "frames at video.frame_rate, when stored",
            "frameRate": "frames per second as native num/den",
            "videoDimensions": "pixels",
            "audioSampleRate": "samples per second",
            "videoBitrate": "bits per second",
            "fileSizeBytes": "bytes"
        },
        "statusNote": "Stored metadata only. offline is the project's explicit offline flag; source and proxy readability are unknown."
    }))
}

pub(super) fn rows(s: &Session, item: Option<u64>) -> Result<Vec<Value>> {
    if let Some(id) = item {
        let item = s.project.item(ItemId(id)).ok_or_else(|| bad(CMD, "source media item not found"))?;
        return Ok(vec![row(item)?]);
    }
    s.project.items.values().filter(|item| item.as_media().is_some()).map(row).collect()
}
