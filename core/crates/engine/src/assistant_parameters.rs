//! Additional typed contracts for the bounded, audited Assistant milestone.
//! Registry descriptions remain authoritative for commands without a schema.
use crate::{Result, commands::bad};
use serde_json::{Value, json};

const TRACK: &str = "timeline.setTrack";

pub(crate) fn validate_track_settings(p: &Value) -> Result<()> {
    let object = p.as_object().ok_or_else(|| bad(TRACK, "parameters must be an object"))?;
    for (key, value) in object {
        let valid = match key.as_str() {
            "track" => value.as_u64().is_some() || value.as_str().is_some_and(valid_label),
            "locked" | "syncLock" | "enabled" | "muted" | "solo" | "all" => value.is_boolean(),
            "name" => value.is_string(),
            "volumeDb" | "pan" => value.as_f64().is_some_and(f64::is_finite),
            _ => return Err(bad(TRACK, format!("unknown parameter `{key}`; inspect the timeline.setTrack parameterSchema"))),
        };
        if !valid {
            let expected = match key.as_str() {
                "track" => "a stable unsigned numeric track ID or native label such as V1 or A2",
                "name" => "a string",
                "volumeDb" => "a finite number in decibels",
                "pan" => "a finite number (native -100..100; values outside are clamped)",
                _ => "a boolean",
            };
            return Err(bad(TRACK, format!("`{key}` must be {expected}")));
        }
    }
    if !object.contains_key("track") {
        return Err(bad(TRACK, "missing `track`; inspect tracks for a stable numeric track ID"));
    }
    Ok(())
}

fn valid_label(label: &str) -> bool {
    let bytes = label.as_bytes();
    matches!(bytes.first(), Some(b'V' | b'v' | b'A' | b'a'))
        && label.get(1..).is_some_and(|index| !index.is_empty() && index.bytes().all(|b| b.is_ascii_digit()) && index.parse::<usize>().is_ok_and(|i| i > 0))
}

/// Assistant-side bounds for newly exposed native operations. Other parameter semantics
/// stay with each native command; absence of a complete schema is advertised honestly.
pub(crate) fn validate_proposal(id: &str, p: &Value) -> Result<()> {
    if id == TRACK {
        return validate_track_settings(p);
    }
    let object = p.as_object().ok_or_else(|| bad(id, "parameters must be an object"))?;
    for (key, value) in object {
        // A key's meaning belongs to its native endpoint. In particular mixer track
        // aliases and freeform floating dimensions are not timeline track/size fields.
        let valid = match (id, key.as_str()) {
            ("file.newSequence", "width" | "height") => value.as_u64().is_some_and(|n| (1..=8192).contains(&n)),
            ("file.newSequence", "fps") => value.as_f64().is_some_and(|n| n.is_finite() && n > 0.0 && n <= 240.0),
            ("file.newSequence", "sampleRate") => value.as_u64().is_some_and(|n| (8000..=384000).contains(&n)),
            ("file.newSequence" | "sequence.addTracks", "video" | "audio") => value.as_u64().is_some_and(|n| n <= 64),
            ("file.newSequence" | "file.newBin", "name") | ("graphics.newText", "text") => value.is_string(),
            _ => true,
        };
        if !valid {
            return Err(bad(id, format!("malformed or out-of-bounds `{key}`; inspect the native parameter description")));
        }
    }
    Ok(())
}

pub(crate) fn schema(id: &str) -> Option<Value> {
    let mut schema = match id {
        TRACK => json!({
            "type":"object","additionalProperties":false,"required":["track"],
            "properties":{
                "track":{"oneOf":[{"type":"integer","minimum":0,"maximum":u64::MAX},{"type":"string","pattern":"^[VvAa]0*[1-9][0-9]*$"}],
                    "description":"Stable native track ID preferred; V1/A1 are one-based labels in the active sequence. Target must exist; label index must fit the native usize range."},
                "locked":{"type":"boolean"},"syncLock":{"type":"boolean"},"enabled":{"type":"boolean"},
                "muted":{"type":"boolean"},"solo":{"type":"boolean"},"name":{"type":"string"},
                "volumeDb":{"type":"number","description":"Finite track gain in decibels; stored directly without a range clamp.","x-unit":"dB"},
                "pan":{"type":"number","description":"Finite native pan: -100 left, 0 center, 100 right; input is clamped to -100..100.","x-unit":"native pan","x-clamp":[-100,100]}
            }
        }),
        "podcast.assistant.query" => json!({"type":"object","additionalProperties":false,"required":["id","params"],"properties":{
            "id":{"type":"string","minLength":1,"maxLength":128,"description":"Must be an explicit queryAllowed catalog endpoint."},
            "params":{"type":"object","description":"Native read parameters; at most 64 KiB serialized. Result is capped at 1 MiB."}}}),
        "podcast.assistant.catalog" => json!({"type":"object","additionalProperties":false,"properties":{
            "query":{"type":"string","maxLength":256,"x-maxUtf8Bytes":256,"description":"At most 256 UTF-8 bytes, case-insensitive substring."},
            "offset":{"type":"integer","minimum":0,"maximum":u32::MAX,"default":0},
            "limit":{"type":"integer","minimum":1,"maximum":100,"default":50}}}),
        "podcast.assistant.inspect" => json!({"type":"object","additionalProperties":false,"required":["scope"],"properties":{
            "scope":{"enum":["workflow","media","project","graphics","effects","timeline","tracks","clips","transitions","properties","keyframes","compositions","layers","groups","recipe"]},
            "sequence":{"type":"integer","minimum":0,"maximum":u64::MAX},"item":{"type":"integer","minimum":0,"maximum":u64::MAX},
            "comp":{"type":"integer","minimum":0,"maximum":u64::MAX},"layer":{"type":"integer","minimum":0,"maximum":u64::MAX},
            "path":{"type":"string","maxLength":4096,"x-maxUtf8Bytes":4096,"description":"At most 4096 UTF-8 bytes; scope-specific property path or recipe JSON pointer."},
            "time":{"type":"integer","minimum":0,"maximum":i64::MAX,"x-unit":"native ticks"},
            "offset":{"type":"integer","minimum":0,"maximum":u32::MAX,"default":0},
            "limit":{"type":"integer","minimum":1,"maximum":100,"default":50}},
            "allOf":[{"if":{"properties":{"scope":{"const":"workflow"}}},"then":{"properties":{"sequence":false,"item":false,"comp":false,"layer":false,"path":false,"time":false,"offset":false,"limit":false}}}],
            "description":"Workflow accepts only scope and delegates to the authoritative workflow host. Scope-specific targets are validated by native inspection. Timeline scopes default to the active sequence; graphics scopes require item; keyframes require a property path (and graphic layer)."}),
        _ => crate::assistant_capabilities_edit::schema(id)?,
    };
    schema["$schema"] = json!("https://json-schema.org/draft/2020-12/schema");
    schema["x-contractVersion"] = json!("appa.assistant-parameters/1");
    Some(schema)
}
