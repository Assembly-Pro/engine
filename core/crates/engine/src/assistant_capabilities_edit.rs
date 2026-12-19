//! Editing tools opened to the Assistant for interview episodes: multi-camera build/sync/cut,
//! loudness and ducking, automatic color and shot matching, safe media import. Each entry runs its native handler
//! in the isolated preview session and Apply publishes one native Undo item (see
//! `podcast_assistant::apply`). Every entry has a typed contract below; proposals are checked
//! against it (unknown keys, types and bounds) before the native handler runs.
//!
//! Deliberately excluded, with reasons in `assistant_capabilities::route`: `file.import` (reads
//! arbitrary paths and may start ingest/transcription jobs; `media.importApproved` is the safe
//! path), transcription and model download (background jobs), scene edit detection (background job), LUT files (`path` reads a file and
//! writes the LUT library), page-relative camera keys (depend on the grid page shown), live
//! multi-camera recording, presets saved to the user library, export and history.
use crate::{Result, commands::bad};
use serde_json::{Value, json};

pub(crate) const EDITS: &[&str] = &[
    // multi-camera
    "clip.createMulticam",
    "clip.mergeClips",
    "clip.synchronize",
    "multicam.cutToCamera",
    // audio
    "soundCleanup.autoMatch",
    "soundCleanup.generateDucking",
    "sequence.normalizeMixTrack",
    // color
    "color.fastAuto",
    "color.applyMatch",
    "color.applyPreset",
    "color.auto",
    "color.curveSample",
    "color.hslKey",
    "color.setInputLut",
    "color.setLook",
    "color.whiteBalance",
    // safe import: single media files from approved folders only (`media_import`)
    "media.importApproved",
];

/// Read side for the tools above: the camera grid, video scopes and the built-in color presets.
pub(crate) const READS: &[&str] = &["color.presets", "multicam.grid", "scopes.read"];

/// `[A..., B...]` as one array, so the joined allow-lists stay plain `&[&str]` constants.
pub(crate) const fn join<const N: usize>(a: &[&'static str], b: &[&'static str]) -> [&'static str; N] {
    let mut out = [""; N];
    let mut i = 0;
    while i < a.len() {
        out[i] = a[i];
        i += 1;
    }
    while i < N {
        out[i] = b[i - a.len()];
        i += 1;
    }
    out
}

const METHOD: &[&str] = &["in", "out", "timecode", "marker", "audio"];

fn ids(max: u64) -> Value {
    json!({"type":"array","maxItems":max,"items":{"type":"integer","minimum":0}})
}

fn sync_fields() -> Value {
    json!({
        "method":{"enum":METHOD,"description":"How sources line up: In points, Out points, timecode, a named marker, or matching audio."},
        "ignoreHours":{"type":"boolean","description":"Timecode sync ignores the hours field."},
        "marker":{"type":"string","maxLength":256,"description":"Marker name for marker sync."},
        "offset":{"type":"integer","minimum":-1_000_000,"maximum":1_000_000,"x-unit":"frames","description":"Extra offset applied after the sync point."},
        "channel":{"type":"integer","minimum":1,"maximum":64,"description":"One-based audio channel used for audio sync."}
    })
}

fn clip_target() -> Value {
    json!({"clip":{"type":"integer","minimum":0,"description":"Timeline video clip id; defaults to the selected video clip."},
        "effect":{"type":"integer","minimum":0,"maximum":255,"description":"Index of the clip's Color Grade effect; one is added when missing."}})
}

fn sample_fields() -> Value {
    json!({"x":{"type":"number","minimum":0,"exclusiveMaximum":1,"description":"Sample point, fraction of frame width."},
        "y":{"type":"number","minimum":0,"exclusiveMaximum":1,"description":"Sample point, fraction of frame height."},
        "average":{"type":"boolean","description":"Average a small area instead of one pixel."}})
}

fn merge(mut a: Value, b: Value) -> Value {
    if let (Some(a), Some(b)) = (a.as_object_mut(), b.as_object()) {
        a.extend(b.clone());
    }
    a
}

fn object(properties: Value, required: &[&str], description: &str) -> Value {
    json!({"type":"object","additionalProperties":false,"required":required,"properties":properties,"description":description})
}

pub(crate) fn schema(id: &str) -> Option<Value> {
    Some(match id {
        "clip.createMulticam" => object(
            merge(
                sync_fields(),
                json!({
                "items":merge(ids(16), json!({"description":"Project items (cameras and mics); defaults to the project selection. Cameras with video come first."})),
                "name":{"type":"string","maxLength":256},
                "audio":{"enum":["camera1","all","switch"],"description":"Which audio the multi-camera clip plays."},
                "cameraNames":{"enum":["clip","enumerate","track","metadata"]},
                "audioChannels":{"enum":["automatic","mono","stereo","5.1","adaptive"]},
                "processedBin":{"type":"boolean","description":"Move the source items into a Processed Clips bin."},
                "reference":{"type":"integer","minimum":0,"description":"Item whose clock the others follow; must be one of items."},
                "width":{"type":"integer","minimum":1,"maximum":16384},"height":{"type":"integer","minimum":1,"maximum":16384},
                "fps":{"type":"number","exclusiveMinimum":0,"maximum":240}}),
            ),
            &[],
            "Builds a synced multi-camera source sequence from project items. Place it with source.open + source.overwrite, then cut with multicam.cutToCamera.",
        ),
        "clip.mergeClips" => object(
            merge(
                sync_fields(),
                json!({"items":ids(16),"name":{"type":"string","maxLength":256},
                "removeVideoAudio":{"type":"boolean","description":"Drop the camera's own audio in favour of the external mic."}}),
            ),
            &[],
            "Merges a picture item and separate audio items into one synced clip.",
        ),
        "clip.synchronize" => object(
            merge(
                sync_fields(),
                json!({"clips":ids(64),"reference":{"type":"integer","minimum":0,"description":"Timeline clip that stays put."},
                "track":{"type":"string","pattern":"^[VvAa][1-9][0-9]*$","description":"Track whose clip stays put, when reference is not given."}}),
            ),
            &[],
            "Moves timeline clips from different sources so they line up; clips default to the selection.",
        ),
        "multicam.cutToCamera" => object(
            json!({"camera":{"type":"integer","minimum":1,"maximum":16,"description":"One-based camera in shown order."},
                "angle":{"type":"integer","minimum":0,"maximum":15,"description":"Zero-based angle; overrides camera."},
                "time":{"type":"integer","minimum":0,"x-unit":"native ticks","description":"Cut point; defaults to the playhead."},
                "videoOnly":{"type":"boolean","description":"Switch only the picture even when audio follows video."}}),
            &[],
            "Adds an edit on the multi-camera clip at time and shows the camera from there to the clip's end.",
        ),
        "soundCleanup.autoMatch" => object(
            json!({"clips":ids(256),"target":{"type":"number","minimum":-60,"maximum":0,"x-unit":"LUFS","description":"Defaults to the preference for each clip's audio type."}}),
            &[],
            "Sets each clip's loudness gain so it hits the target. Clips need an audio type (soundCleanup.setType).",
        ),
        "soundCleanup.generateDucking" => object(
            json!({"clips":ids(256)}),
            &[],
            "Writes volume keyframes on Music/Ambience clips so they dip under overlapping dialogue. Tune with soundCleanup.set ducking.* first.",
        ),
        "sequence.normalizeMixTrack" => object(
            json!({"db":{"type":"number","minimum":-96,"maximum":24,"x-unit":"dBFS","default":-1,"description":"Peak level the mix fader is set to reach."}}),
            &[],
            "Moves the Mix fader so the whole mix peaks at db.",
        ),
        "color.auto" => object(json!({"clip":clip_target()["clip"]}), &[], "Auto tone: exposure, whites and blacks from the clip's frame at the playhead."),
        "color.applyMatch" => object(
            merge(
                clip_target(),
                json!({
                "referenceTime":{"type":"integer","minimum":0,"x-unit":"native ticks"},
                "referenceFrame":{"type":"integer","minimum":0},
                "referenceTimecode":{"type":"string","maxLength":32},
                "faceDetection":{"type":"boolean","default":true,"description":"Weight skin tones when matching."}}),
            ),
            &[],
            "Matches the clip at the playhead to the sequence frame at the reference time (which must be in another shot). One reference field is required.",
        ),
        "color.whiteBalance" => object(merge(clip_target(), sample_fields()), &["x", "y"], "Sets temperature and tint so the sampled point renders neutral."),
        "color.hslKey" => object(
            merge(merge(clip_target(), sample_fields()), json!({"mode":{"enum":["set","add","remove"],"default":"set"}})),
            &["x", "y"],
            "HSL Secondary key from the sampled color.",
        ),
        "color.curveSample" => object(
            merge(merge(clip_target(), sample_fields()), json!({"curve":{"enum":["hue_vs_sat","hue_vs_hue","hue_vs_luma","luma_vs_sat","sat_vs_sat"]}})),
            &["curve", "x", "y"],
            "Adds control points on a hue/saturation curve at the sampled color.",
        ),
        "color.fastAuto" => object(
            json!({"clip":{"type":"integer","minimum":0},"effect":{"type":"integer","minimum":0,"maximum":255,"description":"Index of a Fast or Three-Way Color Corrector effect."},
                "mode":{"enum":["black","contrast","white"]}}),
            &["clip", "effect", "mode"],
            "Auto black level, contrast or white level of a color corrector effect.",
        ),
        "color.applyPreset" => object(
            json!({"name":{"type":"string","maxLength":256,"description":"Built-in preset name from color.presets."},"clips":ids(256)}),
            &["name"],
            "Adds a Color Grade configured as a built-in preset to each video clip.",
        ),
        "color.setLook" | "color.setInputLut" => object(
            json!({"clip":{"type":"integer","minimum":0},"master":{"type":"integer","minimum":0,"description":"Project item for a master-clip Color Grade."},
                "effect":{"type":"integer","minimum":0,"maximum":255},
                "lut":{"type":"string","maxLength":256,"description":"\"builtin:<id>\" or a project \"lib:<id>\"; empty clears. Loading a LUT file is not available to the Assistant."}}),
            &[],
            "Sets the Color Grade creative look or input LUT from LUTs already available.",
        ),
        "media.importApproved" => object(
            json!({"paths":{"type":"array","maxItems":crate::media_import::MAX_FILES,"items":{"type":"string","maxLength":4096},
                    "description":"Absolute paths of single video, audio or still files inside the approved import folders (Settings > Project & Media) or the project's folder."},
                "bin":{"type":"integer","minimum":0,"description":"Existing bin for the new items; defaults to the project root."},
                "imageSequence":{"type":"boolean","default":false,"description":"Each path is the first frame of a numbered still sequence; each sequence becomes one clip."}}),
            &["paths"],
            "Adds media files from approved folders as project items, without ingest or transcription. Folders, captions, project files, `..` and links leading outside are refused; a file already imported is reused.",
        ),
        _ => return None,
    })
}

/// Checks a proposal against `schema(id)`: no unknown keys, required keys present, and each
/// value's type, enum and numeric/length bounds. Commands without a schema here pass through.
pub(crate) fn validate(id: &str, p: &Value) -> Result<()> {
    let Some(schema) = schema(id) else { return Ok(()) };
    let object = p.as_object().ok_or_else(|| bad(id, "parameters must be an object"))?;
    for key in schema["required"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        if !object.contains_key(key) {
            return Err(bad(id, format!("missing `{key}`; inspect the parameterSchema")));
        }
    }
    for (key, value) in object {
        let rule = schema["properties"].get(key).ok_or_else(|| bad(id, format!("unknown parameter `{key}`; inspect the parameterSchema")))?;
        if !fits(rule, value) {
            return Err(bad(id, format!("malformed or out-of-bounds `{key}`; inspect the parameterSchema")));
        }
    }
    Ok(())
}

fn fits(rule: &Value, v: &Value) -> bool {
    if let Some(options) = rule["enum"].as_array() {
        return options.contains(v);
    }
    let within = |n: f64| {
        rule["minimum"].as_f64().is_none_or(|m| n >= m)
            && rule["maximum"].as_f64().is_none_or(|m| n <= m)
            && rule["exclusiveMinimum"].as_f64().is_none_or(|m| n > m)
            && rule["exclusiveMaximum"].as_f64().is_none_or(|m| n < m)
    };
    match rule["type"].as_str() {
        Some("integer") => (v.is_u64() || v.is_i64()) && v.as_f64().is_some_and(within),
        Some("number") => v.as_f64().is_some_and(|n| n.is_finite() && within(n)),
        Some("boolean") => v.is_boolean(),
        Some("string") => v.as_str().is_some_and(|s| {
            rule["maxLength"].as_u64().is_none_or(|m| s.chars().count() as u64 <= m) && rule["pattern"].as_str().is_none_or(|_| track_label(s))
        }),
        Some("array") => {
            v.as_array().is_some_and(|a| rule["maxItems"].as_u64().is_none_or(|m| a.len() as u64 <= m) && a.iter().all(|x| fits(&rule["items"], x)))
        }
        _ => false,
    }
}

// ponytail: the only pattern in these schemas is a V/A track label; a regex crate is not needed.
fn track_label(s: &str) -> bool {
    let b = s.as_bytes();
    matches!(b.first(), Some(b'V' | b'v' | b'A' | b'a'))
        && matches!(b.get(1), Some(b'1'..=b'9'))
        && b.get(2..).is_some_and(|d| d.iter().all(u8::is_ascii_digit))
        && b.len() <= 6
}
